//! Regression tests for edge cases an independent review reproduced on the
//! 0.2 branch (`tests/fixtures/edge_site.py` serves one page per case).
//! Each test drives the tool the way an agent does: one CLI process per
//! step against a named session.

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

fn tool_exe() -> String {
    env!("CARGO_BIN_EXE_navigera").to_string()
}

/// The fixture servers are Python; Windows installs it as `python`.
fn python() -> &'static str {
    if cfg!(windows) {
        "python"
    } else {
        "python3"
    }
}

/// Same resolver as the tool; `NAVIGERA_REQUIRE_BROWSER=1` (CI) forbids skipping.
fn chrome_available() -> bool {
    let found = navigera::browser::resolve_executable_for(None, true).is_some();
    assert!(
        found || std::env::var_os("NAVIGERA_REQUIRE_BROWSER").is_none(),
        "NAVIGERA_REQUIRE_BROWSER is set but no Chrome/Chromium was found"
    );
    found
}

struct Site {
    child: Child,
    base: String,
}

impl Drop for Site {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn start_site() -> Site {
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/edge_site.py");
    let mut child = Command::new(python())
        .arg(script)
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("python tests/fixtures/edge_site.py");
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).unwrap();
    let base = line
        .trim()
        .strip_prefix("LISTENING ")
        .and_then(|rest| rest.split_whitespace().next())
        .expect("LISTENING line")
        .to_string();
    Site { child, base }
}

struct Session {
    name: String,
}

impl Session {
    fn start(test: &str) -> Session {
        Self::start_with(test, &[])
    }

    fn start_with(test: &str, extra: &[&str]) -> Session {
        let name =
            std::env::temp_dir().join(format!("nv-edge-{test}-{}.sock", std::process::id())).display().to_string();
        let s = Session { name };
        s.ok(&[&["start", "--idle-timeout-s", "120"], extra].concat());
        s
    }

    /// Run one step from `cwd` (None: the test's own directory).
    fn run_in(&self, cwd: Option<&std::path::Path>, args: &[&str]) -> (Value, Duration) {
        let mut cmd = Command::new(tool_exe());
        cmd.arg("--session").arg(&self.name).args(args).stdin(Stdio::null());
        if let Some(dir) = cwd {
            cmd.current_dir(dir);
        }
        let started = Instant::now();
        let out = cmd.output().expect("run navigera");
        let took = started.elapsed();
        let text = String::from_utf8_lossy(&out.stdout);
        let value = serde_json::from_str(text.trim()).unwrap_or_else(|_| {
            panic!(
                "stdout must be one JSON object for {args:?}: {text}\nstderr: {}",
                String::from_utf8_lossy(&out.stderr)
            )
        });
        (value, took)
    }

    fn run(&self, args: &[&str]) -> (Value, Duration) {
        self.run_in(None, args)
    }

    fn ok(&self, args: &[&str]) -> Value {
        let (r, _) = self.run(args);
        assert_eq!(r["ok"], true, "{args:?} failed: {r}");
        r["result"].clone()
    }

    fn text(&self, js: &str) -> String {
        self.ok(&["eval", js]).as_str().unwrap_or_default().to_string()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = Command::new(tool_exe()).args(["--session", &self.name, "quit"]).stdin(Stdio::null()).output();
    }
}

/// A page that never finishes loading must not wedge the session: the click
/// returns with `loading: true`, and later ops don't wait on that page again.
#[test]
fn never_ending_page_does_not_wedge_the_session() {
    if !chrome_available() {
        return;
    }
    let site = start_site();
    let s = Session::start("hang");
    s.ok(&["goto", &format!("{}/hanglink", site.base)]);
    let (r, took) = s.run(&["click", "--text", "go hang", "--timeout-ms", "3000"]);
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(r["result"]["loading"], true, "{r}");
    assert!(took < Duration::from_secs(8), "click took {took:?}");
    // Committed for a while now: reading the partial page is immediate.
    std::thread::sleep(Duration::from_secs(2));
    let (r, took) = s.run(&["ax"]);
    assert!(took < Duration::from_secs(2), "ax after a hung load took {took:?}: {r}");
    let (r, took) = s.run(&["goto", &format!("{}/landed", site.base), "--timeout-ms", "3000"]);
    assert_eq!(r["ok"], true, "{r}");
    assert!(took < Duration::from_secs(3), "goto away took {took:?}");
}

/// A server that takes the connection and never answers: the goto times
/// out, and the tab is back to answering at once (its navigation cancelled),
/// not after another full timeout for every op that follows.
#[test]
fn a_goto_nobody_answers_leaves_the_tab_usable() {
    if !chrome_available() {
        return;
    }
    let mute = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = mute.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let mut held = Vec::new();
        for c in mute.incoming().flatten() {
            held.push(c);
        }
    });
    let s = Session::start("mute");
    let (r, took) = s.run(&["goto", &format!("http://127.0.0.1:{port}/x"), "--timeout-ms", "2000"]);
    assert_eq!(r["ok"], false, "{r}");
    let said = r["error"].as_str().unwrap();
    assert!(said.contains("no answer from the site within 2000 ms") && !said.contains("browser"), "{said}");
    assert!(took < Duration::from_secs(8), "goto took {took:?}");
    for op in [&["url"][..], &["ax"], &["eval", "document.title"]] {
        let (r, took) = s.run(op);
        assert_eq!(r["ok"], true, "{op:?}: {r}");
        assert!(took < Duration::from_secs(2), "{op:?} after the dead goto took {took:?}");
    }
}

/// What a [`Fickle`] server does with a request.
enum Does {
    Page(String),
    /// The page, but the connection ends before all of it came.
    Half(&'static str),
    /// The same, once the page shows that half: it says so with a request
    /// for [`SHOWN`]. When a load fails, Chrome drops what it has not parsed
    /// by then, now and then all of it, and it never comes back.
    HalfShown(&'static str),
    /// No page: a 204.
    Nothing,
    /// This status, and no page.
    Fails(&'static str),
    /// The request is taken and never answered.
    Silence,
    /// This page, four seconds later.
    Late(String),
}

/// Where a [`Does::HalfShown`] page asks for its end.
const SHOWN: &str = "/shown";

/// A server on a port of its own that may answer another way each time:
/// `does(path, how often that path was asked for before)`.
struct Fickle {
    base: String,
    port: u16,
    over: std::sync::Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Fickle {
    fn start(does: impl Fn(&str, usize) -> Does + Send + 'static) -> Fickle {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let over = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let ends = over.clone();
        let thread = std::thread::spawn(move || {
            let (mut asked, mut held) = (std::collections::HashMap::<String, usize>::new(), Vec::new());
            let mut halves: Vec<std::net::TcpStream> = Vec::new();
            for mut c in listener.incoming().flatten() {
                if ends.load(std::sync::atomic::Ordering::SeqCst) {
                    return;
                }
                let _ = c.set_read_timeout(Some(Duration::from_secs(5)));
                let (mut head, mut buffer) = (Vec::new(), [0u8; 4096]);
                while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                    match c.read(&mut buffer) {
                        Ok(n) if n > 0 => head.extend_from_slice(&buffer[..n]),
                        _ => break,
                    }
                }
                let head = String::from_utf8_lossy(&head).to_string();
                // A connection opened ahead, and never used.
                let Some(path) = head.split(' ').nth(1) else { continue };
                let before = asked.entry(path.to_string()).or_default();
                let top =
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nCache-Control: no-store\r\nConnection: close\r\n";
                let page = |body: String| format!("{top}Content-Length: {}\r\n\r\n{body}", body.len());
                let half = |body: &str| format!("{top}Content-Length: {}\r\n\r\n{body}", body.len() + 400);
                if path == SHOWN {
                    // Dropped, they are closed.
                    halves.clear();
                }
                let answer = match does(path, *before) {
                    Does::Page(body) => page(body),
                    Does::Late(body) => {
                        let late = page(body);
                        std::thread::spawn(move || {
                            std::thread::sleep(Duration::from_secs(4));
                            let _ = c.write_all(late.as_bytes());
                        });
                        continue;
                    }
                    Does::Half(body) => half(body),
                    Does::HalfShown(body) => {
                        let _ = c.write_all(half(body).as_bytes());
                        halves.push(c);
                        continue;
                    }
                    Does::Nothing => "HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n".to_string(),
                    Does::Fails(status) => {
                        format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    }
                    Does::Silence => {
                        held.push(c);
                        continue;
                    }
                };
                *before += 1;
                let _ = c.write_all(answer.as_bytes());
                let _ = c.shutdown(std::net::Shutdown::Write);
            }
        });
        Fickle { base: format!("http://127.0.0.1:{port}"), port, over, thread: Some(thread) }
    }

    /// From here on nothing answers on that port.
    fn gone(&mut self) {
        self.over.store(true, std::sync::atomic::Ordering::SeqCst);
        let _ = std::net::TcpStream::connect(("127.0.0.1", self.port));
        let _ = self.thread.take().map(|t| t.join());
    }
}

impl Drop for Fickle {
    fn drop(&mut self) {
        self.gone();
    }
}

fn a_page(title: &str, body: &str) -> Does {
    Does::Page(format!("<!doctype html><title>{title}</title><h1>{title}</h1>{body}"))
}

/// Whether `r` was there long before the command's limit, 30 s.
fn soon(took: Duration) -> bool {
    took < Duration::from_secs(12)
}

/// A page that stops coming halfway is told at once, not after the whole
/// limit: by the command that asked for it as an error, by any other once as
/// a note. The part that came can be read. A page that stops its own load is
/// as it wants to be.
#[test]
fn a_page_that_breaks_off_is_told_at_once() {
    if !chrome_available() {
        return;
    }
    const HALF: &str = "<!doctype html><title>half</title><h1>Half of it</h1><p>the rest";
    const READ: &str =
        "<!doctype html><title>half</title><h1>Half of it</h1><p>the rest</p><script>fetch('/shown')</script>";
    let site = Fickle::start(|path, before| match path {
        SHOWN => Does::Nothing,
        "/read" => Does::HalfShown(READ),
        "/half" => Does::Half(HALF),
        // Whole the first time.
        "/once" if before == 0 => a_page("whole", "<a href=/half>on</a>"),
        "/once" => Does::Half(HALF),
        "/stops" => a_page("stops", "<script>window.stop()</script><p>never read"),
        _ => a_page("whole", "<a href=/half>on</a>"),
    });
    let s = Session::start("halfway");
    let at = |path: &str| format!("{}{path}", site.base);
    let fails = |args: &[&str]| {
        let (r, took) = s.run(&[args, &["--timeout-ms", "30000"]].concat());
        let said = r["error"].as_str().unwrap_or_default().to_string();
        assert!(said.contains("stopped coming halfway") && said.contains("net::ERR_"), "{args:?}: {r}");
        assert!(soon(took), "{args:?} took {took:?}");
    };
    fails(&["goto", &at("/read")]);
    let (r, _) = s.run(&["ax"]);
    // A note on the page's own request may come, none on the page again.
    let again = r["notes"].to_string().contains("halfway");
    assert!(r["result"].as_str().unwrap().contains("Half of it") && !again, "said once: {r}");
    fails(&["goto", &at("/half")]);
    fails(&["goto", &at("/half"), "--wait", "domcontentloaded"]);

    s.ok(&["goto", &at("/once")]);
    fails(&["reload"]);
    s.ok(&["goto", &at("/two")]);
    fails(&["back"]);
    s.ok(&["goto", &at("/three")]);
    let (r, took) = s.run(&["click", "--text", "on", "--timeout-ms", "30000"]);
    assert!(r["ok"] == true && r["notes"].to_string().contains("stopped coming halfway"), "{r}");
    assert!(soon(took), "the click took {took:?}");
    let (r, _) = s.run(&["url"]);
    assert!(r["ok"] == true && r.get("notes").is_none(), "said once: {r}");

    let (r, took) = s.run(&["goto", &at("/stops"), "--timeout-ms", "30000"]);
    assert!(r["ok"] == true && r.get("notes").is_none() && soon(took), "{took:?}: {r}");
}

/// The server is gone: a command that opens a page fails and says why, and
/// one that led there says it in a note, both of them once. `ok` on the
/// browser's own error page told an agent that all was well.
#[test]
fn a_page_that_never_came_is_told() {
    if !chrome_available() {
        return;
    }
    let mut site = Fickle::start(|path, _| {
        a_page(
            path,
            "<a href=/away>away</a> <a href=/new target=_blank>tab</a> <button onclick=\"location='/go'\">go</button>",
        )
    });
    let s = Session::start("gone");
    let at = |path: &str| format!("{}{path}", site.base);
    let (one, two, away, new, go, no) = (at("/one"), at("/two"), at("/away"), at("/new"), at("/go"), at("/no"));
    // Tabs that are on their page before the server goes.
    for _ in 0..3 {
        s.ok(&["goto", &one]);
        s.ok(&["goto", &two]);
        s.ok(&["tab-new", &two]);
    }
    site.gone();
    let refused = "nothing answered on that port";
    for (args, address) in [(&["reload"][..], &two), (&["goto", &one], &one), (&["tab-new", &one], &one)] {
        let (r, _) = s.run(args);
        let said = r["error"].as_str().unwrap_or_default();
        assert!(r["ok"] == false && said.contains(address.as_str()) && said.contains(refused), "{args:?}: {r}");
        let (r, _) = s.run(&["ax"]);
        // On a busy machine a read may have waited, and says so.
        let mut notes = r["notes"].as_array().into_iter().flatten().filter_map(|note| note.as_str());
        assert!(r["ok"] == true && notes.all(|n| n.starts_with("waited ")), "{args:?}, said once: {r}");
    }
    s.ok(&["tab-close"]);
    // At once after it: the browser may still be putting up its error page.
    for _ in 0..3 {
        s.run(&["goto", &no]);
        let (r, _) = s.run(&["forward"]);
        assert!(r["error"].as_str().unwrap_or_default().contains("no next history entry"), "{r}");
    }
    for (text, address) in [("away", &away), ("go", &go), ("tab", &new)] {
        s.ok(&["tab-close"]);
        let (r, _) = s.run(&["click", "--text", text]);
        let said = r["notes"].to_string();
        assert!(r["ok"] == true && said.contains(address.as_str()) && said.contains(refused), "{text}: {r}");
        let (r, _) = s.run(&["url"]);
        assert!(r["ok"] == true && r.get("notes").is_none(), "{text}, said once: {r}");
    }
    // The last tab is the one the link opened: the one before it went back.
    s.ok(&["tab-close"]);
    let (r, _) = s.run(&["back"]);
    assert!(r["ok"] == false && r["error"].as_str().unwrap().contains(refused), "{r}");
}

/// An error status with no page to it is told once, by the command that led
/// there: Chrome shows an error page of its own then, its headless shell an
/// empty one.
#[test]
fn an_error_without_a_page_is_told_once() {
    if !chrome_available() {
        return;
    }
    let site = Fickle::start(|path, _| match path {
        "/broken" => Does::Fails("500 Internal Server Error"),
        _ => a_page(path, "<a href=/broken>broken</a>"),
    });
    let s = Session::start("no-page");
    let (home, broken) = (format!("{}/", site.base), format!("{}/broken", site.base));
    for args in [&["click", "--text", "broken"][..], &["goto", &broken]] {
        s.ok(&["goto", &home]);
        let (r, _) = s.run(args);
        let mut said = r["notes"].as_array().cloned().unwrap_or_default();
        said.extend(r.get("error").cloned());
        assert!(said.len() == 1 && said[0].as_str().unwrap().contains("the server answered 500"), "{args:?}: {r}");
        let (r, _) = s.run(&["url"]);
        assert!(r["ok"] == true && r.get("notes").is_none(), "{args:?}, said once: {r}");
    }
}

/// A site that stops answering: `reload` and `back` end at their limit and
/// leave the tab as it was, as `goto` does. After a click the tab is on its
/// way still: each answer names the site it waits for, and the browser is
/// not blamed.
#[test]
fn a_site_that_stops_answering_is_named_and_leaves_the_tab_usable() {
    if !chrome_available() {
        return;
    }
    let site = Fickle::start(|path, before| match before {
        1.. if path != "/other" => Does::Silence,
        _ => a_page(path, "<a href=/one>first</a>"),
    });
    let s = Session::start("silent");
    let at = |path: &str| format!("{}{path}", site.base);
    s.ok(&["goto", &at("/one")]);
    s.ok(&["goto", &at("/two")]);
    // The limit after the command, and before it.
    for args in [&["reload", "--timeout-ms", "1500"][..], &["--timeout-ms", "1500", "back"]] {
        let (r, took) = s.run(args);
        // Chrome can have the page before still and bring it back without
        // asking the site, about once in a hundred times: then it is there.
        if args.contains(&"back") && r["ok"] == true {
            assert_eq!(r["result"]["title"], "/one", "{r}");
            continue;
        }
        assert!(r["error"].as_str().unwrap_or_default().contains("no answer from the site within"), "{args:?}: {r}");
        assert!(took < Duration::from_secs(8), "{args:?} took {took:?}");
        let (r, took) = s.run(&["url"]);
        assert_eq!(r["result"]["title"], "/two", "{r}");
        assert!(took < Duration::from_secs(2), "url after {args:?} took {took:?}");
    }
    let (r, took) = s.run(&["click", "--text", "first", "--timeout-ms", "1500"]);
    let waits_for = format!("{} has not answered in the ", at("/one"));
    assert!(r["result"]["loading"] == true && r["notes"].to_string().contains(&waits_for), "{r}");
    assert!(took < Duration::from_secs(8), "the click took {took:?}");
    let (r, took) = s.run(&["ax", "--timeout-ms", "1500"]);
    let said = r["error"].as_str().unwrap_or_default();
    assert!(said.contains(&waits_for) && !said.contains("the browser did not answer"), "{r}");
    assert!(took < Duration::from_secs(5), "ax took {took:?}");
    s.ok(&["goto", &at("/other")]);
}

/// The same in a tab that the click opens: it is there, and costs no more
/// than the click's own limit. One that the page writes itself loads
/// nothing, so nothing is waited for: that took five seconds.
#[test]
fn a_new_tab_costs_a_click_no_more_than_its_page_takes() {
    if !chrome_available() {
        return;
    }
    let site = Fickle::start(|path, _| match path {
        "/silent" => Does::Silence,
        "/slow" => Does::Late("<!doctype html><title>slow</title><h1>It came</h1>".into()),
        _ => a_page(
            "Shop",
            "<a href=/silent target=_blank>link</a> <a href=/slow target=_blank>slow</a> \
             <button onclick=\"window.open('/silent')\">script</button> \
             <button onclick=\"window.open('about:blank').document.write('<h1>Written</h1>')\">written</button>",
        ),
    });
    let s = Session::start("tabs");
    let silent = format!("{}/silent has not answered in the ", site.base);
    s.ok(&["goto", &format!("{}/", site.base)]);
    for text in ["link", "script"] {
        let (r, took) = s.run(&["click", "--text", text, "--timeout-ms", "1500"]);
        assert!(r["new_tabs"] == json!([1]) && r["notes"].to_string().contains(&silent), "{text}: {r}");
        assert!(took < Duration::from_secs(8), "{text} took {took:?}");
        let (r, took) = s.run(&["url"]);
        assert!(r["result"]["tab"] == 1 && r["notes"].to_string().contains(&silent), "{text}: {r}");
        assert!(took < Duration::from_secs(2), "{text}: url took {took:?}");
        s.ok(&["tab-close"]);
    }
    for (text, shows, limit) in [("written", "Written", 3), ("slow", "It came", 8)] {
        let (r, took) = s.run(&["click", "--text", text]);
        assert_eq!(r["new_tabs"], json!([1]), "{text}: {r}");
        assert!(took < Duration::from_secs(limit), "{text} took {took:?}");
        let ax = s.ok(&["ax"]).to_string();
        assert!(ax.contains(shows), "{text}: {ax}");
        s.ok(&["tab-close"]);
    }
}

/// While the tab is on its way to a silent site, Chrome answers nothing about
/// the page before it. A command with a limit of its own took the session's
/// 35 seconds then, some of them twice, and `url` gave an empty address after
/// them. A site that is only slow is waited for.
#[test]
fn a_silent_site_costs_a_command_no_more_than_its_own_limit() {
    if !chrome_available() {
        return;
    }
    let site = Fickle::start(|path, _| match path {
        "/silent" => Does::Silence,
        "/slow" => Does::Late("<!doctype html><title>slow</title><h1>It came</h1>".into()),
        _ => a_page("Shop", "<a href=/silent>silent</a> <a href=/slow>slow</a> <input>"),
    });
    let s = Session::start("awaited");
    let (home, silent) = (format!("{}/", site.base), format!("{}/silent has not answered in the ", site.base));
    s.ok(&["goto", &home]);
    let (r, _) = s.run(&["click", "--text", "silent", "--timeout-ms", "500"]);
    let here = |r: &Value| {
        let (now, notes) = (&r["result"], r["notes"].to_string());
        now["url"] == json!(home) && now["title"] == "Shop" && now["loading"] == true && notes.contains(&silent)
    };
    assert!(here(&r), "{r}");
    for _ in 0..2 {
        let (r, took) = s.run(&["url"]);
        assert!(here(&r), "{r}");
        assert!(took < Duration::from_secs(2), "url took {took:?}");
    }
    let (r, took) = s.run(&["title"]);
    assert!(r["result"] == "Shop" && r["notes"].to_string().contains(&silent), "{r}");
    assert!(took < Duration::from_secs(2), "title took {took:?}");
    for args in [
        &["wait", "--text", "never"][..],
        &["get", "text", "--selector", "h1"],
        &["is", "visible", "--selector", "h1"],
        &["click", "--selector", "h1"],
        &["fill", "--selector", "input", "--value", "a"],
        &["ax"],
    ] {
        let (r, took) = s.run(&[args, &["--timeout-ms", "300"]].concat());
        assert!(r["error"].as_str().unwrap_or_default().contains(&silent), "{args:?}: {r}");
        assert!(took < Duration::from_secs(4), "{args:?} took {took:?}");
    }
    // Its limit once, not once for the site and once more for the text.
    let (r, _) = s.run(&["wait", "--text", "never", "--timeout-ms", "6000"]);
    assert!(r["error"].as_str().unwrap_or_default().contains("not seen within 6000 ms: http"), "{r}");
    assert!(r["elapsed_ms"].as_f64().unwrap() < 8000.0, "{r}");
    // A picture of the page before, and it says so.
    let shot = std::env::temp_dir().join(format!("{}-awaited.png", s.name));
    let (r, took) = s.run(&["screenshot", shot.to_str().unwrap(), "--timeout-ms", "1000"]);
    let _ = std::fs::remove_file(&shot);
    assert!(r["ok"] == true && r["notes"].to_string().contains(&silent), "{r}");
    assert!(took < Duration::from_secs(5), "screenshot took {took:?}");

    // A slow one: a command waits for it as long as it may.
    s.ok(&["goto", &home]);
    s.ok(&["click", "--text", "slow", "--timeout-ms", "500"]);
    assert_eq!(s.ok(&["get", "text", "--selector", "h1", "--timeout-ms", "20000"]), "It came");
    // Nor does a command that the site held back count against the tab.
    s.ok(&["goto", &home]);
    let (r, _) = s.run(&["eval", "() => { location = '/slow'; return new Promise(() => {}) }", "--timeout-ms", "300"]);
    assert_eq!(r["ok"], false, "{r}");
    assert_eq!(s.ok(&["get", "text", "--selector", "h1"]), "It came");
}

/// A page whose script never ends answers nothing. What reads it ends a few
/// seconds after its own limit, not after the session's 35, and says whose
/// doing it is; the address comes from the browser.
#[test]
fn a_page_stuck_in_its_own_script_is_not_waited_for_past_the_limit() {
    if !chrome_available() {
        return;
    }
    let site = Fickle::start(|_, _| a_page("Shop", ""));
    let s = Session::start("stuck");
    let home = format!("{}/", site.base);
    s.ok(&["goto", &home]);
    s.ok(&["eval", "setTimeout(() => { for (;;); }, 300)"]);
    let (r, took) = s.run(&["wait", "--ms", "500"]);
    assert!(r["ok"] == true && took < Duration::from_secs(6), "{took:?}: {r}");
    // Several questions to the page, one limit for all of them.
    let (r, _) = s.run(&["wait", "--text", "never", "--timeout-ms", "300"]);
    assert!(r["error"].as_str().unwrap_or_default().ends_with("a script of its own may keep it busy"), "{r}");
    assert!(r["elapsed_ms"].as_f64().unwrap() < 7000.0, "{r}");
    let (r, took) = s.run(&["url"]);
    assert!(r["result"]["url"] == json!(home) && r["result"]["title"] == "Shop", "{r}");
    assert!(r["notes"].to_string().contains("cdp Runtime.terminateExecution"), "{r}");
    assert!(took < Duration::from_secs(9), "url took {took:?}");
    // What the note says to do.
    s.ok(&["cdp", "Runtime.terminateExecution"]);
    assert_eq!(s.ok(&["get", "text", "--selector", "h1"]), "Shop");
    let (r, _) = s.run(&["url"]);
    assert!(r["result"]["url"] == json!(home) && r.get("notes").is_none(), "{r}");
}

/// `reload` and `back` onto an answer without a page (a 204): the tab stays
/// where it was, and the command says so at once.
#[test]
fn a_reload_that_brings_no_page_says_so() {
    if !chrome_available() {
        return;
    }
    let site = Fickle::start(|path, before| match path {
        "/one" if before > 0 => Does::Nothing,
        _ => a_page(path, ""),
    });
    let s = Session::start("nopage");
    s.ok(&["goto", &format!("{}/one", site.base)]);
    for (args, stays) in [("reload", "/one"), ("back", "/two")] {
        let (r, took) = s.run(&[args, "--timeout-ms", "30000"]);
        assert!(r["error"].as_str().unwrap_or_default().contains("answered without a page"), "{args}: {r}");
        assert!(soon(took), "{args} took {took:?}");
        assert_eq!(s.ok(&["url"])["title"], stays);
        // A page that a request of its own got a `no-store` answer for is not
        // kept in Chrome's back/forward cache. The one for its icon does it
        // too, but may come too late: `back` showed the kept page then.
        s.ok(&["eval", "fetch('/asked').then((r) => r.text()).then(() => 1)"]);
        s.ok(&["goto", &format!("{}/two", site.base)]);
    }
}

/// With the default pipe transport, the first command after the browser
/// dies fails at once and says why.
#[cfg(target_os = "linux")]
#[test]
fn browser_death_is_reported_at_once() {
    if !chrome_available() {
        return;
    }
    // The browser of its own this checks is a child of the session server.
    let s = Session::start_with("death", &["--own-browser"]);
    s.ok(&["goto", "about:blank"]);
    let server_pid = session_server_pid(&s.name).expect("session server pid");
    let chrome = children_of(server_pid)
        .into_iter()
        .find(|pid| comm(*pid).is_some_and(|c| c.contains("chrom") || c.contains("headless")))
        .expect("the session's browser process");
    let _ = Command::new("kill").args(["-9", &chrome.to_string()]).status();
    std::thread::sleep(Duration::from_millis(300));
    let (r, took) = s.run(&["title"]);
    assert_eq!(r["ok"], false, "{r}");
    assert!(took < Duration::from_secs(3), "first op after death took {took:?}");
    let err = r["error"].as_str().unwrap_or_default();
    assert!(err.contains("browser is gone"), "{err}");
}

#[cfg(target_os = "linux")]
fn session_server_pid(socket: &str) -> Option<u32> {
    // The server is the process whose argv names this session socket.
    for entry in std::fs::read_dir("/proc").ok()?.flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else { continue };
        let cmdline = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
        let argv = String::from_utf8_lossy(&cmdline).replace('\0', " ");
        if argv.contains(socket) && argv.contains(" serve") {
            return Some(pid);
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn children_of(parent: u32) -> Vec<u32> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else { continue };
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
        // Field 4 (after the parenthesised comm) is the parent pid.
        let ppid = stat
            .rsplit_once(") ")
            .and_then(|(_, rest)| rest.split_whitespace().nth(1))
            .and_then(|p| p.parse::<u32>().ok());
        if ppid == Some(parent) {
            out.push(pid);
        }
    }
    out
}

#[cfg(target_os = "linux")]
fn comm(pid: u32) -> Option<String> {
    std::fs::read_to_string(format!("/proc/{pid}/comm")).ok()
}

/// A popup still loading is waited for, not read as a blank page.
#[test]
fn slow_popup_is_loaded_before_it_is_read() {
    if !chrome_available() {
        return;
    }
    let site = start_site();
    let s = Session::start("popup");
    s.ok(&["goto", &format!("{}/popup", site.base)]);
    let (r, _) = s.run(&["click", "--text", "open slow"]);
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(r["new_tabs"], serde_json::json!([1]), "{r}");
    let ax = s.ok(&["ax"]);
    assert!(ax.as_str().unwrap_or_default().contains("slow page"), "{ax}");
}

/// `--text` never matches <head> content (the <title>), and visible beats
/// hidden.
#[test]
fn text_target_ignores_the_document_title() {
    if !chrome_available() {
        return;
    }
    let site = start_site();
    let s = Session::start("title");
    s.ok(&["goto", &format!("{}/title", site.base)]);
    let state = s.ok(&["click", "--text", "Products"]);
    assert!(state["url"].as_str().unwrap_or_default().ends_with("/landed"), "{state}");
}

/// Text with characters outside ASCII comes back exactly: a big text is sent
/// as base64 of its UTF-8 (Chrome escapes each such character otherwise),
/// and a short one that happens to start with that encoding's mark too.
#[test]
fn text_outside_ascii_comes_back_exactly() {
    if !chrome_available() {
        return;
    }
    let s = Session::start("utf8text");
    let unit = "é日😀a";
    s.ok(&[
        "eval",
        &format!(
            "() => {{ document.body.textContent = {}.repeat(20000); \
             const m = document.createElement('div'); m.id = 'm'; m.hidden = true; \
             m.textContent = '\\u0001nv:b64:' + 'x'; document.body.append(m); return 1; }}",
            serde_json::to_string(unit).unwrap()
        ),
    ]);
    let all = s.ok(&["text"]);
    let all = all.as_str().unwrap_or_default();
    assert!(
        all.starts_with(&unit.repeat(20000)),
        "{} chars, starts {:?}",
        all.chars().count(),
        all.chars().take(10).collect::<String>()
    );
    assert_eq!(s.ok(&["text", "--selector", "#m"]), "\u{1}nv:b64:x");
    let hits = s.ok(&["text", "--grep", "😀a"]).to_string();
    assert!(hits.contains("😀a"), "{hits}");
}

/// A page that cannot encode its text (no `Uint8Array.prototype.toBase64`,
/// as before Chrome 140, or a `TextEncoder` the page replaced) still gives
/// it back as it is, a text that looks like navigera's mark included; a
/// lone UTF-16 surrogate comes back as U+FFFD at once, short or long, where
/// a short one used to leave the command waiting for its timeout.
#[test]
fn text_comes_back_as_the_page_had_it_when_it_cannot_be_encoded() {
    if !chrome_available() {
        return;
    }
    let s = Session::start("rawtext");
    let set = |setup: &str, text: &str| {
        s.ok(&["goto", "about:blank"]);
        s.ok(&["eval", &format!("() => {{ {setup}; document.body.textContent = {text}; return 1; }}")]);
    };
    let long = "é".repeat(20000);
    for (setup, why) in [
        ("delete Uint8Array.prototype.toBase64", "no toBase64"),
        ("globalThis.TextEncoder = undefined", "no TextEncoder"),
    ] {
        for text in ["\u{1}nv:b64:SGk=", "\u{1}nv:b64:x", "\u{1}nv:raw:x", &long] {
            set(setup, &serde_json::to_string(text).unwrap());
            let got = s.ok(&["text"]);
            let got = got.as_str().unwrap_or_default();
            assert!(
                got == text,
                "{why}: {} chars back, starts {:?}",
                got.chars().count(),
                got.chars().take(12).collect::<String>()
            );
        }
    }
    let started = Instant::now();
    set("", "'a\\ud800b'");
    assert_eq!(s.ok(&["text"]), "a\u{fffd}b");
    assert_eq!(s.ok(&["eval", "'\\udc00' + '\\ud83d\\ude00'"]), "\u{fffd}😀");
    set("", "'a'.repeat(16383) + '\\ud800é'");
    let got = s.ok(&["text"]);
    assert!(
        got.as_str().is_some_and(|t| t.ends_with("a\u{fffd}é") && t.len() == 16383 + 3 + 2),
        "{:?}",
        got.as_str().map(str::len)
    );
    // The page's tree too, and what only its styles make clickable.
    set("", "''");
    s.ok(&[
        "eval",
        "() => { document.body.innerHTML = '<div style=cursor:pointer onclick=1>Go</div><p>x\\ud800</p>'; return 1; }",
    ]);
    let ax = s.ok(&["ax"]);
    assert!(ax.as_str().is_some_and(|t| t.contains("clickable [ref=") && t.contains("x\u{fffd}")), "{ax}");
    assert!(started.elapsed() < Duration::from_secs(10), "lone surrogates took {:?}", started.elapsed());
}

/// A styled checkbox (input covered by its own label's box) gets a trusted
/// click through the label, without the 3 s covered-element wait.
#[test]
fn styled_checkbox_gets_a_trusted_click() {
    if !chrome_available() {
        return;
    }
    let site = start_site();
    let s = Session::start("checkbox");
    s.ok(&["goto", &format!("{}/checkbox", site.base)]);
    let (r, took) = s.run(&["click", "--selector", "#agree"]);
    assert_eq!(r["ok"], true, "{r}");
    assert!(took < Duration::from_secs(2), "click took {took:?}");
    assert_eq!(s.text("document.getElementById('out').textContent"), "trusted=true checked=true");
}

/// Refs inside a cross-origin iframe get trusted clicks (coordinates from
/// CDP, since the frame can't see its own offset).
#[test]
fn cross_origin_iframe_ref_click_is_trusted() {
    if !chrome_available() {
        return;
    }
    let site = start_site();
    let s = Session::start("xframe");
    s.ok(&["goto", &format!("{}/xframe", site.base)]);
    s.ok(&["wait", "--ms", "300"]);
    let ax = s.ok(&["ax"]).as_str().unwrap_or_default().to_string();
    let line = ax.lines().find(|l| l.contains("Pay now")).unwrap_or_else(|| panic!("no Pay now in:\n{ax}"));
    let r = line.split("ref=").nth(1).unwrap().chars().take_while(char::is_ascii_digit).collect::<String>();
    s.ok(&["click", &r]);
    let after = s.ok(&["ax"]).as_str().unwrap_or_default().to_string();
    assert!(after.contains("clicked trusted=true"), "{after}");
}

/// A ref inside a cross-origin iframe is located from inside the frame,
/// the frame named from the page that holds it; the locator finds it again.
#[test]
fn a_ref_in_a_cross_origin_frame_is_located_with_its_frame() {
    if !chrome_available() {
        return;
    }
    let site = start_site();
    let s = Session::start("xlocate");
    s.ok(&["goto", &format!("{}/xframe", site.base)]);
    s.ok(&["wait", "--ms", "300"]);
    let ax = s.ok(&["ax"]).as_str().unwrap_or_default().to_string();
    let line = ax.lines().find(|l| l.contains("Pay now")).unwrap_or_else(|| panic!("no Pay now in:\n{ax}"));
    let r = line.split("ref=").nth(1).unwrap().chars().take_while(char::is_ascii_digit).collect::<String>();
    let found = s.ok(&["locate", &r]);
    let first: Vec<String> = found["locators"][0]["flags"]
        .as_array()
        .unwrap_or_else(|| panic!("no locator: {found}"))
        .iter()
        .map(|f| f.as_str().unwrap().to_string())
        .collect();
    assert!(first.iter().any(|f| f == "--frame"), "{found}");
    let mut click = vec!["click"];
    click.extend(first.iter().map(String::as_str));
    s.ok(&click);
    let after = s.ok(&["ax"]).as_str().unwrap_or_default().to_string();
    assert!(after.contains("clicked trusted=true"), "{after}");
}

/// A relative upload path means the caller's directory, not the session
/// server's; screenshots report where they were written.
#[test]
fn relative_paths_resolve_in_the_callers_directory() {
    if !chrome_available() {
        return;
    }
    let site = start_site();
    let s = Session::start("paths");
    let dir = std::env::temp_dir().join(format!("nv-edge-cwd-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("doc.txt"), "hello").unwrap();
    s.ok(&["goto", &format!("{}/upload", site.base)]);
    let (r, _) = s.run_in(Some(&dir), &["upload", "--selector", "#f", "doc.txt"]);
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(s.text("document.getElementById('o').textContent"), "doc.txt:5");
    let (r, _) = s.run_in(Some(&dir), &["screenshot", "shot.png"]);
    assert_eq!(r["ok"], true, "{r}");
    assert!(dir.join("shot.png").exists(), "{r}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The browser takes a file from the disk itself: one too large to be sent
/// to it, under any name, also when no locale is set. The page hears of it as
/// when a person picks one, and a field gets nothing it doesn't take.
#[test]
fn an_upload_of_any_name_and_size_arrives() {
    if !chrome_available() {
        return;
    }
    let name = std::env::temp_dir().join(format!("nv-edge-names-{}.sock", std::process::id()));
    let s = Session { name: name.display().to_string() };
    let start = Command::new(tool_exe())
        .args(["--session", &s.name, "start", "--own-browser", "--idle-timeout-s", "120"])
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .output();
    assert!(start.as_ref().is_ok_and(|out| out.status.success()), "{start:?}");
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name).display().to_string();
    let (scan, folder) = (path("r\u{e9}sum\u{e9}.bin"), path("\u{e9}t\u{e9}"));
    std::fs::File::create(&scan).unwrap().set_len(60_000_000).unwrap();
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(dir.path().join("\u{e9}t\u{e9}/note.txt"), "in it").unwrap();
    s.ok(&["goto", "data:text/html,<input type=file id=one><input type=file id=folder webkitdirectory><p>Text</p>"]);
    s.ok(&[
        "eval",
        "() => { window.heard = []; \
         for (const e of ['input', 'change']) document.addEventListener(e, (e) => heard.push(e.type, e.isTrusted), true); \
         window.held = (id) => Promise.all([...document.getElementById(id).files].map((f) => \
           f.slice(-1).arrayBuffer().then((end) => [f.webkitRelativePath || f.name, f.size, end.byteLength], () => 'unreadable'))) }",
    ]);
    let held = |id: &str| s.ok(&["eval", &format!("held('{id}')")]);
    s.ok(&["upload", "--selector", "#one", &scan]);
    assert_eq!(held("one"), serde_json::json!([["r\u{e9}sum\u{e9}.bin", 60_000_000, 1]]));
    assert_eq!(s.ok(&["eval", "heard"]), serde_json::json!(["input", true, "change", true]));
    s.ok(&["upload", "--selector", "#folder", &folder]);
    assert_eq!(held("folder"), serde_json::json!([["\u{e9}t\u{e9}/note.txt", 5, 1]]));

    let note = path("\u{e9}t\u{e9}/note.txt");
    for (field, files, why) in [
        ("#one", &[&note, &scan][..], "takes one file (no `multiple`), got 2"),
        ("#one", &[&folder], "takes files, and \u{e9}t\u{e9} is a folder"),
        ("#folder", &[&note], "takes one folder"),
        ("p", &[&note], "not an <input type=file> (it is <p>)"),
    ] {
        let args: Vec<&str> =
            ["upload", "--selector", field].into_iter().chain(files.iter().map(|f| f.as_str())).collect();
        let (r, _) = s.run(&args);
        assert!(r["ok"] == false && r["error"].as_str().is_some_and(|e| e.contains(why)), "{field}: {r}");
    }
    assert_eq!(held("one"), serde_json::json!([["r\u{e9}sum\u{e9}.bin", 60_000_000, 1]]));
}

/// A link to a file is uploaded under its own name.
#[cfg(unix)]
#[test]
fn an_uploaded_link_keeps_its_name() {
    if !chrome_available() {
        return;
    }
    let site = start_site();
    let s = Session::start("link");
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("2026-12-24.csv"), "a,b").unwrap();
    std::os::unix::fs::symlink("2026-12-24.csv", dir.path().join("latest.csv")).unwrap();
    s.ok(&["goto", &format!("{}/upload", site.base)]);
    s.ok(&["upload", "--selector", "#f", dir.path().join("latest.csv").to_str().unwrap()]);
    assert_eq!(s.text("document.getElementById('o').textContent"), "latest.csv:3");
}

/// `wait --selector` / `--gone` look at every match, not just the first.
#[test]
fn wait_considers_every_match() {
    if !chrome_available() {
        return;
    }
    let site = start_site();
    let s = Session::start("twice");
    s.ok(&["goto", &format!("{}/twice", site.base)]);
    let (r, _) = s.run(&["wait", "--selector", ".t", "--timeout-ms", "1000"]);
    assert_eq!(r["ok"], true, "a visible .t exists: {r}");
    let (r, _) = s.run(&["wait", "--gone", ".t", "--timeout-ms", "500"]);
    assert_eq!(r["ok"], false, "a visible .t is still there: {r}");
    assert_eq!(r["error"], r#"wait: selector ".t" still there after 500 ms (wait longer with --timeout-ms)"#);
    // A global --timeout-ms on a client call applies to that op.
    let (r, took) = s.run(&["--timeout-ms", "500", "wait", "--text", "never there"]);
    assert_eq!(r["ok"], false, "{r}");
    assert!(took < Duration::from_secs(3), "global --timeout-ms ignored: {took:?}");
}

/// Where the page breaks a line, or keeps two words together, is no matter to
/// `wait --text`, as it is none to `click --text`. Words that touch are not
/// parted.
#[test]
fn wait_text_reads_over_line_breaks() {
    if !chrome_available() {
        return;
    }
    let s = Session::start("breaks");
    let wait = |text: &str| s.run(&["wait", "--text", text, "--timeout-ms", "400"]).0["ok"].clone();
    for (body, text, there) in [
        ("<p>Memory<br>416&nbsp;GiB</p>", "Memory 416 GiB", true),
        ("<p>Memory<br>416&nbsp;GiB</p>", "Memory\n416 GiB", true),
        ("<div>Memory</div><div>416 GiB</div>", "Memory 416 GiB", true),
        ("<p>Memory<br>416&nbsp;GiB</p>", "Memory416", false),
        ("<p>Memory416 GiB</p>", "Memory 416", false),
    ] {
        s.ok(&["goto", &format!("data:text/html,{body}")]);
        assert_eq!(wait(text), there, "{body} {text:?}");
    }
}

/// `wait --text` takes the name `ax` prints for a control, as `click --text`
/// does: a visible element's label, not a hidden one's, and any characters.
#[test]
fn wait_text_takes_a_control_by_its_name() {
    if !chrome_available() {
        return;
    }
    let s = Session::start("named");
    s.ok(&["goto", "data:text/html,<body><button id=b>Add to cart</button>"]);
    let name = r#"Add "Gear" \ 5' to cart"#;
    let set = |at: &str, style: &str| {
        let js = format!(
            "(b => {{ b.style.cssText = {style:?}; for (const a of ['aria-label', 'title']) b.removeAttribute(a); \
             b.setAttribute({at:?}, {name:?}); return 1; }})(document.getElementById('b'))"
        );
        s.ok(&["eval", &js]);
    };
    let wait = |ms: &str| s.run(&["wait", "--text", name, "--timeout-ms", ms]).0["ok"].clone();
    assert_eq!(wait("300"), false, "nothing is named so yet");
    for at in ["aria-label", "title"] {
        set(at, "");
        assert_eq!(wait("3000"), true, "{at}");
        set(at, "display:none");
        assert_eq!(wait("300"), false, "hidden, {at}");
    }
    // One that arrives while the wait is on, in an open shadow root.
    s.ok(&[
        "eval",
        "setTimeout(() => { const h = document.body.appendChild(document.createElement('div')); \
         h.attachShadow({mode: 'open'}).innerHTML = '<input placeholder=\"Gift code\">'; }, 300), 1",
    ]);
    s.ok(&["wait", "--text", "Gift code", "--timeout-ms", "5000"]);
}

/// Shift chords type the shifted character; Enter outside a form doesn't
/// pay the navigation grace.
#[test]
fn keys_shift_and_enter_outside_forms() {
    if !chrome_available() {
        return;
    }
    let site = start_site();
    let s = Session::start("keys");
    s.ok(&["goto", &format!("{}/keys", site.base)]);
    s.ok(&["press", "Shift+a", "--selector", "#i"]);
    s.ok(&["press", "Shift+1", "--selector", "#i"]);
    assert_eq!(s.text("document.getElementById('i').value"), "A!");
    s.ok(&["eval", "document.activeElement.blur()"]);
    // The fastest of three: waiting out the 150 ms grace would make every
    // try slower than that, while a loaded runner only adds noise.
    let fastest = (0..3)
        .map(|_| {
            let (r, _) = s.run(&["press", "Enter"]);
            assert_eq!(r["ok"], true, "{r}");
            r["elapsed_ms"].as_f64().unwrap_or(f64::MAX)
        })
        .fold(f64::MAX, f64::min);
    assert!(fastest < 140.0, "Enter on <body> waited for a navigation: {fastest} ms at best");
}

/// An accepted prompt() without --prompt-text answers with the page's
/// default value, like pressing OK.
#[test]
fn prompt_is_accepted_with_its_default() {
    if !chrome_available() {
        return;
    }
    let site = start_site();
    let s = Session::start("prompt");
    s.ok(&["goto", &format!("{}/prompt", site.base)]);
    let (r, _) = s.run(&["click", "--text", "ask"]);
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(r["dialogs"][0]["type"], "prompt", "{r}");
    assert_eq!(s.text("document.getElementById('o').textContent"), "got:Ada");
}

/// `ax --format json` keeps the flat list; scoping it is refused clearly.
#[test]
fn ax_json_format_contract() {
    if !chrome_available() {
        return;
    }
    let site = start_site();
    let s = Session::start("axjson");
    s.ok(&["goto", &format!("{}/title", site.base)]);
    let list = s.ok(&["ax", "--format", "json", "--limit", "1"]);
    assert_eq!(list.as_array().map(Vec::len), Some(1), "{list}");
    let (r, _) = s.run(&["ax", "--format", "json", "--selector", "nav"]);
    assert_eq!(r["ok"], false, "{r}");
}

/// With the pipe transport (default), Chrome reads EOF on its command pipe
/// and exits when navigera dies, so a killed session server leaks no
/// browser. (Over a WebSocket port the browser would keep running.)
#[cfg(target_os = "linux")]
#[test]
fn killed_session_server_takes_its_browser_down() {
    if !chrome_available() {
        return;
    }
    // The browser of its own this checks is a child of the session server.
    let s = Session::start_with("orphan", &["--own-browser"]);
    s.ok(&["goto", "about:blank"]);
    let server = session_server_pid(&s.name).expect("session server pid");
    let browser = children_of(server)
        .into_iter()
        .find(|pid| comm(*pid).is_some_and(|c| c.contains("chrom") || c.contains("headless")))
        .expect("the session's browser process");
    // Chromium rewrites its command line into one space-joined string.
    let cmdline = String::from_utf8_lossy(&std::fs::read(format!("/proc/{browser}/cmdline")).unwrap_or_default())
        .replace('\0', " ");
    let profile = cmdline
        .split(" --")
        .find_map(|a| a.strip_prefix("user-data-dir="))
        .map(|p| std::path::PathBuf::from(p.trim()))
        .expect("--user-data-dir on the browser's command line");
    assert!(profile.exists(), "{}", profile.display());
    let _ = Command::new("kill").args(["-9", &server.to_string()]).status();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let state = std::fs::read_to_string(format!("/proc/{browser}/stat")).unwrap_or_default();
        let gone = state.is_empty() || state.rsplit_once(") ").is_some_and(|(_, r)| r.starts_with('Z'));
        if gone {
            let _ = std::fs::remove_file(&s.name);
            break;
        }
        if Instant::now() >= deadline {
            let _ = Command::new("kill").args(["-9", &browser.to_string()]).status();
            panic!("browser {browser} outlived its killed session server by 5 s");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    // The killed server never deleted its profile (it may sit in RAM, in
    // /dev/shm). Its browser shuts down on its own; once every process of
    // the browser's group (it leads one) is gone, the next launch sweeps
    // the profile (a test running in parallel may launch first and sweep
    // it already).
    let owner = std::fs::read_to_string(profile.join(".navigera-owner")).unwrap_or_default();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !group_members(browser).is_empty() {
        assert!(Instant::now() < deadline, "browser group {browser} still has {:?}", group_members(browser));
        std::thread::sleep(Duration::from_millis(50));
    }
    let out = Command::new(tool_exe())
        .args(["eval", "--expression", "() => 1"])
        .env("NAVIGERA_VERBOSE", "1")
        .stdin(Stdio::null())
        .output()
        .expect("one-shot eval");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));
    let left: Vec<String> = std::fs::read_dir(&profile)
        .map(|d| d.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default();
    assert!(
        !profile.exists(),
        "the orphaned profile is swept: {} (owner record {owner:?}, server {server}: {:?}, left: {left:?}, one-shot stderr: {})",
        profile.display(),
        std::fs::read_to_string(format!("/proc/{server}/stat")).ok(),
        String::from_utf8_lossy(&out.stderr).lines().filter(|l| l.contains("[profile]")).collect::<Vec<_>>().join(" | "),
    );
}

/// Live (non-zombie) processes in process group `pgid`.
#[cfg(target_os = "linux")]
fn group_members(pgid: u32) -> Vec<u32> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else { continue };
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
        let Some((_, rest)) = stat.rsplit_once(") ") else { continue };
        let fields: Vec<&str> = rest.split_whitespace().collect();
        if fields.len() > 2 && !fields[0].starts_with('Z') && fields[2] == pgid.to_string() {
            out.push(pid);
        }
    }
    out
}

/// Windows has no pipe transport here: Chrome runs in a kill-on-close job
/// owned by the session server, so killing the server (`taskkill /F`)
/// still takes its browser down.
#[cfg(windows)]
#[test]
fn killed_session_server_takes_its_browser_down() {
    if !chrome_available() {
        return;
    }
    let s = Session {
        name: std::env::temp_dir().join(format!("nv-edge-orphan-{}.sock", std::process::id())).display().to_string(),
    };
    // The browser of its own this checks is a child of the session server.
    let started = s.ok(&["start", "--idle-timeout-s", "120", "--own-browser"]);
    let server = started["pid"].as_u64().expect("start reports the server pid");
    s.ok(&["goto", "about:blank"]);
    let query = format!(
        "(Get-CimInstance Win32_Process -Filter 'ParentProcessId={server}' | \
         Where-Object {{ $_.Name -like '*chrome*' -or $_.Name -like '*msedge*' }}).ProcessId"
    );
    let out = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &query])
        .output()
        .expect("powershell");
    let browser: u32 = String::from_utf8_lossy(&out.stdout)
        .lines()
        .find_map(|l| l.trim().parse().ok())
        .unwrap_or_else(|| panic!("no browser child of {server}: {}", String::from_utf8_lossy(&out.stdout)));
    let alive = |pid: u32| {
        let out = Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"])
            .output()
            .expect("tasklist");
        String::from_utf8_lossy(&out.stdout).contains(&format!("\"{pid}\""))
    };
    assert!(alive(browser), "browser {browser} should be running");
    let _ = Command::new("taskkill").args(["/F", "/PID", &server.to_string()]).status();
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if !alive(browser) {
            let _ = std::fs::remove_file(&s.name);
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = Command::new("taskkill").args(["/F", "/T", "/PID", &browser.to_string()]).status();
    panic!("browser {browser} outlived its killed session server by 5 s");
}

/// `ax` right after `goto` shows what a single-page app fetched, not its
/// "Loading…" placeholder: snapshots wait (bounded) for in-flight fetch/XHR
/// data, which saves agents a turn per page.
#[test]
fn ax_waits_for_fetched_content() {
    if !chrome_available() {
        return;
    }
    let site = start_site();
    let s = Session::start("spa");
    s.ok(&["goto", &format!("{}/spa", site.base)]);
    let (r, took) = s.run(&["ax"]);
    let tree = r["result"].as_str().unwrap_or_default().to_string();
    assert!(tree.contains("Loaded 3 items"), "ax read the placeholder after {took:?}: {tree}");
    assert!(took < Duration::from_secs(4), "bounded wait: {took:?}");
    // A quiet page is read at once (the 500 ms quiet window is not waited
    // out again). Timed on the server: the client's own spawn and connect
    // vary too much between runners to say anything about the wait.
    let (r, _) = s.run(&["ax"]);
    let elapsed_ms = r["elapsed_ms"].as_f64().expect("elapsed_ms in the response");
    assert!(elapsed_ms < 400.0, "no wait on a quiet page: {elapsed_ms} ms");
}

/// A tab brought back to the front takes clicks at once. CI caught the
/// Acme scenario's `screenshot`, `tab-new`, `tab-select 0`, `tab-close 1`,
/// `click`: the page logged visibilitychange but no pointer event at all.
#[test]
fn click_right_after_switching_tabs_lands() {
    if !chrome_available() {
        return;
    }
    let site = start_site();
    let s = Session::start("tabs");
    let shot = std::env::temp_dir().join(format!("nv-tabs-{}.png", std::process::id()));
    let shot = shot.to_str().unwrap();
    let rounds = 15;
    for i in 0..rounds {
        s.ok(&["goto", &format!("{}/counter", site.base)]);
        s.ok(&["screenshot", shot]);
        s.ok(&["tab-new", &format!("{}/landed", site.base)]);
        s.ok(&["tab-select", "0"]);
        s.ok(&["tab-close", "1"]);
        s.ok(&["click", "--text", "Next page"]);
        assert_eq!(
            s.text("document.getElementById('n').textContent"),
            "1",
            "round {i}: the click never reached the page"
        );
    }
    let _ = std::fs::remove_file(shot);
}

/// A document that is not the page asked for says so in the answer that
/// first shows it: the server's error status, or the bot challenge it is
/// (by Cloudflare's own script, or by the challenge headers alone), with
/// what to do. Once per document: a read of the same page again says
/// nothing more, a click that lands on one says it, and a page that is
/// fine never adds anything.
#[test]
fn an_error_page_or_a_bot_challenge_is_said_once_per_document() {
    if !chrome_available() {
        return;
    }
    let site = start_site();
    let s = Session::start("docstatus");
    let goto = |path: &str| {
        let (r, _) = s.run(&["goto", &format!("{}{path}", site.base)]);
        assert_eq!(r["ok"], true, "{path}: {r}");
        r
    };
    let fine = goto("/keys");
    assert!(fine["result"].get("status").is_none() && fine.get("notes").is_none(), "{fine}");
    for (path, status, challenge, says) in [
        ("/status?code=404", 404, None, "the server answered 404 Not Found; "),
        ("/status?code=500", 500, None, "the server answered 500 Internal Server Error; "),
        ("/status?code=403", 403, None, "the server answered 403 Forbidden; "),
        ("/status?challenge=cloudflare&marker=1", 403, Some("cloudflare"), "a bot challenge (Cloudflare)"),
        ("/status?challenge=cloudflare", 403, Some("cloudflare"), "a bot challenge (Cloudflare)"),
        ("/status?challenge=vercel", 429, Some("vercel"), "a bot challenge (Vercel)"),
        ("/status?challenge=aws", 202, Some("aws-waf"), "a bot challenge (AWS WAF)"),
    ] {
        let r = goto(path);
        assert_eq!(r["result"]["status"], status, "{path}: {r}");
        assert_eq!(r["result"].get("challenge").and_then(Value::as_str), challenge, "{path}: {r}");
        assert!(r["notes"].to_string().contains(says), "{path}: {r}");
    }
    let (r, _) = s.run(&["url"]);
    assert!(r["result"].get("challenge").is_none() && r.get("notes").is_none(), "said once: {r}");
    goto("/to-missing");
    let (r, _) = s.run(&["click", "--text", "gone"]);
    assert_eq!(r["result"]["status"], 404, "{r}");
    // A new document of the same URL is said again.
    let (r, _) = s.run(&["reload"]);
    assert_eq!(r["result"]["status"], 404, "{r}");
    assert!(goto("/keys").get("notes").is_none());
}
