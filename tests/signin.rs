//! Sites that ask for a name and a password before they show a page
//! (`tests/fixtures/signin_site.py`): the login goes to the site it is for,
//! as the user it names, once if it is wrong, and stands in no answer.

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};

use serde_json::{json, Value};

/// ada's password as the site knows it, as an address has it, and as a
/// header says it.
const PASSWORD: [&str; 3] = ["l@ve:1/2", "l%40ve%3A1%2F2", "YWRhOmxAdmU6MS8y"];

fn chrome() -> bool {
    let found = navigera::browser::resolve_executable_for(None, true).is_some();
    assert!(
        found || std::env::var_os("NAVIGERA_REQUIRE_BROWSER").is_none(),
        "NAVIGERA_REQUIRE_BROWSER is set but no Chrome/Chromium was found"
    );
    found
}

/// Chrome's headless shell opens no window for a login: a page gets its 401
/// at once.
fn shell() -> bool {
    let exe = navigera::browser::resolve_executable_for(None, true).unwrap_or_default();
    exe.contains("headless-shell") || exe.contains("headless_shell")
}

struct Site {
    child: Child,
    port: String,
}

impl Drop for Site {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Site {
    fn start() -> Option<Site> {
        let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/signin_site.py");
        let python = if cfg!(windows) { "python" } else { "python3" };
        let mut child = Command::new(python).arg(script).stdout(Stdio::piped()).spawn().ok()?;
        let mut line = String::new();
        BufReader::new(child.stdout.take()?).read_line(&mut line).ok()?;
        let port = line.trim().rsplit_once(':')?.1.to_string();
        Some(Site { child, port })
    }

    /// An address on 127.0.0.1, `login` (`ada:pw@`) in it.
    fn at(&self, login: &str, path: &str) -> String {
        format!("http://{login}127.0.0.1:{}{path}", self.port)
    }

    /// The same server under its other name: another site.
    fn other(&self, path: &str) -> String {
        format!("http://localhost:{}{path}", self.port)
    }

    /// One more of its names, and another site each.
    fn named(&self, n: usize) -> String {
        format!("http://s{n}.localhost:{}", self.port)
    }

    /// Who came as whom since the last look.
    fn seen(&self) -> Vec<String> {
        let body = ureq::get(self.at("", "/log")).call().unwrap().body_mut().read_to_string().unwrap();
        serde_json::from_str(&body).unwrap()
    }

    /// The same once `last` came (a page's script may still be asking).
    fn seen_until(&self, last: &str) -> Vec<String> {
        let mut seen = self.seen();
        for _ in 0..100 {
            if seen.iter().any(|s| s == last) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
            seen.extend(self.seen());
        }
        seen
    }
}

struct Session {
    dir: tempfile::TempDir,
    traced: bool,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.output(&["quit"], "json");
    }
}

impl Session {
    fn start(args: &[&str]) -> Session {
        let s = Session { dir: tempfile::tempdir().unwrap(), traced: false };
        s.ok(&[&["start"], args].concat());
        s
    }

    /// One whose commands to the browser are kept, one per line (CI has
    /// one file for all the others).
    fn traced() -> Session {
        let s = Session { dir: tempfile::tempdir().unwrap(), traced: true };
        s.ok(&["start"]);
        s
    }

    /// What it sent so far.
    fn sent(&self) -> String {
        std::fs::read_to_string(self.dir.path().join("sent.jsonl")).unwrap()
    }

    /// Once navigera's own tab, which asks a site in the page's place, is
    /// gone. On a slow machine it asks once more while the page goes on.
    fn asked(&self) {
        let sent = |what: &str| self.sent().matches(what).count();
        for _ in 0..500 {
            if sent("Network.setBypassServiceWorker") == sent("Target.closeTarget") {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        panic!("the tab that asks is still there");
    }

    /// Everything a command prints, and whether it went well.
    fn output(&self, args: &[&str], format: &str) -> (bool, String, String) {
        let mut command = Command::new(env!("CARGO_BIN_EXE_navigera"));
        command.arg("--session").arg(self.dir.path().join("s.sock")).args(args);
        command.env("NAVIGERA_OUTPUT", format).stdin(Stdio::null());
        if self.traced {
            command.env("NAVIGERA_CDP_TRACE", self.dir.path().join("sent.jsonl"));
        }
        let out = command.output().unwrap();
        let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
        let (out, success) = ((text(&out.stdout), text(&out.stderr)), out.status.success());
        assert!(!out.1.contains("--output takes"), "{format} is no format: {}", out.1);
        (success, out.0, out.1)
    }

    fn run(&self, args: &[&str]) -> (bool, Value) {
        let (success, out, err) = self.output(args, "json");
        (success, serde_json::from_str(out.trim()).unwrap_or_else(|_| panic!("{args:?}: {out}{err}")))
    }

    fn ok(&self, args: &[&str]) -> Value {
        let (success, r) = self.run(args);
        assert!(success, "{args:?} failed: {r}");
        r["result"].clone()
    }

    fn fails(&self, args: &[&str]) -> String {
        let (success, r) = self.run(args);
        assert!(!success, "{args:?} should fail: {r}");
        r["error"].as_str().unwrap().to_string()
    }

    /// Open a page behind the login: who it greets, and whom its script is.
    fn open(&self, url: &str) -> String {
        self.ok(&["goto", url]);
        self.greeting()
    }

    fn greeting(&self) -> String {
        self.ok(&["wait", "--text", "the page is"]);
        let text = "document.querySelector('h1').innerText + ', ' + document.querySelector('#api').innerText";
        self.ok(&["eval", text]).as_str().unwrap().to_string()
    }
}

const ADA: &str = "Hello ada, the page is ada";
const BOB: &str = "Hello bob, the page is bob";

/// The page works with a login in its address, its own requests too, and no
/// answer, log or file has the password.
#[test]
fn a_login_in_the_address() {
    let (Some(site), true) = (Site::start(), chrome()) else { return };
    let s = Session::traced();
    let ada = format!("ada:{}@", PASSWORD[1]);
    assert_eq!(s.open(&site.at(&ada, "/")), ADA);
    assert_eq!(site.seen_until("127.0.0.1 /api ada"), ["127.0.0.1 / none", "127.0.0.1 / ada", "127.0.0.1 /api ada"]);
    assert_eq!(s.ok(&["url"])["url"], site.at("", "/"));
    // An action to run again needs the login: a mark says that it had one.
    let first = s.ok(&["history"])["history"][0].clone();
    assert_eq!((&first["secret"], &first["command"]["url"]), (&json!(true), &json!(site.at("***@", "/"))), "{first}");
    // The browser has it now, for new tabs too.
    assert_eq!(s.open(&site.at("", "/two")), ADA);
    s.ok(&["click", "--role", "link"]);
    assert_eq!(s.greeting(), ADA);
    assert_eq!(s.ok(&["tab-list"])["tabs"].as_array().unwrap().len(), 2);
    let api = site.at("", "/api");
    let r = s.ok(&["http", &api, "--as-json"]);
    assert_eq!((&r["body"], &r["login_sent"]), (&json!(r#"{"user": "ada"}"#), &json!(true)), "{r}");
    s.ok(&["tab-new", &site.at(&ada, "/three")]);
    assert_eq!(s.greeting(), ADA);

    let dir = tempfile::tempdir().unwrap();
    let (state, har) = (dir.path().join("state.json"), dir.path().join("all.har"));
    let (state, har) = (state.to_str().unwrap(), har.to_str().unwrap());
    let here = site.at(&ada, "/");
    let nobody = format!("{ada}127.0.0.1:1");
    let there = format!("http://{nobody}/");
    let steps = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(steps.path(), format!("goto {there}\nset credentials ada {}", PASSWORD[0])).unwrap();
    let asked = [
        vec!["goto", &nobody],
        vec!["goto", &there],
        vec!["open", &there],
        vec!["tab-new", &there],
        vec!["http", &nobody],
        vec!["http", &there],
        vec!["batch", steps.path().to_str().unwrap(), "--keep-going"],
        vec!["set", "credentials", "ada", PASSWORD[0]],
        vec!["set", "credentials", "ada", PASSWORD[0], "x", "y"],
        vec!["goto", &here],
        vec!["ax"],
        vec!["url"],
        vec!["tab-list"],
        vec!["status"],
        vec!["network"],
        vec!["network", "1"],
        vec!["network", "2"],
        vec!["history"],
        vec!["console"],
        vec!["state", "save", state],
        vec!["network", "--har", har],
    ];
    for command in &asked {
        for format in ["json", "raw", "compact"] {
            let (_, out, err) = s.output(command, format);
            for password in PASSWORD {
                assert!(!out.contains(password) && !err.contains(password), "{command:?} ({format}): {out}{err}");
            }
        }
    }
    for file in [state, har] {
        assert!(std::path::Path::new(file).exists(), "{file}");
    }
    // A `/` in a password makes the name the host: that is said, not tried.
    for command in ["goto", "http"] {
        let error = s.fails(&[command, &site.at("ada:l/ve@", "/")]);
        assert!(error.contains("%2F") && !error.contains("l/ve"), "{command}: {error}");
    }
    let mut files = 0;
    for file in std::fs::read_dir(s.dir.path()).unwrap().chain(std::fs::read_dir(dir.path()).unwrap()) {
        let file = file.unwrap().path();
        let Ok(bytes) = std::fs::read(&file) else { continue };
        let text = String::from_utf8_lossy(&bytes);
        let told = text.lines().find(|line| PASSWORD.iter().any(|p| line.contains(p)));
        assert_eq!(told, None, "{} has the password", file.display());
        files += 1;
    }
    assert!(files >= 4 && s.sent().contains("Fetch.continueWithAuth"), "its log, what it sent and saved: {files}");
    let (_, requests, _) = s.output(&["network"], "compact");
    assert!(requests.contains("200 Document / "), "those commands had something to tell: {requests}");
}

/// A second login is a second user, whatever the first page of it is.
#[test]
fn another_login_is_another_user() {
    let (Some(site), true) = (Site::start(), chrome()) else { return };
    let s = Session::start(&[]);
    let (ada, bob) = (format!("ada:{}@", PASSWORD[1]), "bob:pw-of-bob@");
    assert_eq!(s.open(&site.at(&ada, "/")), ADA);
    // A page for everyone says nothing about who it was.
    s.ok(&["goto", &site.at(bob, "/open")]);
    assert_eq!(s.open(&site.at("", "/two")), BOB);
    assert_eq!(s.open(&site.at("", "/")), BOB, "where the site asked before");
    assert_eq!(s.open(&site.at("", "/two")), BOB);
    s.ok(&["click", "--role", "link"]);
    assert_eq!(s.greeting(), BOB, "in a new tab");
    // From now on the browser is bob: no request goes twice.
    site.seen();
    assert_eq!(s.open(&site.at("", "/two")), BOB);
    assert_eq!(site.seen_until("127.0.0.1 /api bob"), ["127.0.0.1 /two bob", "127.0.0.1 /api bob"]);
    s.ok(&["set", "credentials", "ada", PASSWORD[0]]);
    assert_eq!(s.open(&site.at("", "/")), ADA);
    // The other kind of question (Digest).
    assert_eq!(s.open(&site.at(&ada, "/digest/")), "Hello ada (digest), the page is ada (digest)");
    assert_eq!(s.open(&site.at(bob, "/digest/")), "Hello bob (digest), the page is bob (digest)");
}

/// What to do is said when a site asks, and a wrong login goes out once.
#[test]
fn a_site_that_asks_and_one_that_refuses() {
    let (Some(site), true) = (Site::start(), chrome()) else { return };
    let s = Session::start(&[]);
    let said = |args: &[&str]| {
        let (_, r) = s.run(args);
        r.to_string()
    };
    let hint = format!("set credentials <user> <password> {}`", site.at("", ""));
    for path in ["/", "/empty"] {
        let r = said(&["goto", &site.at("", path)]);
        assert!(r.contains("asks for a name and password") && r.contains(&hint), "{r}");
        let (ok, r) = s.run(&["url"]);
        assert!(ok && r.get("notes").is_none(), "{path}, said once: {r}");
    }
    let r = said(&["goto", &site.other(&format!("/open?<a href={}>x</a>", site.at("", "/empty")))]);
    assert!(!r.contains("name and password"), "{r}");
    site.seen_until("localhost /open none");
    let wrong = site.at("ada:nope@", "/");
    let r = said(&["goto", &wrong]);
    assert!(r.contains("refused the name and password given") && !r.contains("nope"), "{r}");
    assert_eq!(site.seen_until("127.0.0.1 / wrong"), ["127.0.0.1 / none", "127.0.0.1 / wrong"]);
    s.ok(&["set", "credentials", "ada", "nope"]);
    let r = said(&["goto", &site.at("", "/two")]);
    assert!(r.contains("refused the name and password given"), "{r}");
    assert_eq!(site.seen_until("127.0.0.1 /two wrong"), ["127.0.0.1 /two none", "127.0.0.1 /two wrong"]);
    // The right one still gets in.
    s.ok(&["set", "credentials", "ada", PASSWORD[0]]);
    assert_eq!(s.open(&site.at("", "/")), ADA);
    // And a wrong one after it: said the same way, on any page.
    for path in ["/", "/two"] {
        s.ok(&["set", "credentials", "ada", PASSWORD[0]]);
        assert_eq!(s.open(&site.at("", "/")), ADA);
        site.seen();
        let r = said(&["goto", &site.at("ada:nope@", path)]);
        assert!(r.contains("refused the name and password given") && !r.contains("nope"), "{path}: {r}");
        let seen = site.seen_until(&format!("127.0.0.1 {path} wrong"));
        assert_eq!(seen.iter().filter(|s| s.ends_with("wrong")).count(), 1, "{path}: {seen:?}");
    }
    // A page of the site that says 401 for reasons of its own.
    s.ok(&["route", "*/two", "--status", "401", "--body", "<title>Expired</title>"]);
    let r = said(&["goto", &site.at("", "/two")]);
    assert!(r.contains("401") && !r.contains("set credentials") && !r.contains("refused"), "{r}");
}

/// A login is for its own site: not for where that one redirects to, nor
/// for another site that asks.
#[test]
fn a_login_is_for_its_own_site() {
    let (Some(site), true) = (Site::start(), chrome()) else { return };
    let s = Session::start(&[]);
    let (ada, port) = (format!("ada:{}@", PASSWORD[1]), &site.port);
    assert_eq!(s.open(&site.at(&ada, "/")), ADA);
    site.seen();
    s.run(&["goto", &site.at("", &format!("/to?{}", site.other("/")))]);
    assert_eq!(site.seen_until("localhost / none"), ["127.0.0.1 /to ada", "localhost / none"]);
    s.run(&["http", &site.at("", &format!("/to?{}", site.other("/api")))]);
    assert_eq!(site.seen_until("localhost /api none"), ["127.0.0.1 /to ada", "localhost /api none"]);
    // In a tab of its own: Chrome loads the page of another site that comes
    // after one that asked a second time.
    s.ok(&["tab-new"]);
    // The same name for a frame, a site of its own process; and a script
    // there that asks the first site without credentials gets nobody's.
    let r = s.ok(&["set", "credentials", "bob", "pw-of-bob", &format!("localhost:{port}")]);
    assert_eq!(r, json!({ "credentials": "set", "site": format!("http://localhost:{port}") }));
    let api = site.at("", "/api");
    let page = format!("<iframe src={}></iframe><script>fetch('{api}')</script>", site.other("/two"));
    s.ok(&["goto", &site.at("", &format!("/open?{page}"))]);
    let mut seen = site.seen_until("localhost /api bob");
    seen.retain(|s| s.starts_with("localhost"));
    assert_eq!(seen, ["localhost /two none", "localhost /two bob", "localhost /api bob"]);
    let page = format!("<img src={}><script>fetch('{api}')</script>", site.at("", "/img"));
    s.ok(&["goto", &site.other(&format!("/open?{page}"))]);
    let mut seen = [site.seen_until("127.0.0.1 /img ada"), site.seen_until("127.0.0.1 /api none")].concat();
    seen.sort();
    seen.dedup();
    assert!(!seen.iter().any(|s| s == "127.0.0.1 /api ada" || s == "127.0.0.1 /api bob"), "{seen:?}");
}

/// What `set credentials` and a clean slate do to a login.
#[test]
fn credentials_off_and_reset() {
    let (Some(site), true) = (Site::start(), chrome()) else { return };
    let s = Session::traced();
    s.ok(&["set", "credentials", "ada", PASSWORD[0]]);
    assert_eq!(s.ok(&["set", "credentials", "off"]), json!({ "credentials": "off" }), "it wasn't used");
    s.ok(&["set", "credentials", "ada", PASSWORD[0]]);
    assert_eq!(s.open(&site.at("", "/")), ADA);
    assert_eq!(s.open(&site.other("/")), ADA, "any site that asks");
    s.ok(&["reset"]);
    assert_eq!(s.open(&site.at("", "/")), ADA, "a setting, like the others");
    let r = s.ok(&["set", "credentials", "off"]);
    assert!(r["note"].as_str().unwrap().contains("until `reset`"), "{r}");
    s.ok(&["reset"]);
    let (_, r) = s.run(&["goto", &site.at("", "/")]);
    assert!(r.to_string().contains("asks for a name and password"), "{r}");
    // One for a site stays as well, also one from an address.
    assert_eq!(s.open(&site.at(&format!("ada:{}@", PASSWORD[1]), "/")), ADA);
    s.ok(&["reset"]);
    assert_eq!(s.open(&site.at("", "/")), ADA);
    s.ok(&["set", "credentials", "off"]);
    let before = s.sent().len();
    s.ok(&["reset"]);
    let (_, r) = s.run(&["goto", &site.at("", "/")]);
    assert!(r.to_string().contains("asks for a name and password"), "{r}");
    // And no request waits for it any more.
    let sent = s.sent().split_off(before);
    assert!(sent.contains("Page.navigate") && !sent.contains("Fetch.enable"), "{sent}");
}

/// The browser that `show` and `hide` start is signed in as this one was.
#[test]
fn show_and_hide_keep_the_logins() {
    if cfg!(target_os = "linux") && std::env::var_os("DISPLAY").is_none() {
        return;
    }
    let (Some(site), true) = (Site::start(), chrome()) else { return };
    let s = Session::start(&[]);
    s.ok(&["set", "credentials", "ada", PASSWORD[0]]);
    assert_eq!(s.open(&site.at("bob:pw-of-bob@", "/")), BOB);
    // A Chrome build with no window can't show, only start again.
    let version = s.ok(&["cdp", "--browser", "Browser.getVersion"]).to_string();
    let shows = !version.contains("\"HeadlessChrome/");
    for to in ["show", "hide"].into_iter().filter(|to| shows || *to == "hide") {
        s.ok(&[to]);
        assert_eq!(s.greeting(), BOB, "the page {to} opens again");
        assert_eq!(s.open(&site.other("/")), ADA, "after {to}, any other site");
        assert_eq!(s.open(&site.at("", "/two")), BOB, "after {to}");
    }
}

/// The light browsers: Lightpanda and Moli ask, and remember no login;
/// Obscura doesn't ask, nor say whose script a request comes from.
fn signs_in_on(engine: &str) {
    let binary = std::env::var_os(format!("{}_BIN", engine.to_uppercase())).map(std::path::PathBuf::from);
    let on_path = || std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(engine)).find(|p| p.is_file());
    let required = std::env::var_os(format!("NAVIGERA_REQUIRE_{}", engine.to_uppercase())).is_some();
    if binary.filter(|p| p.is_file()).or_else(on_path).is_none() {
        assert!(!required, "NAVIGERA_REQUIRE_* is set but no {engine} binary was found");
        return;
    }
    let Some(site) = Site::start() else { return };
    let s = Session::start(&["--engine", engine]);
    let scripts_too = engine != "obscura";
    let greets = |user: &str| {
        s.ok(&["wait", "--text", &format!("Hello {user}")]);
        if scripts_too {
            s.ok(&["wait", "--text", &format!("the page is {user}")]);
        }
    };
    let ada = format!("ada:{}@", PASSWORD[1]);
    s.ok(&["goto", &site.at(&ada, "/")]);
    greets("ada");
    s.ok(&["goto", &site.at("", "/two")]);
    greets("ada");
    for command in
        [&["network"][..], &["network", "1"], &["network", "2"], &["history"], &["tab-list"], &["url"], &["ax"]]
    {
        let (_, out, err) = s.output(command, "compact");
        assert!(!PASSWORD.iter().any(|p| out.contains(p) || err.contains(p)), "[{engine}] {command:?}: {out}{err}");
    }
    s.ok(&["goto", &site.at("bob:pw-of-bob@", "/")]);
    greets("bob");
    site.seen();
    // Another site gets nothing, and neither does its script.
    s.run(&["goto", &site.at("", &format!("/to?{}", site.other("/")))]);
    assert!(site.seen_until("localhost / none").iter().all(|s| !s.starts_with("localhost") || s == "localhost / none"));
    s.ok(&["goto", &site.other(&format!("/open?<script>fetch('{}')</script>", site.at("", "/api")))]);
    assert!(!site.seen_until("127.0.0.1 /api none").iter().any(|s| s == "127.0.0.1 /api bob"), "[{engine}]");
    // A wrong password goes out once.
    let (_, r) = s.run(&["goto", &site.at("ada:nope@", "/")]);
    assert!(r.to_string().contains("refused the name and password given"), "[{engine}] {r}");
    let seen = site.seen_until("127.0.0.1 / wrong");
    assert_eq!(seen.iter().filter(|s| s.ends_with("wrong")).count(), 1, "[{engine}] {seen:?}");
    // A login for any site.
    if scripts_too {
        s.ok(&["set", "credentials", "ada", PASSWORD[0]]);
    } else {
        let r = s.fails(&["set", "credentials", "ada", PASSWORD[0]]);
        assert!(r.contains("<site>") && !r.contains(PASSWORD[0]), "{r}");
        s.ok(&["set", "credentials", "ada", PASSWORD[0], &site.other("")]);
    }
    s.ok(&["goto", &site.other("/")]);
    greets("ada");
}

#[test]
fn signs_in_on_lightpanda() {
    signs_in_on("lightpanda");
}

#[test]
fn signs_in_on_moli() {
    signs_in_on("moli");
}

#[test]
fn signs_in_on_obscura() {
    signs_in_on("obscura");
}

/// The list of sites comes first, and the refusal names no password.
#[test]
fn with_allow_domains() {
    let (Some(site), true) = (Site::start(), chrome()) else { return };
    let s = Session::start(&["--allow-domains", "127.0.0.1"]);
    let ada = format!("ada:{}@", PASSWORD[1]);
    assert_eq!(s.open(&site.at(&ada, "/")), ADA);
    let refused = s.fails(&["goto", &site.other("/").replace("localhost", &format!("{ada}localhost"))]);
    assert!(refused.contains("--allow-domains") && !refused.contains(PASSWORD[1]), "{refused}");
    assert_eq!(s.open(&site.at("bob:pw-of-bob@", "/")), BOB);
    assert!(!site.seen_until("127.0.0.1 /api bob").iter().any(|s| s.starts_with("localhost")));
}

/// A page for everyone, with this body.
fn page(body: &str) -> String {
    let hex = |b: u8| if b.is_ascii_alphanumeric() { char::from(b).to_string() } else { format!("%{b:02X}") };
    format!("/open?{}", body.bytes().map(hex).collect::<String>())
}

/// Text for a request of a script's to `path`: its status, once it has one.
fn asks(path: &str) -> String {
    format!("fetch('{path}').then((r) => o.textContent = 'status ' + r.status)")
}

const BUTTON: &str = "<p id=o>asking</p><button id=b onclick=\"b.textContent = +b.textContent + 1\">0</button>";

/// A command that has 35 seconds, and needs far less.
fn soon<T>(what: &str, run: impl FnOnce() -> T) -> T {
    let started = std::time::Instant::now();
    let said = run();
    let took = started.elapsed();
    assert!(took.as_secs() < 15, "{what} took {took:?}");
    said
}

/// Nobody sees the window in which Chrome wants a login for a part of a
/// page. The part gets its 401, the page goes on and takes clicks, and a
/// note says what is missing.
#[test]
fn a_part_of_a_page_that_asks() {
    let Some(site) = Site::start().filter(|_| chrome()) else { return };
    let s = Session::traced();
    let pictures: String = (0..20).map(|n| format!("<img src=/{n}.png>")).collect();
    let script = |method: &str| BUTTON.to_string() + &format!("<script>{}</script>", asks(method));
    let parts = [
        ("GET", "/two", format!("{BUTTON}<iframe src=/two></iframe>"), ""),
        ("GET", "/x.png", format!("{BUTTON}<img src=/x.png>"), ""),
        ("GET", "/0.png", BUTTON.to_string() + &pictures, ""),
        ("GET", "/x.js", format!("{BUTTON}<script src=/x.js></script>"), ""),
        ("GET", "/api", script("/api"), "status 401"),
        ("GET", "/digest/api", script("/digest/api"), "status 401"),
        ("POST", "/api", script("/api', { method: 'POST' }, '"), "status 401"),
        ("GET", "/late/400/api", script("/late/400/api"), "status 401"),
    ];
    for (n, (method, path, body, says)) in parts.iter().enumerate() {
        let origin = site.named(n);
        let (_, went) = soon(path, || s.run(&["goto", &format!("{origin}{}", page(body))]));
        assert!(went["error"].is_null(), "{path}: {went}");
        let (_, waited) = soon(path, || s.run(&["wait", "--text", says]));
        let notes = format!("{} {}", went["notes"], waited["notes"]);
        let note = format!(
            ": the site asks for a name and password: \
             `set credentials <user> <password> {origin}`, then `goto` the page again"
        );
        assert_eq!(notes.matches("asks for a name and password").count(), 1, "{path}: {notes}");
        // Of many pictures any may be the first that is answered.
        let what = format!("{method} {origin}{path}");
        let what = if *path == "/0.png" { ".png" } else { &what };
        assert!(notes.contains(&format!("{what}{note}")), "{path}: {notes}");
        let clicked = s.ok(&["click", "#b"]);
        assert!(clicked.get("synthetic_click").is_none(), "{path}: {clicked}");
        assert_eq!(s.ok(&["get", "text", "#b"]), "1", "{path}");
        // From now on it says so at once: no window, and no second request.
        s.asked();
        site.seen();
        soon(path, || s.ok(&["reload"]));
        soon(path, || s.ok(&["wait", "--text", says]));
        let seen = site.seen();
        assert!(seen.iter().all(|line| !line.contains(" HEAD ")), "{path}: {seen:?}");
    }
    // The first of them again, with the login its note asks for.
    s.ok(&["set", "credentials", "ada", PASSWORD[0], &site.named(0)]);
    s.ok(&["goto", &format!("{}{}", site.named(0), page(&parts[0].2))]);
    s.ok(&["wait", "--text", "Hello ada"]);
}

/// The window opens at any moment, also while keys or clicks are on their
/// way: none of them is lost, and none comes twice.
#[test]
fn input_while_a_site_asks() {
    let Some(site) = Site::start().filter(|_| chrome()) else { return };
    let s = Session::start(&[]);
    let text = "a word that is longer than the time a site takes to ask for a login, by far";
    // What is typed asks.
    let body = format!("<p id=o>idle</p><input id=i autofocus onkeydown=\"if (!i.value) {}\">", asks("/api"));
    s.ok(&["goto", &format!("{}{}", site.named(0), page(&body))]);
    soon("type", || s.ok(&["type", text, "--selector", "#i"]));
    soon("wait", || s.ok(&["wait", "--text", "status 401"]));
    assert_eq!(s.ok(&["get", "value", "#i"]), text);
    // The page asked before.
    for n in 1..13 {
        let body = format!("{BUTTON}<input id=i><script>{}</script>", asks(&format!("/late/{}/api", 25 * n)));
        s.ok(&["goto", &format!("{}{}", site.named(n), page(&body)), "--wait", "commit"]);
        for _ in 0..3 {
            let clicked = soon("click", || s.ok(&["click", "#b"]));
            assert!(clicked.get("synthetic_click").is_none(), "{n}: {clicked}");
            soon("type", || s.ok(&["type", "ab", "--selector", "#i"]));
            soon("press", || s.ok(&["press", "c"]));
        }
        soon("wait", || s.ok(&["wait", "--text", "status 401"]));
        let got = s.ok(&["eval", "b.textContent + i.value"]);
        assert_eq!(got, "3abcabcabc", "the site asked after {} ms", 25 * n);
    }
}

/// The window opens after the first half of an input, and takes the other:
/// the press of a key, but not its release. The page gets the rest of a key
/// and goes on, whatever the input was.
#[test]
fn a_site_that_asks_halfway_through_an_input() {
    let Some(site) = Site::start().filter(|_| chrome()) else { return };
    let s = Session::start(&[]);
    // It asks, and is busy until the window is open.
    let asks =
        "if (!window.asked) { asked = 1; const t = performance.now(); FETCH; while (performance.now() - t < 300); }"
            .replace("FETCH", &asks("/api"));
    let inputs: [(&str, &[&str], &str); 6] = [
        ("keydown", &["press", "x"], "x keydown keyup"),
        ("keydown", &["type", "ab"], "ab keydown keyup keydown keyup"),
        ("mousedown", &["click", "#i"], ""),
        ("mousedown", &["dblclick", "#i"], ""),
        ("mousedown", &["drag", "#i", "#o"], ""),
        ("wheel", &["mouse", "wheel", "0", "50"], ""),
    ];
    for (n, (on, input, got)) in inputs.iter().enumerate() {
        let body = format!(
            "<p id=o>asking</p><input id=i autofocus on{on}=\"{asks}\">\
             <script>L = []; for (const t of ['keydown', 'keyup']) i.addEventListener(t, () => L.push(t))</script>"
        );
        s.ok(&["goto", &format!("{}{}", site.named(n), page(&body))]);
        s.ok(&["hover", "#i"]);
        soon(input[0], || s.ok(input));
        soon("wait", || s.ok(&["wait", "--text", "status 401"]));
        if !got.is_empty() {
            assert_eq!(s.ok(&["eval", "[i.value, ...L].join(' ')"]), *got, "{input:?}");
        }
    }
}

/// A site can ask with another question each time. Chrome's window for one
/// stays then: the page can't go on, and that is said, with what to do.
#[test]
fn a_question_that_is_never_the_same() {
    let Some(site) = Site::start().filter(|_| chrome()) else { return };
    let s = Session::start(&[]);
    let (frame, script) = ("/digest/new/frame", "/digest/new/api");
    let url = site.named(0) + &page(&format!("{BUTTON}<iframe src={frame}></iframe>"));
    if shell() {
        let (ok, went) = soon("goto", || s.run(&["goto", &url]));
        let note = format!("GET {}{frame}: the site asks for a name and password: `set", site.named(0));
        assert!(ok && went["notes"].to_string().contains(&note), "{went}");
        return;
    }
    let error = soon("goto", || s.fails(&["goto", &url]));
    let what = format!("GET {}{frame}: the site asks for a name and password, and the browser waits", site.named(0));
    assert!(error.contains(&what) && error.contains("or `goto` it again without a login"), "{error}");
    soon("goto", || s.ok(&["goto", &url]));
    s.ok(&["click", "#b"]);
    assert_eq!(s.ok(&["get", "text", "#b"]), "1");
    // A script's request: the click that is lost says why.
    s.ok(&["goto", &format!("{}{}", site.named(1), page(&format!("{BUTTON}<script>{}</script>", asks(script))))]);
    let why = soon("click", || s.ok(&["click", "#b"]))["synthetic_click"].to_string();
    assert!(why.contains(&format!("a name and password for GET {}{script}", site.named(1))), "{why}");
}

/// A tab that a page opens asks before navigera is on it.
#[test]
fn a_new_tab_that_asks() {
    let Some(site) = Site::start().filter(|_| chrome()) else { return };
    let s = Session::start(&[]);
    let opened = page(&format!("{BUTTON}<iframe src=/two></iframe>"));
    s.ok(&["goto", &site.at("", &page(&format!("<a href=\"{opened}\" target=_blank>New</a>")))]);
    s.ok(&["click", "--text", "New"]);
    let clicked = soon("click", || s.ok(&["click", "#b"]));
    assert!(clicked.get("synthetic_click").is_none(), "{clicked}");
    assert_eq!(s.ok(&["get", "text", "#b"]), "1");
    soon("wait", || s.ok(&["wait", "--load", "networkidle"]));
}

/// Chrome loads the next page twice when the tab leaves a site as that
/// asks. One that is good for one visit would be used up.
#[test]
fn the_page_after_one_that_asks_loads_once() {
    let Some(site) = Site::start().filter(|_| chrome()) else { return };
    let s = Session::start(&[]);
    for n in 0..6 {
        let next = site.at("", &page(&format!("next {n}")));
        let asks = site.named(n) + "/two";
        s.ok(&["goto", &next]);
        let (_, r) = s.run(&["goto", &asks]);
        assert!(r.to_string().contains("asks for a name and password"), "{r}");
        site.seen();
        // The browser may still have the page for `back`.
        let (go, least) = if n % 2 == 0 { (vec!["goto", &next], 1) } else { (vec!["back"], 0) };
        s.ok(&go);
        std::thread::sleep(std::time::Duration::from_millis(300));
        let seen = site.seen();
        assert!((least..=1).contains(&seen.len()), "{go:?}: {seen:?}");
    }
}

/// Slow answers in several tabs of one browser, of which one is in front: none
/// is taken for a window, and each tab gets its clicks and keys.
#[test]
fn slow_pages_side_by_side() {
    let Some(site) = Site::start().filter(|_| chrome()) else { return };
    let sessions: Vec<_> = (0..4).map(|_| Session::start(&[])).collect();
    std::thread::scope(|scope| {
        for (n, s) in sessions.iter().enumerate() {
            let body = format!("{BUTTON}<input id=i><script>{}</script>", asks("/slow"));
            let url = format!("{}{}", site.named(n), page(&body));
            scope.spawn(move || {
                s.ok(&["goto", &url, "--wait", "commit"]);
                std::thread::sleep(std::time::Duration::from_millis(400));
                for _ in 0..3 {
                    let started = std::time::Instant::now();
                    let clicked = s.ok(&["click", "#b"]);
                    s.ok(&["type", "ab", "--selector", "#i"]);
                    let took = started.elapsed();
                    assert!(clicked.get("synthetic_click").is_none() && took.as_secs() < 3, "{n}: {took:?} {clicked}");
                }
                s.ok(&["wait", "--text", "status 200"]);
                assert_eq!(s.ok(&["eval", "b.textContent + i.value"]), "3ababab", "{n}");
            });
        }
    });
    let seen = site.seen();
    assert!(seen.iter().all(|line| !line.contains(" HEAD ")), "{seen:?}");
}

/// A page that lets nobody after it hear of keys, with a request open: that
/// it says nothing of them is no window, and they are typed once.
#[test]
fn a_page_that_keeps_its_keys_to_itself() {
    let Some(site) = Site::start().filter(|_| chrome()) else { return };
    let s = Session::start(&[]);
    for (n, keeps) in ["['keydown']", "['keyup']", "['keydown', 'keyup']"].iter().enumerate() {
        let hears = format!("for (const t of {keeps}) addEventListener(t, (e) => e.stopImmediatePropagation(), true)");
        let body = format!("{BUTTON}<input id=i><script>{hears}; {}</script>", asks("/late/30000/api"));
        s.ok(&["goto", &format!("{}{}", site.named(n), page(&body)), "--wait", "commit"]);
        let started = std::time::Instant::now();
        s.ok(&["type", "ab", "--selector", "#i"]);
        s.ok(&["press", "c"]);
        s.ok(&["click", "#b"]);
        let took = started.elapsed();
        assert!(took.as_secs() < 3, "{keeps}: {took:?}");
        assert_eq!(s.ok(&["eval", "b.textContent + i.value"]), "1abc", "{keeps}");
    }
}

/// A site that never asks: no command more for a page that gets its answers,
/// and none of its slow ones is taken for a window.
#[test]
fn a_page_that_never_asks() {
    let Some(site) = Site::start().filter(|_| chrome()) else { return };
    let s = Session::traced();
    s.ok(&["goto", &site.at("", &page(&format!("{BUTTON}<iframe src='{}'></iframe>", page("in it"))))]);
    s.ok(&["click", "#b"]);
    assert!(!s.sent().contains("bringToFront"), "{}", s.sent());
    s.ok(&["goto", &site.at("", &page(&format!("{BUTTON}<input id=i><script>{}</script>", asks("/slow"))))]);
    s.ok(&["click", "#b"]);
    s.ok(&["type", "abc", "--selector", "#i"]);
    s.ok(&["wait", "--text", "status 200"]);
    assert_eq!(s.ok(&["eval", "b.textContent + i.value"]), "1abc");
    let seen = site.seen();
    assert_eq!(seen, ["127.0.0.1 /open none", "127.0.0.1 /open none", "127.0.0.1 /open none", "127.0.0.1 /slow none"]);
}
