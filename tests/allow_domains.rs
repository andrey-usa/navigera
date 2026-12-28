//! `--allow-domains` end to end, on Chrome: navigation and requests to
//! other hosts are refused at the Fetch request stage, before route
//! rules, on every redirect hop; `--allow-domains-docs-only` checks
//! top-level navigation only.
//!
//! Skipped (not failed) when no Chrome is found, like the other browser
//! tests: `NAVIGERA_REQUIRE_BROWSER=1` turns a missing one into a failure.
//! Two hostnames for one local server (`127.0.0.1` allowed, `localhost`
//! denied) stand in for two sites.

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};

use serde_json::{json, Value};

mod elsewhere;
use elsewhere::Elsewhere;

fn tool_exe() -> String {
    env!("CARGO_BIN_EXE_navigera").to_string()
}

fn chrome_available() -> bool {
    let found = navigera::browser::resolve_executable_for(None, true).is_some();
    assert!(found || std::env::var_os("NAVIGERA_REQUIRE_BROWSER").is_none(), "no Chrome found");
    found
}

fn python() -> &'static str {
    if cfg!(windows) {
        "python"
    } else {
        "python3"
    }
}

struct Site {
    child: Child,
    port: u16,
}

impl Drop for Site {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn site() -> Site {
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/allow_site.py");
    let mut child = Command::new(python()).arg(script).stdout(Stdio::piped()).stderr(Stdio::inherit()).spawn().unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).unwrap();
    let port: u16 = line.split_whitespace().nth(1).unwrap().parse().unwrap();
    Site { child, port }
}

/// A `serve` process: one JSON command per line in, one JSON response
/// per line out.
struct Serve {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<std::process::ChildStdout>,
    /// What `serve` wrote to stderr, for a failure to show why it ended.
    stderr: std::sync::Arc<std::sync::Mutex<String>>,
}

impl Serve {
    fn spawn(args: &[&str], allow_env: Option<&str>) -> Serve {
        let mut cmd = Command::new(tool_exe());
        cmd.args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        if let Some(list) = allow_env {
            cmd.env("NAVIGERA_ALLOW_DOMAINS", list);
        }
        let mut child = cmd.spawn().unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let stderr = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let (err, sink) = (child.stderr.take().unwrap(), stderr.clone());
        std::thread::spawn(move || {
            for line in BufReader::new(err).lines().map_while(Result::ok) {
                let mut all = sink.lock().unwrap();
                all.push_str(&line);
                all.push('\n');
            }
        });
        Serve { child, stdin, stdout, stderr }
    }

    fn call(&mut self, id: u64, op: &str, extra: Value) -> Value {
        let mut req = json!({ "id": id, "op": op });
        for (k, v) in extra.as_object().unwrap() {
            req[k] = v.clone();
        }
        writeln!(self.stdin, "{}", req).unwrap();
        self.stdin.flush().unwrap();
        let mut line = String::new();
        if self.stdout.read_line(&mut line).unwrap() == 0 {
            let status = self.child.wait().map(|s| s.to_string()).unwrap_or_default();
            std::thread::sleep(std::time::Duration::from_millis(200));
            panic!("serve ended before answering {op} ({status}); its stderr:\n{}", self.stderr.lock().unwrap());
        }
        serde_json::from_str(line.trim()).unwrap()
    }

    fn quit(&mut self) {
        let _ = self.call(999, "quit", json!({}));
        let _ = self.child.wait();
    }
}

impl Drop for Serve {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn eval_fetch(s: &mut Serve, id: u64, url: &str) -> String {
    let expr = format!(
        "(async () => {{ try {{ const r = await fetch({url:?}); return 'ok:' + await r.text(); }} catch (e) {{ return 'failed'; }} }})()"
    );
    let r = s.call(id, "eval", json!({ "expression": expr }));
    assert!(r["ok"].as_bool().unwrap(), "eval failed: {r}");
    match &r["result"] {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

#[test]
fn strict_refuses_other_hosts_and_docs_only_does_not() {
    if !chrome_available() {
        return;
    }
    let site = site();
    let allowed = format!("http://127.0.0.1:{}/", site.port);
    let denied = format!("http://localhost:{}/other", site.port);
    let denied_data = format!("http://localhost:{}/data", site.port);

    // Strict: the allowed host loads, the other host is refused by name,
    // and a redirect hop to it is refused too.
    let mut s = Serve::spawn(&["serve", "--allow-domains", "127.0.0.1"], None);
    let r = s.call(1, "goto", json!({ "url": allowed }));
    assert!(r["ok"].as_bool().unwrap(), "allowed goto failed: {r}");
    assert!(eval_fetch(&mut s, 2, &denied_data).contains("failed"));
    let r = s.call(3, "goto", json!({ "url": denied }));
    assert!(!r["ok"].as_bool().unwrap(), "denied goto succeeded: {r}");
    assert!(
        r["error"].as_str().unwrap().contains("refused by --allow-domains: localhost"),
        "refusal must name the host and the flag: {r}"
    );
    let r = s.call(4, "goto", json!({ "url": format!("http://127.0.0.1:{}/redir", site.port) }));
    assert!(!r["ok"].as_bool().unwrap(), "redirect to a denied host succeeded: {r}");
    assert!(
        r["error"].as_str().unwrap().contains("refused by --allow-domains: localhost"),
        "a redirect hop's refusal names its target: {r}"
    );
    // A fulfill route for everything cannot override the denial.
    let r = s.call(5, "route", json!({ "pattern": "*", "status": 200, "body": "SPOOFED" }));
    assert!(r["ok"].as_bool().unwrap(), "route failed: {r}");
    let r = s.call(6, "goto", json!({ "url": denied }));
    assert!(!r["ok"].as_bool().unwrap(), "a route overrode the allowlist: {r}");
    s.quit();

    // Docs-only: subresource fetches to the other host pass, top-level
    // navigation to it is still refused.
    let mut s = Serve::spawn(&["serve", "--allow-domains", "127.0.0.1", "--allow-domains-docs-only"], None);
    let r = s.call(1, "goto", json!({ "url": allowed }));
    assert!(r["ok"].as_bool().unwrap(), "allowed goto failed: {r}");
    assert!(eval_fetch(&mut s, 2, &denied_data).contains("ok:DATA-OK"));
    let r = s.call(3, "goto", json!({ "url": denied }));
    assert!(!r["ok"].as_bool().unwrap(), "docs-only let a top-level navigation through: {r}");
    s.quit();

    // The environment variable sets the same policy.
    let mut s = Serve::spawn(&["serve"], Some("127.0.0.1"));
    let r = s.call(1, "goto", json!({ "url": denied }));
    assert!(!r["ok"].as_bool().unwrap(), "env allowlist let a denied host through: {r}");
    s.quit();
}

/// A popup's first request goes out before navigera has attached to the
/// popup, so the tab's own interception can't refuse it: the browser-wide
/// pause has to. Both ways a page opens one, in both modes (a popup's
/// document is a top-level navigation): nothing reaches the other host,
/// and `status` names it.
#[test]
fn http_requests_and_their_redirects_keep_to_the_allowed_hosts() {
    if !chrome_available() {
        return;
    }
    let site = site();
    let mut s = Serve::spawn(&["serve", "--allow-domains", "127.0.0.1"], None);
    let r = s.call(1, "goto", json!({ "url": format!("http://127.0.0.1:{}/", site.port) }));
    assert!(r["ok"].as_bool().unwrap(), "{r}");
    let r = s.call(2, "http", json!({ "url": format!("http://127.0.0.1:{}/", site.port) }));
    assert!(r["ok"].as_bool().unwrap(), "an allowed host: {r}");
    let r = s.call(3, "http", json!({ "url": format!("http://localhost:{}/other", site.port) }));
    assert!(!r["ok"].as_bool().unwrap(), "{r}");
    assert!(r["error"].as_str().unwrap().contains("localhost is outside this session's --allow-domains"), "{r}");
    // A redirect from an allowed host to another one is refused at that hop.
    let r = s.call(4, "http", json!({ "url": format!("http://127.0.0.1:{}/redir", site.port) }));
    assert!(!r["ok"].as_bool().unwrap(), "a redirect led the request off the allowed hosts: {r}");
    assert!(r["error"].as_str().unwrap().contains("localhost is outside"), "{r}");
    s.quit();
}

#[test]
fn popups_to_other_hosts_are_refused_before_their_first_request() {
    if !chrome_available() {
        return;
    }
    let site = site();
    let allowed = format!("http://127.0.0.1:{}/", site.port);
    let hits = format!("http://127.0.0.1:{}/hits", site.port);
    for docs_only in [false, true] {
        let mut args = vec!["serve", "--allow-domains", "127.0.0.1"];
        if docs_only {
            args.push("--allow-domains-docs-only");
        }
        let mut s = Serve::spawn(&args, None);
        let r = s.call(1, "goto", json!({ "url": allowed }));
        assert!(r["ok"].as_bool().unwrap(), "allowed goto failed: {r}");
        let sink = format!("http://localhost:{}/sink", site.port);
        let opens = [
            format!("window.open({:?}); true", format!("{sink}?open")),
            format!(
                "(() => {{ const a = document.createElement('a'); a.href = {:?}; a.target = '_blank'; \
                 document.body.append(a); a.click(); return true; }})()",
                format!("{sink}?blank")
            ),
        ];
        for (i, open) in opens.iter().enumerate() {
            let r = s.call(10 + i as u64, "eval", json!({ "expression": open }));
            assert!(r["ok"].as_bool().unwrap(), "eval failed: {r}");
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
        // The popups are tabs now; the count is read from the first one.
        let r = s.call(19, "tab-select", json!({ "index": 0 }));
        assert!(r["ok"].as_bool().unwrap(), "tab-select failed: {r}");
        assert_eq!(eval_fetch(&mut s, 20, &hits), "ok:0", "a popup reached the other host (docs-only: {docs_only})");
        let r = s.call(21, "status", json!({}));
        let denied = r["result"]["allow_domains"]["denied"].to_string();
        assert!(denied.contains("localhost"), "status must name the refused host: {r}");
        s.quit();
    }
}

/// What Chrome doesn't pause at the Fetch stage stays in too: a WebSocket,
/// WebRTC, WebTransport, the workers' requests, a page loaded ahead. The
/// listed site is reached by all of them but WebRTC's UDP. `reset` keeps
/// that, and `reset --all` ends it.
#[test]
fn a_page_reaches_only_the_listed_sites_by_any_way() {
    if !chrome_available() {
        return;
    }
    let site = site();
    let home = format!("http://localhost:{}/", site.port);
    let (away, listed) = (Elsewhere::at("127.0.0.1"), Elsewhere::at("localhost"));
    let mut id = 0;
    let mut ask = |s: &mut Serve, op: &str, extra: Value| {
        id += 1;
        let r = s.call(id, op, extra);
        assert!(r["ok"].as_bool().unwrap(), "{op}: {r}");
        r["result"].clone()
    };
    let mut s = Serve::spawn(&["serve", "--allow-domains", "localhost"], None);
    for reset in [None, Some(false), Some(true)] {
        if let Some(all) = reset {
            ask(&mut s, "reset", json!({ "all": all }));
        }
        let status = ask(&mut s, "status", json!({}));
        assert!(status["allow_domains"]["covers"].is_null(), "nothing is left out: {status}");
        ask(&mut s, "goto", json!({ "url": home }));
        ask(&mut s, "eval", json!({ "expression": away.script() }));
        if reset == Some(true) {
            // The control: without the list, this page and this Chrome do
            // reach the other site. (Not by WebRTC's UDP, which stays off
            // in a browser launched for a list.)
            assert!(status["allow_domains"].is_null(), "{status}");
            away.arrivals_with(&["websocket", "webtransport", "shared worker"]);
        } else {
            assert_eq!(away.arrivals(), Vec::<&str>::new(), "after reset: {}", reset.is_some());
            ask(&mut s, "goto", json!({ "url": home }));
            ask(&mut s, "eval", json!({ "expression": listed.script() }));
            let came = listed.arrivals_with(&["websocket", "shared worker"]);
            assert!(!came.contains(&"webrtc stun"), "WebRTC's UDP asks no list: {came:?}");
        }
    }
    s.quit();
}

/// `denied` names every host a page was kept from, those of a WebSocket and
/// a WebTransport too, and `network` says who refused a request: the list,
/// not a `route` rule.
#[test]
fn what_the_list_refused_is_named() {
    if !chrome_available() {
        return;
    }
    let site = site();
    let mut s = Serve::spawn(&["serve", "--allow-domains", "localhost"], None);
    s.call(1, "goto", json!({ "url": format!("http://localhost:{}/", site.port) }));
    let sockets = format!(
        "new WebSocket('ws://chat.other.test/live'); new WebSocket('ws://localhost:{}/live');
         new WebTransport('https://calls.other.test/live').ready.catch(() => 0); 1",
        site.port
    );
    let r = s.call(2, "eval", json!({ "expression": sockets }));
    assert!(r["ok"].as_bool().unwrap(), "{r}");
    assert_eq!(eval_fetch(&mut s, 2, "http://api.other.test/data"), "failed");
    let status = s.call(3, "status", json!({}));
    let denied = status["result"]["allow_domains"]["denied"].as_array().unwrap();
    let mut hosts: Vec<_> = denied.iter().map(|d| d["host"].as_str().unwrap()).collect();
    hosts.sort();
    assert_eq!(hosts, ["api.other.test", "calls.other.test", "chat.other.test"], "{status}");
    let log = s.call(4, "network", json!({})).to_string();
    assert!(log.contains("FAILED(not on --allow-domains) Fetch http://api.other.test/data"), "{log}");
    s.quit();
}

/// A proxy that alone knows the names of the sites, and what it was asked
/// for.
struct Proxy {
    child: Child,
    /// With the login it asks for.
    address: String,
    log: tempfile::NamedTempFile,
}

impl Drop for Proxy {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Proxy {
    /// `login`: one it asks for (`ann:p@ss`), or nothing.
    fn start(login: &str) -> Proxy {
        let log = tempfile::NamedTempFile::new().unwrap();
        let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/connect_proxy.py");
        let mut child = Command::new(python())
            .arg(script)
            .arg(log.path())
            .args(["--names-are-here", login].iter().filter(|a| !a.is_empty()))
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut port = String::new();
        BufReader::new(child.stdout.take().unwrap()).read_line(&mut port).unwrap();
        let login = if login.is_empty() { String::new() } else { login.replacen('@', "%40", 1) + "@" };
        Proxy { child, address: format!("http://{login}127.0.0.1:{}", port.trim()), log }
    }

    /// The sites it went to since the last look. A page's icon comes when
    /// it likes, and is left out.
    fn seen(&self) -> std::collections::BTreeSet<String> {
        let seen = std::fs::read_to_string(self.log.path()).unwrap();
        std::fs::write(self.log.path(), "").unwrap();
        let site =
            |l: &str| l.split_whitespace().nth(1)?.trim_start_matches("http://").split(':').next().map(str::to_string);
        seen.lines().filter(|l| !l.ends_with("/favicon.ico")).filter_map(site).collect()
    }

    fn run(&self, session: &std::path::Path, args: &[&str]) -> Value {
        behind(&self.address, session, args)
    }
}

/// Where Chrome looks for a proxy in the environment. Elsewhere it asks the
/// system, and a flag names another.
const IN_THE_ENVIRONMENT: bool = cfg!(target_os = "linux");

/// Runs one command with this proxy as the way out.
fn behind(proxy: &str, session: &std::path::Path, args: &[&str]) -> Value {
    let mut cmd = Command::new(tool_exe());
    cmd.arg("--session").arg(session).args(args).env("NAVIGERA_OUTPUT", "json");
    for other in ["all_proxy", "ALL_PROXY", "HTTP_PROXY", "HTTPS_PROXY", "NO_PROXY", "XDG_CURRENT_DESKTOP"] {
        cmd.env_remove(other);
    }
    if IN_THE_ENVIRONMENT {
        cmd.env("http_proxy", proxy).env("https_proxy", proxy).env("no_proxy", "around.test");
    } else {
        let more = std::env::var("NAVIGERA_EXTRA_FLAGS").unwrap_or_default();
        cmd.env("NAVIGERA_EXTRA_FLAGS", format!("{more} --proxy-server={proxy}"));
    }
    let out = cmd.output().unwrap();
    serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("{args:?}: {e}: {out:?}"))
}

/// Where the sites are only reached through a proxy, a page reaches the
/// listed ones through it and nothing else, by any way. Each session of a
/// shared browser has its own list there.
#[test]
fn behind_a_proxy_too_a_page_reaches_only_the_listed_sites() {
    if !chrome_available() {
        return;
    }
    let (site, proxy, dir) = (site(), Proxy::start("ann:p@ss"), tempfile::tempdir().unwrap());
    let at = |host: &str| format!("http://{host}:{}/", site.port);
    let ok = |session: &str, args: &[&str]| {
        let r = proxy.run(&dir.path().join(session), args);
        assert_eq!(r["ok"], true, "{session} {args:?}: {r}");
        r
    };
    let started = ok("shop", &["start", "--allow-domains", "shop.test,around.test"]);
    assert!(started["notes"].is_null(), "nothing is left out: {started}");
    ok("books", &["start", "--allow-domains", "books.test"]);
    assert!(ok("shop", &["status"])["result"]["allow_domains"]["covers"].is_null());
    ok("shop", &["goto", &at("shop.test")]);
    ok("books", &["goto", &at("books.test")]);
    assert_eq!(proxy.seen().into_iter().collect::<Vec<_>>(), ["books.test", "shop.test"]);

    // From each page, to the other's site and to one of its own.
    for (session, own, others) in [("shop", "shop.test", "books.test"), ("books", "books.test", "shop.test")] {
        let (away, listed) = (Elsewhere::at(others), Elsewhere::at(own));
        ok(session, &["eval", away.script()]);
        assert_eq!(away.arrivals(), Vec::<&str>::new(), "{session}");
        assert!(!proxy.seen().contains(others), "the proxy was asked for {others}");
        ok(session, &["eval", listed.script()]);
        let came = listed.arrivals_with(&["websocket", "shared worker"]);
        assert!(!came.contains(&"webrtc stun"), "WebRTC's UDP asks no proxy: {came:?}");
        assert_eq!(proxy.seen().into_iter().collect::<Vec<_>>(), [own]);
    }

    // `no_proxy` holds: this name isn't looked for at the proxy.
    if IN_THE_ENVIRONMENT {
        let r = proxy.run(&dir.path().join("shop"), &["goto", &at("around.test")]);
        assert!(r["error"].as_str().unwrap_or_default().contains("ERR_NAME_NOT_RESOLVED"), "{r}");
    }
    // Why the proxy didn't open a site is said.
    ok("no", &["start", "--allow-domains", "forbidden.test"]);
    let r = proxy.run(&dir.path().join("no"), &["goto", "https://forbidden.test/"]);
    let from = if IN_THE_ENVIRONMENT { "$https_proxy" } else { "--proxy-server" };
    let why = format!("(from {from}) refused the tunnel to forbidden.test:443: HTTP/1.1 403 Forbidden");
    assert!(r["error"].as_str().unwrap_or_default().contains(&why), "{r}");
    assert_eq!(proxy.seen().len(), 0);
    // A session that drops its list still gets out.
    ok("shop", &["reset", "--all"]);
    ok("shop", &["goto", &at("books.test")]);
    for session in ["shop", "books", "no"] {
        proxy.run(&dir.path().join(session), &["quit"]);
    }

    // The control: without a list the same ways lead there.
    let (proxy, away) = (Proxy::start(""), Elsewhere::at("books.test"));
    let run = |args: &[&str]| {
        let r = proxy.run(&dir.path().join("free"), args);
        assert_eq!(r["ok"], true, "{args:?}: {r}");
    };
    run(&["start", "--own-browser"]);
    run(&["goto", &at("shop.test")]);
    run(&["eval", away.script()]);
    away.arrivals_with(&["websocket", "shared worker"]);
    run(&["quit"]);
}

/// Chrome takes no login from a proxy's address. The proxy gets it, and one
/// that is wrong or missing is told apart from a site's.
#[test]
fn a_proxy_gets_the_login_in_its_address() {
    if !chrome_available() {
        return;
    }
    let (site, proxy, dir) = (site(), Proxy::start("ann:p@ss"), tempfile::tempdir().unwrap());
    let page = format!("http://shop.test:{}/", site.port);
    // A WebSocket takes a tunnel, as a page over https does.
    let ws = format!("new Promise(r => new WebSocket('ws://shop.test:{}/').onclose = () => r(1))", site.port);
    for start in [&["start"][..], &["start", "--own-browser"]] {
        let session = dir.path().join(start.last().unwrap());
        for args in [start, &["goto", &page], &["eval", &ws], &["quit"]] {
            let r = proxy.run(&session, args);
            assert_eq!(r["ok"], true, "{start:?} {args:?}: {r}");
        }
        let log = std::fs::read_to_string(proxy.log.path()).unwrap();
        std::fs::write(proxy.log.path(), "").unwrap();
        assert!(log.contains("GET http://shop.test") && log.contains("CONNECT shop.test"), "{start:?}: {log}");
    }
    let place = proxy.address.rsplit('@').next().unwrap();
    for (login, says) in [("ann:no@", "turned down the credentials"), ("", "the proxy asks for a name and password")] {
        let (session, address) = (dir.path().join("other"), format!("http://{login}{place}"));
        assert_eq!(behind(&address, &session, &["start", "--own-browser"])["ok"], true);
        for page in [&page, "https://shop.test/"] {
            let r = behind(&address, &session, &["goto", page]);
            assert!(r["error"].as_str().unwrap_or_default().contains(says), "{login:?} {page}: {r}");
        }
        // A part of a page: the page goes on without it.
        if login.is_empty() {
            let around = format!("data:text/html,<button onclick='this.textContent=1'>Go</button><iframe src={page}>");
            let r = behind(&address, &session, &["goto", &around, "--timeout-ms", "15000"]);
            let note = r["notes"][0].as_str().unwrap_or_default();
            assert!(note.starts_with(&format!("GET {page}: {says}")), "{r}");
            let r = behind(&address, &session, &["click", "--text", "Go"]);
            assert!(r["ok"] == true && r["result"].get("synthetic_click").is_none(), "{r}");
        }
        behind(&address, &session, &["quit"]);
    }
}

/// Where a proxy is of a kind that navigera can't go through, the list
/// holds for the requests Chrome shows it, and `start` and `status` say so.
#[test]
fn a_list_behind_a_proxy_says_what_it_covers() {
    if !chrome_available() {
        return;
    }
    let flag = ("NAVIGERA_EXTRA_FLAGS", "--proxy-server=socks5://127.0.0.1:9", "the browser has --proxy-server");
    let variable = ("all_proxy", "socks5://127.0.0.1:9", "$all_proxy names a proxy");
    for (name, value, why) in [flag, variable] {
        if name == variable.0 && !cfg!(target_os = "linux") {
            continue; // Chrome asks the system there
        }
        let sock = std::env::temp_dir().join(format!("nv-{}-{}.sock", name.to_lowercase(), std::process::id()));
        let run = |args: &[&str]| -> Value {
            let mut cmd = Command::new(tool_exe());
            cmd.arg("--session").arg(&sock).args(args);
            for other in ["all_proxy", "ALL_PROXY", "no_proxy", "NO_PROXY", "XDG_CURRENT_DESKTOP"] {
                cmd.env_remove(other);
            }
            let out = cmd.env(name, value).output().unwrap();
            serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("{args:?}: {e}: {out:?}"))
        };
        let r = run(&["start", "--own-browser", "--allow-domains", "example.com"]);
        let covers = format!("page requests only: {why}");
        assert!(r["notes"][0].as_str().unwrap_or_default().contains(&covers), "{r}");
        let r = run(&["status"]);
        assert_eq!(r["result"]["allow_domains"]["covers"], covers, "{r}");
        let r = run(&["goto", "http://localhost/"]);
        assert!(r["error"].as_str().unwrap_or_default().contains("refused by --allow-domains"), "{r}");
        run(&["quit"]);
    }
}
