//! The inspection and emulation commands end to end, on Chrome and on
//! Lightpanda: console/errors/network, cookies, storage, pdf, set, route,
//! init-script, locators, get/is, dblclick, check/uncheck, keys.
//!
//! Each scenario runs on every engine it finds (`$CHROME_BIN` or a system
//! Chrome; `$LIGHTPANDA_BIN` or `lightpanda` on PATH);
//! `NAVIGERA_REQUIRE_BROWSER=1` / `NAVIGERA_REQUIRE_LIGHTPANDA=1` turn a
//! missing one into a failure.

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

use serde_json::{json, Value};

fn tool_exe() -> String {
    env!("CARGO_BIN_EXE_navigera").to_string()
}

fn python() -> &'static str {
    if cfg!(windows) {
        "python"
    } else {
        "python3"
    }
}

/// (engine, browser binary) pairs to run on.
fn engines() -> Vec<(&'static str, Option<PathBuf>)> {
    let mut out = Vec::new();
    let chrome = navigera::browser::resolve_executable_for(None, true).is_some();
    assert!(chrome || std::env::var_os("NAVIGERA_REQUIRE_BROWSER").is_none(), "no Chrome found");
    if chrome {
        out.push(("chrome", None));
    }
    let lightpanda = std::env::var_os("LIGHTPANDA_BIN").map(PathBuf::from).filter(|p| p.is_file()).or_else(|| {
        std::env::split_paths(&std::env::var_os("PATH")?)
            .map(|d| d.join(if cfg!(windows) { "lightpanda.exe" } else { "lightpanda" }))
            .find(|p| p.is_file())
    });
    assert!(lightpanda.is_some() || std::env::var_os("NAVIGERA_REQUIRE_LIGHTPANDA").is_none(), "no lightpanda found");
    if let Some(bin) = lightpanda {
        out.push(("lightpanda", Some(bin)));
    }
    out
}

/// `lightpanda version` of the binary a Lightpanda agent runs (`1.0.5`).
fn lightpanda_release(bin: &Option<PathBuf>) -> Option<String> {
    let out = Command::new(bin.as_ref()?).arg("version").stdin(Stdio::null()).output().ok()?;
    Some(String::from_utf8_lossy(&out.stdout).trim().trim_start_matches('v').to_string())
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

fn edge_site() -> Option<Site> {
    site(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/edge_site.py"))
}

fn again_site() -> Option<Site> {
    site(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/again_site.py"))
}

fn site(script: &str) -> Option<Site> {
    let mut child =
        Command::new(python()).args([script, "0"]).stdout(Stdio::piped()).stderr(Stdio::inherit()).spawn().ok()?;
    let mut line = String::new();
    BufReader::new(child.stdout.take()?).read_line(&mut line).ok()?;
    let base = line.split_whitespace().nth(1)?.to_string();
    Some(Site { child, base })
}

struct Agent {
    session: String,
    engine: &'static str,
    bin: Option<PathBuf>,
}

impl Agent {
    fn new(name: &str, engine: &'static str, bin: Option<PathBuf>) -> Self {
        let session = std::env::temp_dir()
            .join(format!("nv-cmd-{name}-{engine}-{}.sock", std::process::id()))
            .display()
            .to_string();
        let agent = Agent { session, engine, bin };
        agent.ok(&["start", "--idle-timeout-s", "300"]);
        agent
    }

    /// [`Agent::new`] with environment variables for its session server.
    fn with_env(name: &str, engine: &'static str, bin: Option<PathBuf>, env: &[(&str, &str)]) -> Self {
        let session = std::env::temp_dir()
            .join(format!("nv-cmd-{name}-{engine}-{}.sock", std::process::id()))
            .display()
            .to_string();
        let agent = Agent { session, engine, bin };
        let out =
            agent.command().envs(env.iter().copied()).args(["start", "--idle-timeout-s", "300"]).output().unwrap();
        assert!(out.status.success(), "[{engine}] start: {}", String::from_utf8_lossy(&out.stderr));
        agent
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new(tool_exe());
        cmd.args(["--session", &self.session, "--engine", self.engine]);
        if let Some(bin) = &self.bin {
            cmd.arg("--chromium").arg(bin);
        }
        cmd
    }

    fn run(&self, args: &[&str]) -> Value {
        let out = self.command().args(args).stdin(Stdio::null()).output().expect("run navigera");
        let text = String::from_utf8_lossy(&out.stdout);
        serde_json::from_str(text.trim())
            .unwrap_or_else(|_| panic!("[{}] stdout must be one JSON object for {args:?}: {text}", self.engine))
    }

    fn response(&self, args: &[&str]) -> Value {
        let r = self.run(args);
        assert_eq!(r["ok"], true, "[{}] {args:?} failed: {r}\n{}", self.engine, self.log_tail());
        r
    }

    /// The last lines of the session's own log (beside its socket), where
    /// navigera says what it saw on a failure CI cannot reproduce.
    fn log_tail(&self) -> String {
        let log = std::path::Path::new(&self.session).with_extension("log");
        let text = std::fs::read_to_string(&log).unwrap_or_default();
        let lines: Vec<&str> = text.lines().collect();
        format!("session log, last lines:\n{}", lines[lines.len().saturating_sub(15)..].join("\n"))
    }

    fn ok(&self, args: &[&str]) -> Value {
        self.response(args)["result"].clone()
    }

    fn text(&self, args: &[&str]) -> String {
        match self.ok(args) {
            Value::String(s) => s,
            other => other.to_string(),
        }
    }

    fn err(&self, args: &[&str]) -> String {
        let r = self.run(args);
        assert_eq!(r["ok"], false, "[{}] {args:?} should fail: {r}", self.engine);
        r["error"].as_str().unwrap_or_default().to_string()
    }

    /// What an agent reads: the default output, and the notes beside it.
    fn compact(&self, args: &[&str]) -> (String, Vec<String>) {
        let out = self.command().env_remove("NAVIGERA_OUTPUT").args(args).stdin(Stdio::null()).output().unwrap();
        let read = |bytes: &[u8]| String::from_utf8_lossy(bytes).trim().to_string();
        (read(&out.stdout), read(&out.stderr).lines().map(str::to_string).collect())
    }

    /// The same of `batch`: all it prints, and all it prints beside it.
    fn batch(&self, steps: &[&str]) -> (String, String) {
        let mut cmd = self.command();
        cmd.env_remove("NAVIGERA_OUTPUT").args(["batch", "-"]).stdin(Stdio::piped()).stdout(Stdio::piped());
        let mut child = cmd.stderr(Stdio::piped()).spawn().unwrap();
        child.stdin.take().unwrap().write_all((steps.join("\n") + "\n").as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        (String::from_utf8_lossy(&out.stdout).into(), String::from_utf8_lossy(&out.stderr).into())
    }
}

/// The refs on the tree's lines with `what`, from the top.
fn refs_of(tree: &str, what: &str) -> Vec<String> {
    let number = |line: &str| line.split("ref=").nth(1)?.split(']').next().map(str::to_string);
    tree.lines().filter(|line| line.contains(what)).filter_map(number).collect()
}

impl Drop for Agent {
    fn drop(&mut self) {
        let _ = Command::new(tool_exe()).args(["--session", &self.session, "quit"]).stdin(Stdio::null()).output();
    }
}

#[test]
fn console_errors_and_network() {
    let Some(site) = edge_site() else { return };
    for (engine, bin) in engines() {
        let a = Agent::new("log", engine, bin);
        let state = a.ok(&["goto", &format!("{}/console", site.base)]);
        a.ok(&["wait", "--js", "document.title.startsWith('echo')"]);
        assert_eq!(state["url"].as_str().map(|u| u.ends_with("/console")), Some(true));
        let console = a.text(&["console"]);
        assert!(console.contains("[log] hello"), "[{engine}] {console}");
        assert!(console.contains("[warn] careful"), "[{engine}] {console}");
        assert!(a.text(&["errors"]).contains("[error] bad thing"), "[{engine}]");
        assert!(!a.text(&["errors"]).contains("careful"), "[{engine}] errors are errors only");
        // A handler that throws: the click says so.
        let r = a.response(&["click", "--selector", "#boom"]);
        let note = r["notes"][0].as_str().unwrap_or_default();
        assert!(note.contains("cartTotal is not defined"), "[{engine}] {r}");
        assert!(a.text(&["errors"]).contains("[exception] ReferenceError"), "[{engine}]");
        a.ok(&["console", "--clear"]);
        assert_eq!(a.text(&["console"]), "(no console messages)");

        let list = a.text(&["network"]);
        assert!(list.contains("GET 200 Document /console"), "[{engine}] {list}");
        let line = list
            .lines()
            .find(|l| l.contains("POST 200 Fetch /api/echo"))
            .unwrap_or_else(|| panic!("[{engine}] {list}"));
        let n = line.split_whitespace().next().unwrap().trim_start_matches('#');
        let req = a.ok(&["network", n]);
        assert_eq!(req["post_data"], r#"{"q":"widget"}"#, "[{engine}] {req}");
        assert!(req["body"].as_str().unwrap().contains("widget"), "[{engine}] {req}");
        let har = std::env::temp_dir().join(format!("nv-{engine}-{}.har", std::process::id()));
        a.ok(&["network", "--har", har.to_str().unwrap()]);
        let har: Value = serde_json::from_slice(&std::fs::read(&har).unwrap()).unwrap();
        assert!(har["log"]["entries"].as_array().unwrap().len() >= 2, "[{engine}]");
    }
}

#[test]
fn cookies_storage_pdf_init_scripts_and_routes() {
    let Some(site) = edge_site() else { return };
    let base = &site.base;
    for (engine, bin) in engines() {
        let a = Agent::new("state", engine, bin);
        a.ok(&["goto", &format!("{base}/form")]);
        a.ok(&["cookies", "set", "theme", "dark", "--same-site", "Lax"]);
        a.ok(&["cookies", "set", "token", "t1", "--http-only"]);
        let cookies = a.text(&["cookies"]);
        assert!(
            cookies.contains("theme=dark")
                && cookies.contains("token=(HttpOnly, hidden: the browser sends it")
                && !cookies.contains("t1"),
            "[{engine}] an HttpOnly value stays out of the list: {cookies}"
        );
        let cookies = a.text(&["cookies", "--values"]);
        assert!(cookies.contains("token=t1; ") && cookies.contains("HttpOnly"), "[{engine}] {cookies}");
        assert_eq!(a.ok(&["eval", "document.cookie"]), "theme=dark", "[{engine}] HttpOnly stays out of JS");
        a.ok(&["cookies", "delete", "theme"]);
        assert!(!a.text(&["cookies"]).contains("theme"), "[{engine}]");
        a.ok(&["cookies", "clear"]);
        assert_eq!(a.text(&["cookies"]), "(no cookies)");

        a.ok(&["storage", "set", "k", "v"]);
        assert_eq!(a.ok(&["storage", "get", "k"]), "v");
        a.ok(&["storage", "session", "set", "s", "1"]);
        assert_eq!(a.ok(&["storage", "session"]), serde_json::json!({"s": "1"}));
        a.ok(&["storage", "clear"]);
        assert_eq!(a.ok(&["storage"]), serde_json::json!({}));

        let pdf = std::env::temp_dir().join(format!("nv-{engine}-{}.pdf", std::process::id()));
        let r = a.ok(&["pdf", "--path", pdf.to_str().unwrap()]);
        assert!(r["bytes"].as_u64().unwrap() > 1000, "[{engine}] {r}");
        assert!(std::fs::read(&pdf).unwrap().starts_with(b"%PDF"), "[{engine}]");

        a.ok(&["init-script", "window.__seen = (window.__seen || 0) + 1"]);
        a.ok(&["goto", &format!("{base}/form")]);
        assert_eq!(a.ok(&["eval", "window.__seen"]), 1, "[{engine}] runs once per document");
        a.ok(&["init-script", "--clear"]);
        a.ok(&["goto", &format!("{base}/form")]);
        assert_eq!(a.ok(&["eval", "String(window.__seen)"]), "undefined", "[{engine}]");

        // A mocked API and a blocked image.
        a.ok(&["route", "*/api/echo*", "--status", "200", "--body", r#"{"got":"mocked"}"#]);
        a.ok(&["route", "*.png"]);
        a.ok(&["goto", &format!("{base}/console")]);
        a.ok(&["wait", "--js", "document.title === 'echo mocked'"]);
        assert!(a.text(&["route"]).contains("*/api/echo* -> fulfill 200 (1 hits)"), "[{engine}]");
        assert_eq!(a.ok(&["unroute"])["removed"], 2);

        // HTTP basic auth.
        a.ok(&["set", "credentials", "ada", "lovelace"]);
        a.ok(&["goto", &format!("{base}/auth")]);
        assert_eq!(a.ok(&["text", "--selector", "h1"]), "welcome ada", "[{engine}]");
        a.ok(&["set", "credentials", "off"]);
    }
}

/// `state save` in one session and `state load` in a fresh one: the cookies
/// (HttpOnly included) and the page's localStorage come back, in the
/// `{cookies, origins}` storage-state format. They come back once: what the
/// page removes afterwards, as a sign-out does, stays removed.
#[test]
fn state_saved_in_one_session_loads_in_another() {
    let Some(site) = edge_site() else { return };
    let base = &site.base;
    for (engine, bin) in engines() {
        let file = std::env::temp_dir().join(format!("nv-state-{engine}-{}.json", std::process::id()));
        let file = file.to_str().unwrap();
        {
            let a = Agent::new("save", engine, bin.clone());
            a.ok(&["goto", &format!("{base}/form")]);
            a.ok(&["cookies", "set", "sid", "s3cret", "--http-only"]);
            a.ok(&["storage", "set", "cart", "[1,2]"]);
            let r = a.ok(&["state", "save", file]);
            assert_eq!(r["origins"], 1, "[{engine}] {r}");
            let saved: Value = serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
            let sid = saved["cookies"].as_array().unwrap().iter().find(|c| c["name"] == "sid").cloned();
            let sid = sid.unwrap_or_else(|| panic!("[{engine}] {saved}"));
            assert_eq!(sid["httpOnly"], true, "[{engine}] {saved}");
            assert_eq!(saved["origins"][0]["origin"], base.as_str(), "[{engine}] {saved}");
            assert_eq!(saved["origins"][0]["localStorage"][0]["name"], "cart", "[{engine}] {saved}");
        }
        let b = Agent::new("load", engine, bin);
        let r = b.ok(&["state", "load", file]);
        assert_eq!((r["cookies"].as_u64(), r["origins"].as_u64()), (Some(1), Some(1)), "[{engine}] {r}");
        b.ok(&["goto", &format!("{base}/form")]);
        assert!(b.text(&["cookies", "--values"]).contains("sid=s3cret"), "[{engine}]");
        assert_eq!(b.ok(&["storage", "get", "cart"]), "[1,2]", "[{engine}]");
        for again in [false, true] {
            if again {
                // Into the tab that is on the site: the file's items win.
                b.ok(&["storage", "set", "cart", "[3]"]);
                b.ok(&["storage", "set", "theme", "dark"]);
                b.ok(&["state", "load", file]);
                assert_eq!(b.ok(&["storage", "get", "cart"]), "[1,2]", "[{engine}]");
                assert_eq!(b.ok(&["storage", "get", "theme"]), "dark", "[{engine}]");
            }
            b.ok(&["eval", "localStorage.clear(); 1"]);
            b.ok(&["goto", &format!("{base}/form?signed-out")]);
            assert_eq!(b.ok(&["eval", "localStorage.length"]), 0, "[{engine}] it came back (loaded again: {again})");
        }
        if engine == "chrome" {
            b.ok(&["tab-new", &format!("{base}/form")]);
            assert_eq!(b.ok(&["eval", "localStorage.length"]), 0, "it came back in a new tab");
        }
        assert!(b.err(&["state", "load", "/nonexistent/state.json"]).contains("state load"), "[{engine}]");
        let _ = std::fs::remove_file(file);
    }
}

/// A state file has the localStorage of every site the session has been on
/// or was given, not only of the one a tab is on, and no site is asked for
/// anything. Lightpanda has one tab: it names the sites it left out.
#[test]
fn a_state_file_has_the_sites_no_tab_is_on() {
    use std::io::{BufRead, BufReader, Write};
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = server.local_addr().unwrap().port();
    let pages = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = pages.clone();
    std::thread::spawn(move || {
        for mut asks in server.incoming().flatten() {
            let count = count.clone();
            // Each in its own thread: Chrome opens a connection ahead of
            // time and may send nothing on it for long.
            std::thread::spawn(move || {
                let head: Vec<String> =
                    BufReader::new(&asks).lines().map_while(Result::ok).take_while(|l| !l.is_empty()).collect();
                if head.first().is_some_and(|line| line.starts_with("GET / ")) {
                    count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
                let page = "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 19\r\nConnection: close\r\n\r\n<title>site</title>";
                let _ = asks.write_all(page.as_bytes());
            });
        }
    });
    let (one, two) = (format!("http://127.0.0.1:{port}"), format!("http://localhost:{port}"));
    for (engine, bin) in engines() {
        let file = std::env::temp_dir().join(format!("nv-sites-{engine}-{}.json", std::process::id()));
        let file = file.to_str().unwrap();
        // What the file says each site holds.
        let saved = || -> std::collections::BTreeMap<String, Value> {
            let state: Value = serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
            let sites = state["origins"].as_array().unwrap().iter();
            sites.map(|o| (o["origin"].as_str().unwrap().to_string(), o["localStorage"].clone())).collect()
        };
        let token = |value: &str| json!([{ "name": "token", "value": value }]);
        let a = Agent::new("sites", engine, bin.clone());
        for (site, value) in [(&one, "1"), (&two, "2")] {
            a.ok(&["goto", site]);
            a.ok(&["storage", "set", "token", value]);
        }
        let before = pages.load(std::sync::atomic::Ordering::SeqCst);
        let r = a.ok(&["state", "save", file]);
        if engine == "lightpanda" {
            assert_eq!((&r["left_out"], r["origins"].as_u64()), (&json!([one]), Some(1)), "{r}");
            assert!(r["note"].as_str().unwrap().contains("localStorage"), "{r}");
            let _ = std::fs::remove_file(file);
            continue;
        }
        let both = std::collections::BTreeMap::from([(one.clone(), token("1")), (two.clone(), token("2"))]);
        assert_eq!(saved(), both, "[{engine}] {r}");
        assert_eq!(pages.load(std::sync::atomic::Ordering::SeqCst), before, "[{engine}] a site was asked for a page");
        assert_eq!(a.ok(&["tab-list"])["tabs"].as_array().unwrap().len(), 1, "[{engine}]");
        // Loaded, and saved again from one of the two.
        let b = Agent::new("sites-again", engine, bin);
        b.ok(&["state", "load", file]);
        b.ok(&["goto", &one]);
        b.ok(&["state", "save", file]);
        assert_eq!(saved(), both, "[{engine}] loaded and saved again");
        // A sign-out counts when the tab has left the site, too.
        b.ok(&["storage", "clear"]);
        b.ok(&["goto", "about:blank"]);
        b.ok(&["state", "save", file]);
        assert_eq!(saved(), std::collections::BTreeMap::from([(two.clone(), token("2"))]), "[{engine}] signed out");
        let _ = std::fs::remove_file(file);
    }
}

/// Loaded localStorage waits for the site's first page: one that failed to
/// open (the server is not up yet) is not it, and one opened with a
/// password in its address is. A frame that comes before it gets the items
/// too, and keeps what it changed since.
#[test]
fn loaded_storage_waits_for_the_first_page_of_its_site() {
    for (engine, bin) in engines() {
        // A port nothing listens on yet.
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let home = format!("http://127.0.0.1:{port}");
        let file = std::env::temp_dir().join(format!("nv-first-{engine}-{}.json", std::process::id()));
        let file = file.to_str().unwrap();
        let state =
            json!({ "origins": [{ "origin": home, "localStorage": [{ "name": "token", "value": "loaded" }] }] });
        std::fs::write(file, state.to_string()).unwrap();
        let a = Agent::new("first", engine, bin);
        a.ok(&["state", "load", file]);
        a.err(&["goto", &home]);

        let page = "<!doctype html><title>shop</title><script>\
             if (location.pathname === '/around') {\
               onmessage = e => { window.token = e.data; };\
               document.write(`<iframe src=\"http://127.0.0.1:${location.port}/frame\"></iframe>`);\
             } else if (location.pathname === '/frame') {\
               parent.postMessage(localStorage.token, '*');\
               localStorage.token = 'newer';\
             }</script>";
        let listener = std::net::TcpListener::bind(("127.0.0.1", port)).unwrap();
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                std::thread::spawn(move || {
                    let mut line = String::new();
                    let mut request = BufReader::new(stream.try_clone().unwrap());
                    while request.read_line(&mut line).is_ok_and(|n| n > 2) {
                        line.clear();
                    }
                    let head = "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close";
                    let _ = write!(stream, "{head}\r\nContent-Length: {}\r\n\r\n{page}", page.len());
                });
            }
        });
        // Lightpanda has one storage for a site, in a frame or not.
        if engine == "chrome" {
            for expected in ["loaded", "newer"] {
                a.ok(&["goto", &format!("http://localhost:{port}/around?{expected}")]);
                a.ok(&["wait", "--js", "window.token"]);
                assert_eq!(a.ok(&["eval", "window.token"]), expected);
            }
        }
        a.ok(&["goto", &home.replace("//", "//ada:pw@")]);
        assert_eq!(a.ok(&["storage", "get", "token"]), "loaded", "[{engine}]");
        a.ok(&["eval", "localStorage.clear(); 1"]);
        a.ok(&["goto", &format!("{home}/signed-out")]);
        assert_eq!(a.ok(&["eval", "localStorage.length"]), 0, "[{engine}] it came back");
        let _ = std::fs::remove_file(file);
    }
}

/// What `keydown` holds goes with what the mouse does and with other keys,
/// until `keyup`, as on a real keyboard; `type` writes what it is given.
#[test]
fn a_held_key_goes_with_the_mouse_and_other_keys() {
    // (Away from the corner: the headless shell has the mouse there from the
    // start, and hovers what is under it before any key is down.)
    let page = "data:text/html,<body style='margin:40px'><button id=b>b</button><input id=i><div id=src draggable=true>src</div><div id=dst>dst</div><script>const log=[],m=e=>(e.altKey?'a':'')+(e.ctrlKey?'c':'')+(e.metaKey?'m':'')+(e.shiftKey?'s':'');const on=(el,...ts)=>ts.forEach(t=>el.addEventListener(t,e=>{if(t=='dragover'||t=='drop')e.preventDefault();else if(t=='dragstart')e.dataTransfer.setData('text','x');if(t!='dragover')log.push(t+':'+(e.key?e.key+':':'')+m(e)+(e.repeat?':again':''))}));on(b,'mouseover','mousedown','mouseup','click','dblclick','contextmenu');on(i,'keydown','keyup');on(src,'dragstart');on(dst,'dragover','drop');on(window,'wheel')</script>";
    for (engine, bin) in engines() {
        let a = Agent::new("held", engine, bin);
        a.ok(&["goto", page]);
        let does = |ops: &[&[&str]], want: &str| {
            ops.iter().for_each(|op| drop(a.ok(op)));
            // (A wheel turn is answered before the page has it.)
            let all = format!("log.join(' ').includes({})", json!(want));
            a.ok(&["wait", "--js", &all, "--timeout-ms", "3000"]);
            assert_eq!(a.text(&["eval", "log.splice(0).join(' ')"]), want, "[{engine}] {ops:?}");
        };
        does(&[&["keydown", "Shift"], &["click", "#b"]], "mouseover:s mousedown:s mouseup:s click:s");
        does(&[&["click", "#b", "--force"]], "mousedown:s mouseup:s click:s");
        let twice = "mousedown:s mouseup:s click:s mousedown:s mouseup:s click:s dblclick:s";
        does(&[&["dblclick", "#b"]], twice);
        does(&[&["hover", "#i"], &["hover", "#b"]], "mouseover:s");
        does(&[&["mouse", "wheel", "0", "10"]], "wheel:s");
        does(&[&["drag", "#src", "#dst"]], "dragstart:s drop:s");
        // A second `keydown` is the key that is still held; `type` is literal.
        does(
            &[&["focus", "#i"], &["keydown", "x"], &["keydown", "x"], &["keyup", "x"], &["press", "y"]],
            "keydown:X:s keydown:X:s:again keyup:X:s keydown:Y:s keyup:Y:s",
        );
        a.ok(&["type", "z"]);
        assert_eq!(a.ok(&["get", "value", "#i"]), "XXYz", "[{engine}]");
        a.ok(&["eval", "log.splice(0).length"]);
        does(&[&["keydown", "Control"], &["keyup", "Shift"]], "keydown:Control:cs keyup:Shift:c");
        // (The menu opens when the button is let go on Windows, and when it
        // goes down everywhere else.)
        let right = match cfg!(windows) && engine == "chrome" {
            true => "mouseover:c mousedown:c mouseup:c contextmenu:c",
            false => "mouseover:c mousedown:c contextmenu:c mouseup:c",
        };
        does(&[&["click", "#b", "--button", "right"]], right);
        a.ok(&["keyup", "Control"]);
        a.ok(&["eval", "log.splice(0).length"]);
        does(&[&["hover", "#i"], &["click", "#b"]], "mouseover: mousedown: mouseup: click:");
        if engine == "chrome" {
            a.ok(&["keydown", "Shift"]);
            a.ok(&["reset"]);
            a.ok(&["goto", page]);
            does(&[&["click", "#b"]], "mouseover: mousedown: mouseup: click:");
        }
    }
}

/// HTML5 drag and drop onto a drop zone, and a slider dragged with the
/// button held, on both engines.
#[test]
fn drag_drops_a_card_and_moves_a_slider() {
    let Some(site) = edge_site() else { return };
    let base = &site.base;
    for (engine, bin) in engines() {
        let a = Agent::new("drag", engine, bin);
        a.ok(&["goto", &format!("{base}/drag")]);
        let r = a.ok(&["drag", "#card", "#done"]);
        assert_eq!(r["drag"]["html5"], true, "[{engine}] {r}");
        assert_eq!(r["drag"]["dropped"], true, "[{engine}] {r}");
        assert_eq!(a.ok(&["eval", "done.contains(card)"]), true, "[{engine}]");
        // Dropped back where nothing accepts it: reported, not an error.
        let r = a.ok(&["drag", "--from-text", "Task 1", "--to-text", "Done"]);
        assert_eq!(r["drag"]["dropped"], true, "[{engine}] {r}");
        let r = a.ok(&["drag", "#card", "#out"]);
        assert_eq!(r["drag"]["dropped"], false, "[{engine}] {r}");
        // Lightpanda 1.0.3 and 1.0.4 put the block-level track and its knob at
        // left 0 (240 before and from 1.0.5 on), where the hit test finds
        // another element, so neither has an on-screen point: that
        // known bug, on those releases only, is the answer expected there.
        let known_bug =
            engine == "lightpanda" && matches!(lightpanda_release(&a.bin).as_deref(), Some("1.0.3" | "1.0.4"));
        if known_bug {
            let r = a.run(&["drag", "#knob", "#track"]);
            assert!(r["error"].as_str().is_some_and(|e| e.contains("no on-screen point")), "[{engine}] {r}");
        } else {
            a.ok(&["drag", "#knob", "#track"]);
            assert_eq!(a.ok(&["eval", "out.textContent"]), "knob 140px", "[{engine}]");
        }
        assert!(a.err(&["drag", "#card", "#nowhere", "--timeout-ms", "300"]).contains("drag"), "[{engine}]");
    }
}

#[test]
fn screenshot_of_one_element() {
    // A card far below the fold, the page's only button beside it.
    let page = "data:text/html,<style>body{margin:0}%23card{margin:1500px 0 0 40px;width:200px;height:120px;background:red}</style><div id=card><button>Buy</button></div>";
    let file = std::env::temp_dir().join(format!("nv-el-{}.png", std::process::id()));
    let file = file.to_str().unwrap();
    let size = |path: &str| {
        let b = std::fs::read(path).unwrap();
        (u32::from_be_bytes(b[16..20].try_into().unwrap()), u32::from_be_bytes(b[20..24].try_into().unwrap()))
    };
    for (engine, bin) in engines() {
        if engine == "lightpanda" {
            continue;
        }
        let a = Agent::new("elshot", engine, bin);
        a.ok(&["goto", page]);
        a.ok(&["screenshot", file, "--selector", "#card"]);
        assert_eq!(size(file), (200, 120), "[{engine}] cropped to the card, scrolled into view");
        let r = a.text(&["ax"]);
        let button = r.split("[ref=").nth(1).and_then(|t| t.split(']').next()).unwrap().to_string();
        a.ok(&["screenshot", &button, "--path", file]);
        let (w, h) = size(file);
        assert!(w < 200 && h < 120 && w > 10, "[{engine}] a bare number is a ref: {w}x{h}");
        assert!(a.err(&["screenshot", file, "--full-page", "--selector", "#card"]).contains("not both"));
        // --annotate: each ref outlined and numbered for the capture only.
        a.ok(&["goto", "data:text/html,<button>One</button> <a href=%23x>Two</a> <input aria-label=Three> <input type=checkbox checked aria-label=Four> <button aria-expanded=true>Five</button>"]);
        let before = a.text(&["ax"]);
        a.ok(&["screenshot", file]);
        let plain = std::fs::read(file).unwrap();
        assert!(!blank(&plain), "[{engine}] the page's controls are in the image");
        let r = a.ok(&["screenshot", file, "--annotate"]);
        assert_eq!(r["refs"], 5, "[{engine}] {r}");
        assert_ne!(std::fs::read(file).unwrap(), plain, "[{engine}] the labels are in the image");
        assert_eq!(a.ok(&["eval", "!!document.getElementById('__nv_marks')"]), false, "[{engine}] and gone after");
        assert_eq!(a.text(&["ax"]), before, "[{engine}] the page reads as before");
        assert!(a.err(&["screenshot", file, "--annotate", "--selector", "button"]).contains("not one element"));
    }
    let _ = std::fs::remove_file(file);
}

/// A PNG with no pixel that is not white.
fn blank(png: &[u8]) -> bool {
    navigera::annotate::content_census(png).ends_with(" 0 pixels not white in None")
}

/// A capture Chrome emulates for (a clip, a full page, any capture under a
/// viewport override) is never asked for twice at once, even when its
/// answer comes after the resend wait: Chrome would put the first one's
/// emulation back after the second, and the tab's next pages would show
/// 1,500 px down, blank. Here every capture waits 0 ms before a resend.
#[test]
fn a_slow_element_shot_leaves_no_emulation_behind() {
    let card = "data:text/html,<style>body{margin:0}%23card{margin:1500px 0 0 40px;width:200px;height:120px;background:red}</style><div id=card><button>Buy</button></div>";
    let page = "data:text/html,<button>One</button> <a href=%23x>Two</a> <input aria-label=Three>";
    let file = std::env::temp_dir().join(format!("nv-resend-{}.png", std::process::id()));
    let file = file.to_str().unwrap();
    let size = |png: &[u8]| {
        (u32::from_be_bytes(png[16..20].try_into().unwrap()), u32::from_be_bytes(png[20..24].try_into().unwrap()))
    };
    for (engine, bin) in engines() {
        if engine != "chrome" {
            continue;
        }
        let a = Agent::with_env("resend", engine, bin, &[("NAVIGERA_SCREENSHOT_RESEND_MS", "0")]);
        let mut sizes = Vec::new();
        for shot in [&["--selector", "#card"][..], &["--full-page"]] {
            a.ok(&["goto", card]);
            a.ok(&[&["screenshot", file][..], shot].concat());
            a.ok(&["goto", page]);
            a.ok(&["screenshot", file]);
            let plain = std::fs::read(file).unwrap();
            assert!(!blank(&plain), "[{engine}] after {shot:?}: the next page's controls are in the image");
            sizes.push(size(&plain));
        }
        let (w, h) = sizes[0];
        assert_eq!(sizes[1], (w, h), "[{engine}]");
        a.ok(&["set", "viewport", "600", "400", "--scale", "2"]);
        a.ok(&["screenshot", file]);
        assert_eq!(size(&std::fs::read(file).unwrap()), (1200, 800), "[{engine}] under the override");
        a.ok(&["screenshot", file, "--selector", "button"]);
        a.ok(&["set", "viewport", "off"]);
        a.ok(&["screenshot", file]);
        let after = std::fs::read(file).unwrap();
        assert_eq!(size(&after), (w, h), "[{engine}] the override is gone");
        assert!(!blank(&after), "[{engine}]");
        a.ok(&["quit"]);
    }
    let _ = std::fs::remove_file(file);
}

#[test]
fn passkeys() {
    let Some(site) = edge_site() else { return };
    // A passkey's relying party is a domain: localhost, not 127.0.0.1.
    let page = format!("{}/passkey", site.base.replace("127.0.0.1", "localhost"));
    let file = std::env::temp_dir().join(format!("nv-passkey-{}.json", std::process::id()));
    let file = file.to_str().unwrap();
    for (engine, bin) in engines() {
        let a = Agent::new("passkey", engine, bin);
        if engine == "lightpanda" {
            assert!(a.err(&["passkey", "on"]).contains("no WebAuthn"), "[{engine}]");
            continue;
        }
        assert_eq!(a.ok(&["passkey"])["passkeys"], "off");
        assert_eq!(a.ok(&["passkey", "on"])["transport"], "internal");
        a.ok(&["goto", &page]);
        let sign_in = |a: &Agent, expect: &str| {
            a.ok(&["click", "--selector", "#login"]);
            a.ok(&["wait", "--text", expect]);
        };
        a.ok(&["click", "--selector", "#reg"]);
        a.ok(&["wait", "--text", "created"]);
        let list = a.ok(&["passkey", "list"]);
        assert_eq!(list["passkeys"][0]["rp_id"], "localhost", "{list}");
        assert_eq!(list["passkeys"][0]["user"], "ada@example.com", "{list}");
        assert!(list["passkeys"][0].get("private_key").is_none() && list.to_string().len() < 300, "{list}");
        sign_in(&a, "signed in as ada");
        // A tab opened later holds the passkey too.
        a.ok(&["tab-new", &page]);
        sign_in(&a, "signed in as ada");
        // A fingerprint that doesn't match.
        assert_eq!(a.ok(&["passkey", "verify", "off"])["user_verification"], "fails");
        sign_in(&a, "error NotAllowedError");
        a.ok(&["passkey", "verify", "on"]);
        // `state save` keeps it, `reset` drops it, `state load` brings it back.
        assert_eq!(a.ok(&["state", "save", file])["passkeys"], 1);
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
        let c = &saved["credentials"][0];
        assert!(c["privateKey"].is_string() && c["publicKey"].is_string() && c["rpId"] == "localhost", "{c}");
        a.ok(&["reset"]);
        a.ok(&["goto", &page]);
        assert_eq!(a.ok(&["passkey", "list"])["passkeys"], serde_json::json!([]), "the authenticator stays, empty");
        sign_in(&a, "error NotAllowedError");
        assert_eq!(a.ok(&["state", "load", file])["passkeys"], 1);
        sign_in(&a, "signed in as ada");
        a.ok(&["passkey", "clear"]);
        sign_in(&a, "error NotAllowedError");
        assert_eq!(a.ok(&["passkey", "off"])["passkeys"], "off");
    }
    let _ = std::fs::remove_file(file);
}

#[test]
fn a11y_audits_with_refs_and_leaves_the_page_alone() {
    let page = "data:text/html,<html><title>a</title><main><h1>Shop</h1><img src=x.png width=10 height=10><button></button><form id=f><input></form></main></html>";
    for (engine, bin) in engines() {
        let a = Agent::new("a11y", engine, bin);
        a.ok(&["goto", page]);
        if engine == "lightpanda" {
            assert!(a.err(&["a11y"]).contains("no layout"), "[{engine}]");
            continue;
        }
        let r = a.ok(&["a11y"]);
        let rules: Vec<&str> = r["rules"].as_array().unwrap().iter().filter_map(|x| x["rule"].as_str()).collect();
        for want in ["button-name", "image-alt", "label", "html-has-lang"] {
            assert!(rules.contains(&want), "[{engine}] {want} in {rules:?}");
        }
        assert_eq!(r["rules"][0]["impact"], "critical", "worst first: {r}");
        // The flagged button is the ref `ax` shows for it.
        let tree = a.text(&["ax"]);
        let button = r["rules"].as_array().unwrap().iter().find(|x| x["rule"] == "button-name").unwrap();
        let ref_ = button["nodes"][0]["ref"].as_u64().unwrap();
        assert!(tree.contains(&format!("button [ref={ref_}]")), "[{engine}] ref {ref_} in\n{tree}");
        // Scoped, with a rule left out; and the page never sees axe.
        let r = a.ok(&["a11y", "--selector", "#f"]);
        assert_eq!(r["rules"].as_array().unwrap().len(), 1, "{r}");
        assert_eq!(r["rules"][0]["rule"], "label");
        let r = a.ok(&["a11y", "--ignore", "image-alt,button-name"]);
        assert!(!r.to_string().contains("image-alt") && r["violations"].as_u64() >= Some(2), "{r}");
        assert_eq!(a.ok(&["eval", "typeof window.axe"]), "undefined", "[{engine}]");
        assert!(a.err(&["a11y", "--selector", "#nope"]).contains("no element matches"));
    }
}

#[test]
fn vitals() {
    // A heading painted at once, a paragraph that pushes it down once the
    // page has painted (a shift before the first paint is no layout shift,
    // and a slow runner paints later than any fixed delay), a quick button
    // and one whose handler keeps the page busy for 250 ms. The browser
    // records a shift with the frame that shows it, not when the DOM
    // changes: `window.shifted` says it has (the test waits for that, not
    // for the paragraph's text, which is there a frame earlier).
    let page = "data:text/html,<h1 id=t>Hello</h1><button id=slow onclick=\"let t=performance.now();while(performance.now()-t<250){}\">slow</button><button id=quick>quick</button><script>new PerformanceObserver((l)=>{if(l.getEntries().some(e=>e.value>0))window.shifted=true}).observe({type:'layout-shift',buffered:true});new PerformanceObserver((l,o)=>{if(!l.getEntries().some(e=>e.name==='first-contentful-paint'))return;o.disconnect();setTimeout(()=>{const p=document.createElement('p');p.style.height='300px';p.textContent='pushed';document.body.prepend(p)},100)}).observe({type:'paint',buffered:true})</script>";
    for (engine, bin) in engines() {
        let a = Agent::new("vitals", engine, bin);
        a.ok(&["goto", page]);
        if engine == "lightpanda" {
            assert!(a.err(&["vitals"]).contains("no web vitals"), "[{engine}]");
            continue;
        }
        // The quick button's INP is the browser's own time from the press
        // to the next frame it draws. A macOS CI runner now and then takes
        // 300 to 400 ms over one frame (1 run in 6, with and without the
        // click's frame wait), which reads as a slow button. A reading over
        // the bound is taken again on a fresh page, twice at most: a stall
        // of the machine does not come three times running, a delay
        // navigera adds to every click does.
        let mut slow_readings = Vec::new();
        let v = loop {
            a.ok(&["wait", "--text", "pushed"]);
            a.ok(&["wait", "--js", "window.shifted === true"]);
            let v = a.ok(&["vitals"]);
            assert_eq!((v["interactions"].as_u64(), v["inp"].is_null()), (Some(0), true), "{v}");
            a.ok(&["click", "--selector", "#quick"]);
            let after = a.ok(&["vitals"]);
            assert!(after["interactions"].as_u64() >= Some(1), "{after}");
            // Quicker than the browser keeps (104 ms), unless the machine is slow.
            if after["inp"].as_f64().is_some_and(|n| n < 250.0) || after["inp_under_ms"] == 104.0 {
                break v;
            }
            slow_readings.push(after["inp"].clone());
            assert!(slow_readings.len() < 3, "the quick button read slow three times: {slow_readings:?}, last {after}");
            eprintln!("[{engine}] the quick button's INP read {}: measured again on a fresh page", after["inp"]);
            a.ok(&["goto", "about:blank"]);
            a.ok(&["goto", page]);
        };
        assert!(v["lcp"].as_f64().is_some_and(|n| n > 0.0), "{v}");
        assert_eq!(v["lcp_element"], "#t", "{v}");
        assert!(v["fcp"].is_number() && v["ttfb"].is_number() && v["load"].is_number(), "{v}");
        assert!(v["cls"].as_f64().is_some_and(|n| n > 0.01), "the paragraph moved the page: {v}");
        assert!(v["cls_elements"].as_array().is_some_and(|m| m.contains(&"#t".into())), "{v}");
        assert!(v["rating"].get("inp").is_none() && v["rating"]["lcp"] == "good", "{v}");
        a.ok(&["click", "--selector", "#slow"]);
        let v = a.ok(&["vitals"]);
        // Event timings are rounded to 8 ms: a 250 ms handler reads 248 or 256.
        assert!(v["inp"].as_f64().is_some_and(|n| n >= 240.0), "{v}");
        assert_eq!((v["inp_element"].as_str(), v["inp_event"].as_str()), (Some("#slow"), Some("click")), "{v}");
        assert_ne!(v["rating"]["inp"], "good", "{v}");
    }
}

/// A page is loaded before it has painted: `vitals` right after `goto` waits
/// for the first paint. A page that never paints costs a moment, no more.
#[test]
fn vitals_wait_for_the_first_paint() {
    let late = "data:text/html,<h1 id=t></h1><script>setTimeout(()=>{t.textContent='Hello'},300)</script>";
    for (engine, bin) in engines() {
        if engine == "lightpanda" {
            continue;
        }
        let a = Agent::new("vitals-paint", engine, bin);
        a.ok(&["goto", late]);
        let v = a.ok(&["vitals"]);
        assert!(v["fcp"].is_number() && v["lcp"].is_number() && v["lcp_element"] == "#t", "[{engine}] {v}");
        assert!(v["rating"]["fcp"].is_string() && v.get("coming").is_none(), "[{engine}] {v}");
        a.ok(&["goto", "data:text/html,<title>empty</title>"]);
        let asked = std::time::Instant::now();
        let v = a.ok(&["vitals"]);
        assert!(v["fcp"].is_null() && v["lcp"].is_null() && v.get("coming").is_none(), "[{engine}] {v}");
        assert!(asked.elapsed() < std::time::Duration::from_secs(5), "[{engine}] took {:?}", asked.elapsed());
    }
}

/// `load` comes a frame or two before the browser has drawn the last picture,
/// and before what the page's own requests bring: right after `goto`, `vitals`
/// named the first line of such a page, and an `lcp` of 20 ms. It waits for
/// what is on its way, and says so when that takes too long.
#[test]
fn vitals_wait_for_what_is_still_to_come() {
    let Some(site) = edge_site() else { return };
    for (engine, bin) in engines() {
        if engine == "lightpanda" {
            continue;
        }
        let a = Agent::new("vitals-late", engine, bin);
        let shadow = format!("{}/picture?ms=400", site.base);
        for (kind, largest) in [
            ("html", "#pic"),
            ("data", "#head"),
            ("script", "#pic"),
            ("background", "#pic"),
            ("shadow", &shadow),
            ("svg", "#pic"),
            ("redirect", "#pic"),
            ("before", "#big"),
            ("font", "#head"),
        ] {
            a.ok(&["goto", &format!("{}/largest-late?kind={kind}", site.base)]);
            let v = a.ok(&["vitals"]);
            assert!(v["lcp"].as_f64().is_some_and(|ms| ms >= 400.0), "[{engine}] {kind}: {v}");
            assert_eq!(v["lcp_element"], largest, "[{engine}] {kind}: {v}");
            std::thread::sleep(std::time::Duration::from_millis(300));
            let later = a.ok(&["vitals"]);
            assert_eq!((&v["lcp"], &v["cls"]), (&later["lcp"], &later["cls"]), "[{engine}] {kind}");
        }
        // An icon can't be the largest thing, nor can the next picture of a
        // camera: no wait for those, and nothing to say.
        for kind in ["icon", "camera"] {
            a.ok(&["goto", &format!("{}/largest-late?kind={kind}", site.base)]);
            a.ok(&["wait", "--ms", "300"]);
            for _ in 0..3 {
                let r = a.response(&["vitals"]);
                assert!(!r["notes"].to_string().contains("still"), "[{engine}] {kind}: {r}");
            }
        }
        a.ok(&["goto", &format!("{}/largest-late?kind=never", site.base)]);
        let r = a.response(&["vitals"]);
        assert!(r["notes"].to_string().contains("/picture?ms=9000; `lcp` and `cls` can still grow"), "[{engine}] {r}");
        assert_eq!((&r["result"]["picture"], &r["result"]["coming"]), (&Value::Null, &Value::Null), "[{engine}] {r}");
        // After a click the browser adds no `lcp`: what is there is final.
        a.ok(&["goto", &format!("{}/largest-late?kind=click", site.base)]);
        a.ok(&["vitals"]);
        a.ok(&["click", "#more"]);
        let r = a.response(&["vitals"]);
        assert!(r["notes"].to_string().contains("/picture?ms=9000; `cls` can still grow"), "[{engine}] {r}");
        assert_eq!(r["result"]["settled"], Value::Null, "[{engine}] {r}");
    }
}

#[test]
fn emulation() {
    let Some(site) = edge_site() else { return };
    for (engine, bin) in engines() {
        let a = Agent::new("emu", engine, bin);
        a.ok(&["goto", &format!("{}/form", site.base)]);
        a.ok(&["set", "viewport", "800", "600"]);
        assert_eq!(a.ok(&["eval", "[innerWidth, innerHeight]"]), serde_json::json!([800, 600]), "[{engine}]");
        a.ok(&["set", "geo", "52.52", "13.405"]);
        let geo = a.ok(&[
            "eval",
            "() => new Promise(r => navigator.geolocation.getCurrentPosition(p => r([p.coords.latitude, p.coords.longitude]), e => r(e.message), {timeout: 3000}))",
        ]);
        assert_eq!(geo, serde_json::json!([52.52, 13.405]), "[{engine}]");
        a.ok(&["set", "headers", "X-Probe:", "1"]);
        if engine == "chrome" {
            a.ok(&["set", "device", "Pixel", "8"]);
            assert_eq!(a.ok(&["eval", "devicePixelRatio"]), 2.625);
            a.ok(&["set", "network", "slow-3g"]);
            let rtt = a.ok(&["eval", "navigator.connection.rtt"]).as_f64().unwrap();
            assert!(rtt >= 1000.0, "[{engine}] the page sees a slow network: {rtt}");
            let started = std::time::Instant::now();
            a.ok(&["goto", &format!("{}/form", site.base)]);
            assert!(started.elapsed() >= std::time::Duration::from_millis(1900), "{:?}", started.elapsed());
            a.ok(&["set", "network", "off"]);
            // The same work, unthrottled then six times slower: the quickest
            // of two runs each way, so a loaded machine's pause can't decide
            // it. Chrome throttles by pausing the main thread in slices, so
            // a short loop comes out between 2x and 9x; the bounds only say
            // that it slowed down and came back.
            let busy = "(() => { const t = performance.now(); let x = 0; for (let i = 0; i < 5e7; i++) x += i % 7; return performance.now() - t; })()";
            let ms = |a: &Agent| (0..2).map(|_| a.ok(&["eval", busy]).as_f64().unwrap()).fold(f64::MAX, f64::min);
            let plain = ms(&a);
            assert_eq!(a.ok(&["set", "cpu", "6"]), serde_json::json!({"cpu": 6.0}));
            let slow = ms(&a);
            assert!(slow > plain * 1.8, "[{engine}] set cpu 6: {plain:.0} ms -> {slow:.0} ms");
            assert_eq!(a.ok(&["set", "cpu", "off"]), serde_json::json!({"cpu": "default"}));
            let back = ms(&a);
            assert!(back * 1.5 < slow, "[{engine}] set cpu off: {slow:.0} ms -> {back:.0} ms");
            a.ok(&["set", "media", "dark"]);
            assert_eq!(a.ok(&["eval", "matchMedia('(prefers-color-scheme: dark)').matches"]), true);
            a.ok(&["set", "timezone", "Asia/Tokyo"]);
            assert_eq!(a.ok(&["eval", "Intl.DateTimeFormat().resolvedOptions().timeZone"]), "Asia/Tokyo");
            // Replayed on a tab opened later.
            a.ok(&["tab-new", &format!("{}/form", site.base)]);
            assert_eq!(a.ok(&["eval", "devicePixelRatio"]), 2.625, "a new tab gets the device too");
            a.ok(&["set", "offline", "on"]);
            assert_eq!(a.ok(&["eval", "navigator.onLine"]), false, "the page is told it is offline");
            assert!(a.err(&["goto", &format!("{}/form", site.base)]).contains("INTERNET_DISCONNECTED"));
            a.ok(&["set", "offline", "off"]);
            a.ok(&["goto", &format!("{}/form", site.base)]);
            assert_eq!(a.ok(&["eval", "navigator.onLine"]), true, "and back online");
        } else {
            // Settings Lightpanda would accept and ignore are refused.
            assert!(a.err(&["set", "media", "dark"]).contains("does not emulate"));
            assert!(a.err(&["set", "timezone", "Asia/Tokyo"]).contains("at launch only"));
            assert!(a.err(&["set", "offline", "on"]).contains("does not emulate going offline"));
            assert!(a.err(&["set", "cpu", "4"]).contains("does not emulate a slower CPU"));
            a.ok(&["set", "offline", "off"]);
            assert!(a.ok(&["set", "device", "Pixel 8"])["note"].as_str().unwrap().contains("viewport only"));
        }
    }
}

#[test]
fn permissions_are_granted_denied_and_reset_and_more_devices_are_known() {
    let Some(site) = edge_site() else { return };
    for (engine, bin) in engines() {
        if engine != "chrome" {
            continue;
        }
        let a = Agent::new("perm", engine, bin);
        a.ok(&["goto", &format!("{}/form", site.base)]);
        let state = |name: &str| {
            a.text(&["eval", &format!("() => navigator.permissions.query({{ name: '{name}' }}).then(p => p.state)")])
        };
        assert_eq!(state("notifications"), "prompt");
        a.ok(&["set", "permissions", "grant", "notifications", "geolocation"]);
        assert_eq!(state("notifications"), "granted");
        assert_eq!(state("geolocation"), "granted");
        a.ok(&["set", "permissions", "deny", "notifications"]);
        assert_eq!(state("notifications"), "denied");
        assert_eq!(state("geolocation"), "granted", "the other permission is untouched");
        a.ok(&["set", "permissions", "reset", "notifications", "geolocation"]);
        assert_eq!(state("notifications"), "prompt");
        a.ok(&["set", "permissions", "grant", "camera", "microphone", "clipboard"]);
        assert_eq!(state("camera"), "granted");
        assert_eq!(state("microphone"), "granted");
        assert!(a.err(&["set", "permissions", "grant", "teleport"]).contains("unknown permission"));
        assert!(a.err(&["set", "permissions", "grant"]).contains("set permissions"));
        a.ok(&["set", "device", "iPhone", "16", "Pro"]);
        assert_eq!(a.ok(&["eval", "[screen.width, devicePixelRatio]"]), serde_json::json!([402, 3]));
        a.ok(&["set", "device", "Pixel", "9"]);
        assert_eq!(a.ok(&["eval", "[screen.width, devicePixelRatio]"]), serde_json::json!([360, 3]));
    }
}

/// One user agent per session, whoever sets it: the one set last, in the
/// open tab and in a new one. A device without a user agent (a laptop) and
/// `set device off` take back only a device's, so a `set ua` stays.
#[test]
fn the_user_agent_is_the_one_set_last_in_open_tabs_and_new_ones() {
    let Some(site) = edge_site() else { return };
    for (engine, bin) in engines() {
        if engine != "chrome" {
            continue;
        }
        let a = Agent::new("ua-slot", engine, bin);
        let page = format!("{}/form", site.base);
        a.ok(&["goto", &page]);
        let ua = || {
            a.ok(&["reload"]);
            a.text(&["eval", "navigator.userAgent"])
        };
        let own = ua();
        a.ok(&["set", "device", "iPhone 15"]);
        assert!(ua().contains("iPhone"), "the device's user agent");
        a.ok(&["set", "device", "off"]);
        assert_eq!(ua(), own, "set device off takes it back in the open tab too");
        a.ok(&["set", "device", "iPhone 15"]);
        a.ok(&["set", "ua", "Bot/1.0"]);
        assert_eq!(ua(), "Bot/1.0");
        a.ok(&["tab-new", &page]);
        assert_eq!(ua(), "Bot/1.0", "a new tab has the user agent set last, not the device's");
        a.ok(&["set", "device", "Laptop"]);
        a.ok(&["set", "device", "off"]);
        assert_eq!(ua(), "Bot/1.0", "a device without a user agent, and off, leave a `set ua` alone");
        a.ok(&["set", "device", "iPhone 15"]);
        assert!(ua().contains("iPhone"), "a device after `set ua`: the last one wins");
        a.ok(&["set", "device", "Laptop"]);
        assert_eq!(ua(), own, "a laptop takes back the phone's user agent");
        a.ok(&["tab-new", &page]);
        assert_eq!(ua(), own, "in a tab opened after it too");
    }
}

#[test]
fn http_sends_the_browsers_cookies_and_keeps_what_it_sets() {
    let Some(site) = edge_site() else { return };
    let base = &site.base;
    for (engine, bin) in engines() {
        if engine == "lightpanda" {
            continue;
        }
        let a = Agent::new("http", engine, bin);
        a.ok(&["goto", &format!("{base}/form")]);
        a.ok(&["cookies", "set", "sid", "s3cret-value", "--http-only"]);
        // The browser's cookies for the URL go with the request, HttpOnly
        // too, and no value is printed (the site reports names only).
        let r = a.text(&["http", &format!("{}/api/whoami", base.trim_start_matches("http://"))]);
        assert!(r.starts_with("HTTP 200 · ") && r.contains("sent the browser's 1 cookie(s)"), "[{engine}] {r}");
        assert!(r.contains(r#""cookies": ["sid"]"#) && r.contains(r#""sid_length": 12"#), "[{engine}] {r}");
        assert!(!r.contains("s3cret"), "[{engine}] {r}");
        // A JSON body is a POST with its type; a form, a form.
        let r = a.ok(&["http", "POST", &format!("{base}/api/whoami"), "--json", r#"{"n":1}"#, "--as-json"]);
        let got: Value = serde_json::from_str(r["body"].as_str().unwrap()).unwrap();
        assert_eq!(
            (&got["method"], &got["content_type"], &got["body"]),
            (&json!("POST"), &json!("application/json"), &json!(r#"{"n":1}"#)),
            "[{engine}] {r}"
        );
        assert_eq!((&r["status"], &r["cookies_sent"]), (&json!(200), &json!(1)), "[{engine}] {r}");
        let r = a.ok(&["http", &format!("{base}/api/whoami"), "--form", "a=1", "--as-json"]);
        let got: Value = serde_json::from_str(r["body"].as_str().unwrap()).unwrap();
        assert_eq!((&got["method"], &got["body"]), (&json!("POST"), &json!("a=1")), "[{engine}] {r}");
        // A sign-in through the API: the cookie it sets is in the browser
        // before the redirect's next hop, which sends it (a 303 is a GET).
        let r = a.ok(&["http", "POST", &format!("{base}/api/sign-in"), "--json", "{}", "--as-json"]);
        let got: Value = serde_json::from_str(r["body"].as_str().unwrap()).unwrap();
        assert_eq!((&got["method"], &got["cookies"]), (&json!("GET"), &json!(["fresh", "sid"])), "[{engine}] {r}");
        assert_eq!(r["cookies_stored"], json!(["fresh"]), "[{engine}] {r}");
        assert!(r["url"].as_str().is_some_and(|u| u.ends_with("/api/whoami")), "[{engine}] {r}");
        assert!(!r.to_string().contains("f-0123456789"), "[{engine}] the value it set is not shown: {r}");
        assert!(a.text(&["cookies", "--values"]).contains("fresh=f-0123456789"), "[{engine}]");
        assert!(a.err(&["http", "ftp://example.com/x"]).contains("not an http:// or https:// URL"), "[{engine}]");
        // A redirect to another host: the Authorization line written for
        // the first stays there, and a cookie the first answer names for
        // the other host is not stored (so not sent to it either).
        let key = ["--header", "Authorization: Bearer k-123", "--as-json"];
        let r = a.ok(&[&["http", &format!("{base}/api/whoami")], &key[..]].concat());
        let got: Value = serde_json::from_str(r["body"].as_str().unwrap()).unwrap();
        assert_eq!(got["authorization"], true, "[{engine}] {r}");
        let r = a.ok(&[&["http", &format!("{base}/api/hop")], &key[..]].concat());
        let got: Value = serde_json::from_str(r["body"].as_str().unwrap()).unwrap();
        assert!(r["url"].as_str().is_some_and(|u| u.starts_with("http://localhost:")), "[{engine}] {r}");
        assert_eq!((&got["authorization"], &got["cookies"]), (&json!(false), &json!([])), "[{engine}] {r}");
        assert_eq!(r["cookies_stored"], json!([]), "[{engine}] {r}");
        assert!(!a.text(&["cookies", "--all"]).contains("planted"), "[{engine}]");
    }
}

#[test]
fn click_until_gone_loads_a_whole_list() {
    let Some(site) = edge_site() else { return };
    for (engine, bin) in engines() {
        let a = Agent::new("more", engine, bin);
        a.ok(&["goto", &format!("{}/more", site.base)]);
        // By its text, which reads "Loading…" between pages: the clicks
        // follow the button, and wait for each page.
        let r = a.ok(&["click", "--text", "Load more", "--until-gone"]);
        assert_eq!((&r["clicks"], &r["stopped"]), (&json!(3), &json!("the element is gone")), "[{engine}] {r}");
        assert_eq!(a.ok(&["get", "count", "li"]), 12, "[{engine}]");
        a.ok(&["goto", &format!("{}/more", site.base)]);
        let r = a.ok(&["click", "--selector", "#m", "--until-gone", "--max", "2"]);
        assert_eq!(r["clicks"], 2, "[{engine}] {r}");
        assert!(r["stopped"].as_str().is_some_and(|s| s.contains("limit")), "[{engine}] {r}");
        a.ok(&["wait", "--text", "item 9"]);
        // A button that stops doing anything ends the clicks; that is
        // not an error.
        a.ok(&["goto", &format!("{}/counter", site.base)]);
        a.ok(&[
            "eval",
            "() => { next.onclick = () => { if (+n.textContent < 2) n.textContent = +n.textContent + 1 } }",
        ]);
        let r = a.ok(&["click", "--selector", "#next", "--until-gone"]);
        assert_eq!(
            (&r["clicks"], &r["stopped"]),
            (&json!(3), &json!("click 3 changed nothing on the page")),
            "[{engine}] {r}"
        );
        assert!(r.get("no_effect").is_none(), "[{engine}] the stop says it: {r}");
        // By ref, a button that takes itself away (a cookie banner's
        // "Accept"): one click, and the session answers the next command.
        // This spun for good once: a ref read again finds the same element.
        a.ok(&["goto", "data:text/html,<div id=banner><button id=ok onclick=\"banner.remove()\">Accept all</button></div><p>page</p>"]);
        let ax = a.ok(&["ax"]).as_str().unwrap_or_default().to_string();
        let r#ref = ax
            .split("Accept all\" [ref=")
            .nth(1)
            .and_then(|t| t.split(']').next())
            .unwrap_or_else(|| panic!("{ax}"))
            .to_string();
        let started = std::time::Instant::now();
        let r = a.ok(&["click", &r#ref, "--until-gone"]);
        assert_eq!((&r["clicks"], &r["stopped"]), (&json!(1), &json!("the element is gone")), "[{engine}] {r}");
        assert!(started.elapsed() < std::time::Duration::from_secs(10), "[{engine}] {:?}", started.elapsed());
        assert_eq!(a.ok(&["get", "count", "#banner"]), 0, "[{engine}] the session still answers");
    }
}

/// A list whose button puts the page's number in the address is the same page
/// all along. A button that loads the page is pressed once, whether the new
/// page is still on its way or comes only after a request.
#[test]
fn click_until_gone_stops_at_a_new_page_not_at_a_new_address() {
    let Some(site) = again_site() else { return };
    for (engine, bin) in engines() {
        let a = Agent::new("more-again", engine, bin);
        for (how, clicks, stopped, items) in [
            ("push", 3, "the element is gone", 12),
            ("form", 1, "click 1 loaded the page again", 6),
            ("fetch", 1, "click 1 loaded the page again", 6),
        ] {
            a.ok(&["goto", &format!("{}/more?id={engine}-{how}&how={how}", site.base)]);
            let r = a.ok(&["click", "--text", "Load more", "--until-gone"]);
            assert_eq!((&r["clicks"], &r["stopped"]), (&json!(clicks), &json!(stopped)), "[{engine}] {how}: {r}");
            assert_eq!(a.ok(&["get", "count", "li"]), items, "[{engine}] {how}");
        }
    }
}

/// A click that brings the page again at its own address (its form comes
/// back, or it fetches and reloads, with a confirm() first or not) says so
/// and what differs. The refs of the one look before all that go on naming
/// the elements they named; one whose element is gone names nothing.
#[test]
fn a_page_that_loads_again_says_what_changed() {
    let Some(site) = again_site() else { return };
    for (engine, bin) in engines() {
        let a = Agent::new("again", engine, bin);
        let orders = [
            "how=form",
            "how=ask-form",
            "how=fetch",
            "how=ask-fetch",
            "how=form&wait=60&split=1",
            "how=ask-form&wait=60&split=1",
            "how=fetch&wait=60&split=1",
            "how=ask-fetch&wait=60&split=1",
            "how=form&drawn=1",
        ];
        for (i, order) in orders.iter().enumerate() {
            let at = format!("[{engine}] {order}");
            a.ok(&["goto", &format!("{}/cart?id={engine}{i}&{order}", site.base)]);
            a.ok(&["wait", "--text", "Alder Clamp"]);
            // Three buttons that read the same: the row tells them apart.
            let refs = refs_of(&a.compact(&["ax"]).0, "button \"Remove\"");
            assert_eq!(refs.len(), 3, "{at}");
            let removed = |n: usize, name: &str, left: usize, more: &[&str]| {
                let (out, notes) = a.compact(&["click", &refs[n]]);
                let mut lines = out.lines();
                let news = [format!("+ status: {name} removed"), format!("+ paragraph: {left} items")];
                assert_eq!(lines.by_ref().take(2).collect::<Vec<_>>(), news, "{at}: {out}");
                assert_eq!(lines.by_ref().take(more.len()).collect::<Vec<_>>(), more, "{at}: {out}");
                assert_eq!(lines.next(), Some(format!("- paragraph: {} items", left + 1).as_str()), "{at}: {out}");
                let row = lines.next().unwrap_or_default().to_string();
                assert!(row.starts_with("- row: ") && row.contains(name), "{at}: {out}");
                assert_eq!(lines.next(), None, "{at}: {out}");
                let asked = usize::from(order.contains("ask"));
                assert_eq!(
                    notes.iter().filter(|n| n.contains("dialog \"Sure?\" was accepted")).count(),
                    asked,
                    "{at}: {notes:?}"
                );
                assert_eq!(notes.last().map(String::as_str), Some("note: the page loaded again"), "{at}: {notes:?}");
                // The ref the element has now is the one its line gives.
                (refs_of(&row, "Remove").remove(0), notes[asked..notes.len() - 1].to_vec())
            };
            assert_eq!(removed(1, "Birch Hook", 2, &[]), (refs[1].clone(), Vec::new()), "{at}");
            let (now, notes) = removed(0, "Alder Clamp", 1, &["- status: Birch Hook removed"]);
            assert_eq!(notes, [format!("note: ref {} is now ref {now}", refs[0])], "{at}");
            let (out, notes) = a.compact(&["click", &refs[1]]);
            let refusal = format!("error: click ref {}: no element has that ref now", refs[1]);
            assert!(out.is_empty() && notes.len() == 1 && notes[0].starts_with(&refusal), "{at}: {out} {notes:?}");
            assert_eq!(a.ok(&["get", "text", "td"]), "Cedar Latch", "{at}");
        }
        // The full line for programs says it too, and that nothing compared.
        a.ok(&["goto", &format!("{}/cart?id={engine}-json", site.base)]);
        let r = a.response(&["click", "--selector", "tr:nth-child(3) button"]);
        assert_eq!(r["notes"], json!(["the page loaded again (`ax` reads the page)"]), "[{engine}] {r}");
        let r = a.response(&["click", "--selector", "[href='/help']"]);
        assert_eq!((&r["result"]["title"], &r["notes"]), (&json!("/help"), &json!(null)), "[{engine}] {r}");
        // A batch by the refs of one look: each step says what it did.
        a.ok(&["goto", &format!("{}/cart?id={engine}-batch", site.base)]);
        let refs = refs_of(&a.compact(&["ax"]).0, "button \"Remove\"");
        let (text, notes) = a.batch(&[&format!("click {}", refs[1]), &format!("click {}", refs[0])]);
        assert!(
            text.contains("+ status: Birch Hook removed") && text.contains("+ status: Alder Clamp removed"),
            "[{engine}] {text}"
        );
        assert!(
            notes.contains("step 1: the page loaded again") && notes.contains("step 2: the page loaded again"),
            "[{engine}] {notes}"
        );
    }
}

/// A ref printed for one page names nothing on another, also where that one
/// has an element of the same number: Chrome numbers from the start for
/// another site. What an answer prints for a page is that page's.
#[test]
fn a_ref_of_another_page_names_nothing_on_this_one() {
    let Some(site) = again_site() else { return };
    let other = site.base.replace("127.0.0.1", "localhost");
    for (engine, bin) in engines() {
        let a = Agent::new("other-page", engine, bin);
        let cart = |base: &str| a.ok(&["goto", &format!("{base}/cart?id={engine}-other")]);
        // Its second button's ref on one site, and then all three on the other,
        // each site in a process of its own.
        let second = |read: &dyn Fn(&str)| {
            cart(&other);
            cart(&site.base);
            let old = refs_of(&a.compact(&["ax"]).0, "button \"Remove\"").remove(1);
            cart(&other);
            read(&old);
            let here = refs_of(&a.compact(&["ax"]).0, "button \"Remove\"");
            assert_eq!((here.len(), a.ok(&["is", "visible", &here[1]])), (3, json!(true)), "[{engine}] {old}");
            here.contains(&old)
        };
        // Alike in most rounds: until they were.
        let alike = |read: &dyn Fn(&str)| {
            assert!((0..10).any(|_| second(read) || engine != "chrome"), "[{engine}] no number both have")
        };
        for part in [&["ax", "--limit", "2"][..], &["ax", "--grep", "Help"], &["get", "title"]] {
            alike(&|old| {
                a.compact(part);
                let at = format!("[{engine}] {part:?} {old}");
                for (state, is) in [("visible", "false"), ("hidden", "true")] {
                    assert_eq!(a.ok(&["is", state, old]).to_string(), is, "{at}");
                }
                let (out, notes) = a.compact(&["click", old]);
                let refusal = format!("error: click ref {old}: no element has that ref now");
                assert!(out.is_empty() && notes.len() == 1 && notes[0].starts_with(&refusal), "{at}: {out} {notes:?}");
            });
        }
        // The labels in a picture are printed too.
        if engine == "chrome" {
            let picture = std::env::temp_dir().join(format!("navigera-labels-{}.png", std::process::id()));
            let shown = std::cell::Cell::new(false);
            alike(&|old| {
                a.ok(&["screenshot", "--annotate", "--path", picture.to_str().unwrap()]);
                shown.set(a.ok(&["is", "visible", old]) == true);
            });
            let _ = std::fs::remove_file(&picture);
            assert!(shown.get(), "[{engine}] a label's number is refused");

            // So is the number a note gives an element the page made again.
            let (others, _) = a.compact(&["ax", "--refs", "all"]);
            // On the first site, which has a process of its own in every Chrome.
            a.ok(&["goto", &format!("{}/links", site.base)]);
            a.ok(&[
                "eval",
                "o.innerHTML = '<p id=l></p>'; go = () => { l.innerHTML = '<button onclick=go()>Go</button>' }; go()",
            ]);
            let go = refs_of(&a.compact(&["ax"]).0, "\"Go\"").remove(0);
            a.compact(&["click", &go]);
            let given = |_| {
                let (_, notes) = a.compact(&["click", &go]);
                notes.concat().rsplit(' ').next().map(str::to_string).filter(|r| others.contains(&format!("ref={r}]")))
            };
            let now = (0..40).find_map(given).unwrap_or_else(|| panic!("[{engine}] none is in {others}"));
            let (out, notes) = a.compact(&["click", &now]);
            assert_eq!(out, "ok", "[{engine}] {go} {now}: {notes:?}");
        }
    }
}

/// A sign-in form that comes back: the error, and the password that is gone;
/// not the email it kept, nor the form's other lines for their new refs.
#[test]
fn a_form_that_comes_back_says_why() {
    let Some(site) = again_site() else { return };
    for (engine, bin) in engines() {
        let a = Agent::new("form-back", engine, bin);
        for submit in [&["click", "--role", "button", "--name", "Sign in"][..], &["press", "Enter"]] {
            a.ok(&["goto", &format!("{}/login", site.base)]);
            a.compact(&["ax"]);
            a.compact(&["fill", "--label", "Email", "ann@shop.test"]);
            a.compact(&["fill", "--label", "Password", "wrong"]);
            let (out, notes) = a.compact(submit);
            let lines: Vec<&str> = out.lines().map(|line| line.split(" [ref=").next().unwrap()).collect();
            assert_eq!(lines, ["+ alert: Wrong email or password", "~ textbox \"Password\""], "[{engine}] {submit:?}");
            assert_eq!(notes, ["note: the page loaded again"], "[{engine}] {submit:?}");
            assert!(!out.contains("value="), "[{engine}] {submit:?}: {out}");
        }
        // An email the form dropped: its line says so. On a long page Chrome
        // did not read it again for the entry, and the note does.
        for forgets in [true, false] {
            let forget = if forgets { "&forget=1" } else { "" };
            a.compact(&["goto", &format!("{}/login?lines=1500{forget}", site.base)]);
            a.compact(&["ax"]);
            assert_eq!(a.compact(&["fill", "--label", "Email", "ann@shop.test"]).0, "ok", "[{engine}]");
            let (out, notes) = a.compact(&["press", "Enter"]);
            let (line, note) = match engine {
                _ if !forgets => ("", ""),
                "chrome" => ("", ", without the text typed before"),
                _ => ("\n~ textbox \"Email\"", ""),
            };
            let shown = out.rsplit_once(" [ref=").map_or(out.as_str(), |(shown, _)| shown);
            assert_eq!(shown, format!("+ alert: Wrong email or password{line}"), "[{engine}] {forgets}");
            assert_eq!(notes, [format!("note: the page loaded again{note}")], "[{engine}] {forgets}");
        }
    }
}

/// A link into the page, a new address without a load, a download and an
/// answer without content bring no new page: the next action says what it
/// changed, and not what came with the address.
#[test]
fn an_address_that_changes_without_a_load_keeps_the_look() {
    let Some(site) = again_site() else { return };
    for (engine, bin) in engines() {
        let a = Agent::new("no-load", engine, bin);
        for (link, says) in [
            ("Top", json!({"url": format!("{}/links#here", site.base)})),
            ("Push", json!({"url": format!("{}/links/1", site.base)})),
            ("Later", json!({"title": "Second", "url": format!("{}/links/2", site.base)})),
            ("View", json!({"url": format!("{}/links/3", site.base)})),
            ("Nothing", json!("ok")),
            ("Report", json!("ok")),
        ] {
            // Lightpanda opens what no page is as a page.
            if engine != "chrome" && says == "ok" {
                continue;
            }
            a.ok(&["goto", &format!("{}/links", site.base)]);
            a.compact(&["ax"]);
            let (out, notes) = a.compact(&["click", "--text", link]);
            assert_eq!(serde_json::from_str(&out).unwrap_or(json!(out)), says, "[{engine}] {link}");
            assert_eq!(notes, [""; 0], "[{engine}] {link}");
            assert_eq!(
                a.compact(&["click", "--text", "Mark"]),
                ("+ paragraph: marks: x".into(), vec![]),
                "[{engine}] {link}"
            );
        }
    }
}

/// An action reads the page once, after it. One that follows a new address
/// or an `ax` cut short reads it before as well, to say what it changed
/// itself, and wherever that is.
#[test]
fn an_action_reads_the_page_once() {
    let Some(site) = again_site() else { return };
    let Some((engine, bin)) = engines().into_iter().find(|(engine, _)| *engine == "chrome") else { return };
    let dir = tempfile::tempdir().unwrap();
    let trace = dir.path().join("sent.jsonl");
    let a = Agent::with_env("reads", engine, bin, &[("NAVIGERA_CDP_TRACE", trace.to_str().unwrap())]);
    a.ok(&["goto", &format!("{}/links", site.base)]);
    let reads = |args: &[&str]| {
        let count = || std::fs::read_to_string(&trace).unwrap().matches("\"DOMSnapshot.captureSnapshot\"").count();
        let before = count();
        let (out, _) = a.compact(args);
        (count() - before, out)
    };
    let marked = |n: usize| format!("+ paragraph: marks:{}\n- paragraph: marks:{}", " x".repeat(n), " x".repeat(n - 1));
    let mark = ["click", "--text", "Mark"];
    reads(&["ax"]);
    reads(&mark);
    assert_eq!(reads(&mark), (1, marked(2)));
    assert_eq!(reads(&["click", "--text", "View"]).0, 0, "it says the address");
    assert_eq!(reads(&mark), (2, marked(3)));
    assert_eq!(reads(&["ax", "--limit", "1"]).0, 1);
    assert_eq!(reads(&mark), (2, marked(4)));
    assert_eq!(reads(&mark), (1, marked(5)));
}

/// A click that opens another page only once the server has answered says
/// where it led. In a batch, a page that loads again after the step that
/// asked for it was answered is said with that step, though the next fails.
#[test]
fn a_page_that_comes_late_is_said_with_its_action() {
    let Some(site) = again_site() else { return };
    for (engine, bin) in engines() {
        let a = Agent::new("late-page", engine, bin);
        let links = format!("{}/links", site.base);
        a.ok(&["goto", &links]);
        a.compact(&["ax"]);
        let (out, notes) = a.compact(&["click", "--text", "Order"]);
        let thanks = json!({"title": "/thanks", "url": format!("{}/thanks", site.base)});
        assert_eq!(serde_json::from_str(&out).unwrap_or(json!(out)), thanks, "[{engine}]");
        assert_eq!(notes, [""; 0], "[{engine}]");
        a.ok(&["goto", &links]);
        a.compact(&["ax"]);
        let (out, notes) = a.batch(&["click --text Again", "click --text Nowhere --timeout-ms 600"]);
        assert!(notes.contains("step 1: the page loaded again and shows the same\n"), "[{engine}] {out}{notes}");
        assert!(notes.contains("no element with text \"Nowhere\""), "[{engine}] {out}{notes}");
        // One the agent has read since is no news.
        assert_eq!(a.compact(&["click", "--text", "Again"]).0, "ok", "[{engine}]");
        std::thread::sleep(std::time::Duration::from_millis(300));
        a.compact(&["ax"]);
        assert_eq!(a.compact(&["click", "--text", "Mark"]), ("+ paragraph: marks: x".into(), vec![]), "[{engine}]");
    }
}

/// Back to a page the browser kept as it was: the refs an agent has from
/// before are that page's still.
#[test]
fn a_page_brought_back_as_it_was_keeps_its_refs() {
    let Some(site) = again_site() else { return };
    let Some((engine, bin)) = engines().into_iter().find(|(engine, _)| *engine == "chrome") else { return };
    let a = Agent::new("kept", engine, bin);
    a.ok(&["goto", &format!("{}/cart?id=kept", site.base)]);
    let tree = a.text(&["ax"]);
    a.ok(&["eval", "() => { window.mark = 1 }"]);
    a.ok(&["click", &refs_of(&tree, "Help")[0]]);
    a.ok(&["back"]);
    // Only a browser short of memory loads it anew.
    if a.ok(&["eval", "window.mark"]) == 1 {
        let r = a.ok(&["click", &refs_of(&tree, "Terms")[0]]);
        assert!(r["url"].as_str().is_some_and(|u| u.ends_with("/terms")), "{r}");
    }
}

/// `text` reads what open shadow roots show, as the page shows it: a
/// custom element's content, a root inside a root, a slot's light child in
/// the slot's place. Neither engine's `innerText` has any of it. A light
/// child no slot shows and a closed root's text stay out.
#[test]
fn text_reads_open_shadow_roots() {
    let Some(site) = edge_site() else { return };
    for (engine, bin) in engines() {
        let a = Agent::new("shadow", engine, bin);
        a.ok(&["goto", &format!("{}/shadow", site.base)]);
        let text = a.text(&["text"]);
        assert_eq!(
            text, "Orders\ncard Open\n\nnested root text\n\nshadow paragraph\n\nslotted line\n\nFooter",
            "[{engine}]"
        );
        assert_eq!(a.text(&["text", "--selector", "x-card"]), "card Open\n\nnested root text", "[{engine}]");
        // The same page without roots reads as before: the engine's own
        // innerText, untouched.
        a.ok(&["goto", &format!("{}/form", site.base)]);
        assert_eq!(a.text(&["text"]), a.text(&["eval", "document.body.innerText"]), "[{engine}]");
    }
}

/// A long list with a few custom elements in it: each card's text in its
/// place, whether text reads the list by one `innerText` (rows of their
/// own text) or row by row (identical rows: a card's place is not sure).
#[test]
fn text_reads_shadow_roots_in_a_long_list() {
    let Some(site) = edge_site() else { return };
    for (engine, bin) in engines() {
        let a = Agent::new("shadowrows", engine, bin);
        for (path, same) in [("/shadow-rows", false), ("/shadow-same", true)] {
            let row = |i: usize| if same { "same row".to_string() } else { format!("row {i}") };
            let mut want = String::new();
            for i in 0..100 {
                if i > 0 {
                    want += if i % 25 == 0 { "\n\n" } else { "\n" };
                }
                want += &row(i);
                if i % 25 == 24 {
                    want += &format!("\n\ncard {i}");
                }
            }
            a.ok(&["goto", &format!("{}{path}", site.base)]);
            assert_eq!(a.text(&["text"]), want, "[{engine}] {path}");
        }
    }
}

/// `text` calls the reader it left in the document by name after the first
/// call there, and sends it again where the page replaced or removed it,
/// or the document is a new one.
#[test]
fn text_reads_the_same_when_the_page_replaces_its_reader() {
    let Some(site) = edge_site() else { return };
    for (engine, bin) in engines() {
        let a = Agent::new("textkept", engine, bin);
        a.ok(&["goto", &format!("{}/shadow-rows", site.base)]);
        let want = a.text(&["text"]);
        assert!(want.starts_with("row 0\nrow 1\n") && want.contains("card 99"), "[{engine}] {want}");
        assert_eq!(a.text(&["text"]), want, "[{engine}] the kept reader");
        a.ok(&["eval", "window.__nvText = () => 'not the text'; 0"]);
        assert_eq!(a.text(&["text"]), want, "[{engine}] a replaced reader");
        assert_eq!(a.text(&["text"]), want, "[{engine}] a replaced reader, again");
        a.ok(&["goto", &format!("{}/form", site.base)]);
        let list = a.text(&["text", "--selector", "ul"]);
        assert!(list.contains("one") && list.contains("three"), "[{engine}] {list}");
        assert_eq!(a.text(&["text", "--selector", "ul"]), list, "[{engine}] the kept reader, an element");
        a.ok(&["eval", "delete window.__nvText; 0"]);
        assert_eq!(a.text(&["text", "--selector", "ul"]), list, "[{engine}] a removed reader, an element");
        assert!(a.text(&["text"]).contains("three"), "[{engine}]");
    }
}

/// A navigation the browser refuses names that browser: Lightpanda said
/// "Chrome refuses to open that port".
#[test]
fn a_refused_port_names_the_engine_that_refused() {
    for (engine, bin) in engines() {
        let a = Agent::new("port", engine, bin);
        let e = a.err(&["goto", "http://127.0.0.1:9/"]);
        assert!(e.contains("ERR_UNSAFE_PORT"), "[{engine}] {e}");
        // On a Chrome leg the binary may be Edge or Chromium: named as such.
        let name = match engine {
            "lightpanda" => "Lightpanda",
            _ => navigera::browser::resolve_executable_for(None, true)
                .map_or("Chrome", |exe| navigera::cdp::chromium_name(&exe)),
        };
        assert!(e.contains(&format!("{name} refuses to open that port")), "[{engine}] {e}");
        if engine == "lightpanda" {
            assert!(!e.contains("Chrome"), "[{engine}] {e}");
        }
    }
}

#[test]
fn locators_reads_states_and_keys() {
    let Some(site) = edge_site() else { return };
    for (engine, bin) in engines() {
        let a = Agent::new("el", engine, bin);
        a.ok(&["goto", &format!("{}/form", site.base)]);
        a.ok(&["fill", "--label", "Email address", "a@b.c"]);
        assert_eq!(a.ok(&["get", "value", "--placeholder", "you@example.com"]), "a@b.c", "[{engine}]");
        a.ok(&["click", "--role", "button", "--name", "Save"]);
        assert_eq!(a.ok(&["get", "text", "#out"]), "saved", "[{engine}]");
        a.ok(&["click", "--role", "button", "--name", "cancel"]);
        assert_eq!(a.ok(&["get", "text", "#out"]), "cancel", "[{engine}] names match case-insensitively");
        a.ok(&["click", "--testid", "save-btn"]);
        assert_eq!(a.ok(&["get", "text", "--role", "listitem", "--nth", "-1"]), "three", "[{engine}]");
        assert_eq!(a.ok(&["get", "count", "li"]), 3);
        // An element's text reads as the page shows it: a list as lines
        // (Lightpanda has no layout, so it reads as textContent there).
        let list = a.ok(&["text", "--selector", "ul"]);
        if engine == "chrome" {
            assert_eq!(list, "one\ntwo\nthree", "[{engine}]");
        } else {
            assert!(list.as_str().is_some_and(|t| t.contains("one") && t.contains("three")), "[{engine}] {list}");
        }
        assert_eq!(a.ok(&["get", "attr", "title", "--role", "link"]), "Go");
        assert_eq!(a.ok(&["get", "style", "color", "--role", "link"]), "rgb(255, 0, 0)");
        assert_eq!(a.ok(&["is", "visible", "#hide"]), false);
        assert_eq!(a.ok(&["is", "hidden", "#hide"]), true);
        assert_eq!(a.ok(&["is", "visible", "#nope", "--timeout-ms", "100"]), false);
        assert_eq!(a.ok(&["is", "disabled", "#off"]), true);
        assert_eq!(a.ok(&["is", "editable", "#ro"]), false);

        let r = a.ok(&["check", "--label", "I accept the terms"]);
        assert_eq!((r["checked"].as_bool(), r["changed"].as_bool()), (Some(true), Some(true)), "[{engine}] {r}");
        assert_eq!(a.ok(&["check", "--label", "I accept the terms"])["changed"], false, "[{engine}] already checked");
        a.ok(&["uncheck", "#news"]);
        assert_eq!(a.ok(&["is", "checked", "#news"]), false);

        a.ok(&["dblclick", "#dbl"]);
        assert_eq!(a.ok(&["get", "text", "#dbl"]), "double true", "[{engine}] a trusted double click");

        a.ok(&["focus", "#em"]);
        assert_eq!(a.ok(&["is", "focused", "#em"]), true);
        a.ok(&["keydown", "Shift"]);
        a.ok(&["press", "a"]);
        a.ok(&["keyup", "Shift"]);
        // As on a keyboard: Shift's own `keydown` has Shift down already.
        assert_eq!(a.ok(&["get", "text", "#keys"]), "d:Shift(shift) d:A(shift) u:A u:Shift", "[{engine}]");
        a.ok(&["insert-text", "!", "--selector", "#em"]);
        assert_eq!(a.ok(&["get", "value", "#em"]), "a@b.cA!", "[{engine}]");
        a.ok(&["wait", "--idle"]);
    }
}

/// `route --modify` changes a real response; `network --har` records the
/// bodies and `route --har` replays them with the site gone. Chrome only:
/// Lightpanda has no response-stage interception.
#[test]
fn har_replay_and_modified_responses() {
    let Some(site) = edge_site() else { return };
    let base = site.base.clone();
    let Some((engine, bin)) = engines().into_iter().find(|(e, _)| *e == "chrome") else { return };
    {
        let a = Agent::new("har", engine, bin);
        a.ok(&["route", "*/api/echo*", "--modify", "--replace", "widget", "gadget", "--set-header", "X-Seen: 1"]);
        a.ok(&["goto", &format!("{base}/console")]);
        a.ok(&["wait", "--js", "document.title.includes('gadget')"]);
        assert!(
            a.text(&["route"]).contains("*/api/echo* -> modify (1 headers, 1 replacements) (1 hits)"),
            "[{engine}]"
        );
        a.ok(&["unroute"]);
        assert!(a.err(&["route", "*/x", "--set-header", "A: b"]).contains("go with --modify"), "[{engine}]");

        a.ok(&["network", "--clear"]);
        a.ok(&["goto", &format!("{base}/console")]);
        a.ok(&["wait", "--js", "document.title.includes('widget')"]);
        let har = std::env::temp_dir().join(format!("nv-replay-{engine}-{}.har", std::process::id()));
        a.ok(&["network", "--har", har.to_str().unwrap()]);
        let recorded: Value = serde_json::from_slice(&std::fs::read(&har).unwrap()).unwrap();
        let echo = recorded["log"]["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["request"]["url"].as_str().unwrap_or("").contains("/api/echo"))
            .unwrap_or_else(|| panic!("[{engine}] {recorded}"));
        assert!(echo["response"]["content"]["text"].as_str().unwrap_or("").contains("widget"), "[{engine}] {echo}");

        // A hop that redirected has no body of its own: the browser keeps
        // the last hop's under the request's id.
        a.ok(&["network", "--clear"]);
        a.ok(&["eval", "fetch('/api/sign-in', { method: 'POST', body: 'x' }).then((r) => r.text())"]);
        a.ok(&["wait", "--idle"]);
        let list = a.text(&["network", "--filter", "/api/"]);
        let hop = list
            .lines()
            .find(|l| l.contains(" POST 303 "))
            .and_then(|l| l.split_whitespace().next())
            .map(|n| n.trim_start_matches('#').to_string())
            .unwrap_or_else(|| panic!("[{engine}] {list}"));
        let shown = a.ok(&["network", &hop]);
        assert!(shown["body"].as_str().unwrap_or("").contains("redirected"), "[{engine}] {shown}");
        let hops = std::env::temp_dir().join(format!("nv-hops-{engine}-{}.har", std::process::id()));
        a.ok(&["network", "--filter", "/api/", "--har", hops.to_str().unwrap()]);
        let recorded: Value = serde_json::from_slice(&std::fs::read(&hops).unwrap()).unwrap();
        let _ = std::fs::remove_file(&hops);
        let bodies: Vec<(u64, bool)> = recorded["log"]["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| {
                let text = e["response"]["content"]["text"].as_str();
                (e["response"]["status"].as_u64().unwrap_or(0), text.is_some_and(|t| t.contains("fresh")))
            })
            .collect();
        assert_eq!(bodies, [(303, false), (200, true)], "[{engine}] {recorded}");

        drop(site);
        a.ok(&["route", "--har", har.to_str().unwrap()]);
        a.ok(&["goto", &format!("{base}/console")]);
        a.ok(&["wait", "--js", "document.title.includes('widget')"]);
        let routes = a.text(&["route"]);
        assert!(routes.starts_with("* -> har (") && !routes.contains(" 0 replayed"), "[{engine}] {routes}");
        a.ok(&["unroute"]);
        // Not in the HAR: aborted by default.
        a.ok(&["route", "--har", har.to_str().unwrap()]);
        let r = a.run(&["goto", &format!("{base}/nowhere")]);
        assert!(r.to_string().contains("BLOCKED_BY_CLIENT") || r["ok"] == false, "[{engine}] {r}");
    }
}

/// `batch`: a form flow in one call; a failing step stops the rest (or not,
/// with --keep-going); a bad line runs nothing.
#[test]
fn a_batch_runs_steps_in_one_call() {
    let Some(site) = edge_site() else { return };
    let base = &site.base;
    for (engine, bin) in engines() {
        let a = Agent::new("batch", engine, bin);
        let dir = std::env::temp_dir();
        let file = |name: &str, text: String| {
            let path = dir.join(format!("nv-batch-{name}-{engine}-{}.txt", std::process::id()));
            std::fs::write(&path, text).unwrap();
            path.display().to_string()
        };
        let flow = file(
            "flow",
            format!(
                "# the form, start to end\ngoto {base}/form\nfill --label 'Email address' a@b.c\n\
                 check --label 'I accept the terms'\nclick --testid save-btn\ntext --selector '#out'\n"
            ),
        );
        let r = a.response(&["batch", &flow]);
        assert_eq!((r["result"]["steps"].as_u64(), r["result"]["ran"].as_u64()), (Some(5), Some(5)), "[{engine}] {r}");
        let results = r["result"]["results"].as_array().unwrap();
        assert_eq!(results.last().unwrap()["result"], "saved", "[{engine}] {r}");
        assert!(r["result"]["state"]["url"].as_str().unwrap().ends_with("/form"), "[{engine}] {r}");
        assert_eq!(a.ok(&["eval", "document.querySelector('[placeholder]').value"]), "a@b.c", "[{engine}]");

        let bad = file("bad", format!("goto {base}/form\nclick --text Nowhere --timeout-ms 300\neval '1 + 1'\n"));
        let r = a.run(&["batch", &bad]);
        assert_eq!((r["ok"].as_bool(), r["result"]["ran"].as_u64()), (Some(false), Some(2)), "[{engine}] {r}");
        assert!(r["error"].as_str().unwrap().starts_with("step 2 (line 2: click --text Nowhere"), "[{engine}] {r}");
        let r = a.run(&["batch", &bad, "--keep-going"]);
        assert_eq!(r["result"]["ran"], 3, "[{engine}] {r}");
        assert_eq!(r["result"]["results"][0]["result"], 2, "[{engine}] {r}");

        let typo = file("typo", format!("goto {base}/console\nclik --text Save\n"));
        let r = a.run(&["batch", &typo]);
        assert!(r["ok"] == false && r["error"].as_str().unwrap().contains("nothing ran"), "[{engine}] {r}");
        assert!(
            a.ok(&["url"])["url"].as_str().unwrap_or_default().ends_with("/form"),
            "[{engine}] the bad file ran nothing"
        );
    }
}

/// The default output (compact): an action that left the page as it was
/// prints `ok`, one that moved it only what changed (after a look, the
/// changed lines of the tree), in a batch too; reads print their value
/// (`text` without the page's scripts); errors as `--raw`. `--output json`
/// gives the full line.
#[test]
fn compact_output_says_only_what_changed() {
    let Some(site) = edge_site() else { return };
    let base = &site.base;
    for (engine, bin) in engines() {
        let a = Agent::new("compact", engine, bin.clone());
        let compact = |args: &[&str]| {
            let mut cmd = Command::new(tool_exe());
            // No flag and no NAVIGERA_OUTPUT: the default.
            cmd.env_remove("NAVIGERA_OUTPUT");
            cmd.args(["--session", &a.session, "--engine", engine]);
            if let Some(bin) = &bin {
                cmd.arg("--chromium").arg(bin);
            }
            let out = cmd.args(args).stdin(Stdio::null()).output().expect("run navigera");
            (
                out.status.success(),
                String::from_utf8_lossy(&out.stdout).trim().to_string(),
                String::from_utf8_lossy(&out.stderr).to_string(),
            )
        };
        let (ok, out, _) = compact(&["goto", &format!("{base}/form")]);
        // It opened where it was sent: the title says so.
        assert_eq!((ok, out.as_str()), (true, r#"{"title":"form"}"#), "[{engine}]");
        assert_eq!(compact(&["fill", "--label", "Email address", "a@b.c"]).1, "ok", "[{engine}]");
        // `url` asks where the page is, and says it though nothing moved.
        for ask in [&["url"][..], &["get", "url"]] {
            assert_eq!(compact(ask).1, format!(r#"{{"title":"form","url":"{base}/form"}}"#), "[{engine}] {ask:?}");
        }
        // A box that flipped is what `check` asked for: `ok`; one already
        // checked says so.
        assert_eq!(compact(&["check", "--label", "I accept the terms"]).1, "ok", "[{engine}]");
        assert_eq!(compact(&["check", "--label", "I accept the terms"]).1, r#"{"changed":false}"#, "[{engine}]");
        // After a look, an action says what it changed on the page: the
        // lines of that tree that are new (`+`), gone (`-`) or different (`~`).
        assert!(compact(&["ax"]).0, "[{engine}]");
        let (ok, out, _) = compact(&["click", "--testid", "save-btn"]);
        assert!(ok && out.starts_with("+ ") && out.contains("saved"), "[{engine}] {out}");
        // Again: nothing it could see changed, so `ok`.
        assert_eq!(compact(&["click", "--testid", "save-btn"]).1, "ok", "[{engine}]");
        assert_eq!(compact(&["text", "--selector", "#out"]).1, "saved", "[{engine}]");
        // A check the change shows is not said again as JSON first.
        let (ok, out, _) = compact(&["uncheck", "--label", "I accept the terms"]);
        assert!(ok && !out.starts_with('{') && out.contains("I accept the terms"), "[{engine}] {out}");
        // A batch's actions say what they changed, as each does alone; a
        // step that changed nothing says nothing.
        let batch = |steps: &str| {
            let mut cmd = Command::new(tool_exe());
            cmd.env_remove("NAVIGERA_OUTPUT");
            cmd.args(["--session", &a.session, "batch", "-"]);
            let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().expect("run navigera");
            std::io::Write::write_all(&mut child.stdin.take().unwrap(), steps.as_bytes()).unwrap();
            let out = child.wait_with_output().expect("batch");
            (out.status.success(), String::from_utf8_lossy(&out.stdout).trim().to_string())
        };
        let (ok, out) = batch("fill --label 'Email address' z\nclick --text Cancel\n");
        assert!(ok && out.contains("cancel") && !out.lines().any(|l| l == "ok"), "[{engine}] {out}");
        assert_eq!(batch("fill --label 'Email address' y\n"), (true, "ok".to_string()), "[{engine}]");
        // Actions one after another report once, at the last: what the run
        // changed since the look, not each step's own change.
        assert!(compact(&["ax"]).0, "[{engine}]");
        let (ok, out) = batch("click --testid save-btn\nclick --text Cancel\nclick --testid save-btn\n");
        assert_eq!((ok, out.as_str()), (true, "+ paragraph: saved\n- paragraph: cancel"), "[{engine}]");
        // A change one step made and the next undid is no change.
        assert_eq!(batch("click --text Cancel\nclick --testid save-btn\n"), (true, "ok".to_string()), "[{engine}]");
        // An entry before a click leaves its report to the click, and is not
        // reported as a change itself.
        let (ok, out) = batch("fill --label 'Email address' q@r.s\nclick --text Cancel\n");
        assert_eq!((ok, out.as_str()), (true, "+ paragraph: cancel\n- paragraph: saved"), "[{engine}]");
        // The step that was to report failed: what the ones before it
        // changed is still said.
        let (ok, out) = batch("click --testid save-btn\nclick --text Nowhere --timeout-ms 300\n");
        assert_eq!((ok, out.as_str()), (false, "+ paragraph: saved\n- paragraph: cancel"), "[{engine}]");
        // The same without a session (a browser for the batch alone).
        let mut cmd = Command::new(tool_exe());
        cmd.env_remove("NAVIGERA_OUTPUT").env_remove("NAVIGERA_SESSION").args(["--engine", engine]);
        if let Some(bin) = &bin {
            cmd.arg("--chromium").arg(bin);
        }
        let mut child =
            cmd.args(["batch", "-"]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().expect("run navigera");
        let steps = format!(
            "goto {base}/form\nax\nclick --text Cancel\nclick --testid save-btn\nclick --text Nowhere --timeout-ms 300\n"
        );
        std::io::Write::write_all(&mut child.stdin.take().unwrap(), steps.as_bytes()).unwrap();
        let out = child.wait_with_output().expect("batch");
        let text = String::from_utf8_lossy(&out.stdout);
        let changed: Vec<&str> = text.lines().filter(|l| l.starts_with("+ ")).collect();
        assert!(
            !out.status.success() && changed == ["+ paragraph: saved"] && !text.contains("cancel"),
            "[{engine}] {text}"
        );
        // The page's own script isn't text it shows.
        let (ok, out, _) = compact(&["text", "--selector", "body"]);
        assert!(ok && out.contains("I accept the terms") && !out.contains("addEventListener"), "[{engine}] {out}");
        let (ok, out, err) = compact(&["click", "--text", "Nowhere", "--timeout-ms", "300"]);
        assert!(!ok && out.is_empty() && err.contains("error: click"), "[{engine}] {out} {err}");
        // The full line for programs (this harness runs with NAVIGERA_OUTPUT=json).
        assert_eq!(a.ok(&["fill", "--label", "Email address", "x"])["title"], "form", "[{engine}]");
    }
}

/// WebMCP: the browser navigera starts has it on; a page's tools are listed
/// and called, a tool not marked read-only needs --confirm, and everything
/// says it is the page's. Chrome only (153 and later have WebMCP).
#[test]
fn webmcp_tools_are_listed_and_called() {
    let Some(site) = edge_site() else { return };
    let Some((engine, bin)) = engines().into_iter().find(|(e, _)| *e == "chrome") else { return };
    let a = Agent::new("webmcp", engine, bin);
    a.ok(&["goto", &format!("{}/webmcp", site.base)]);
    let r = a.run(&["webmcp-list"]);
    if r["ok"] == false && r["error"].as_str().unwrap_or_default().contains("has no WebMCP") {
        eprintln!("skipping: {}", r["error"]);
        return;
    }
    let list = a.ok(&["webmcp-list"]);
    assert!(list["untrusted"].as_str().unwrap().starts_with("page-provided"), "{list}");
    let tools = list["tools"].as_array().unwrap();
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    assert_eq!(names, ["add", "read_count"], "{list}");
    assert_eq!((tools[0]["read_only"].as_bool(), tools[1]["read_only"].as_bool()), (Some(false), Some(true)), "{list}");
    assert_eq!(tools[0]["input_schema"]["required"][0], "n", "{list}");

    let r = a.ok(&["webmcp-call", "read_count"]);
    assert_eq!(r["output"]["content"][0]["text"], "0", "{r}");
    let e = a.err(&["webmcp-call", "add", "--params", r#"{"n":5}"#]);
    assert!(e.contains("--confirm"), "{e}");
    assert_eq!(a.ok(&["text", "--selector", "#count"]), "0", "refused means not run");
    let r = a.ok(&["webmcp-call", "add", "--params", r#"{"n":5}"#, "--confirm"]);
    assert_eq!(r["output"]["content"][0]["text"], "5", "{r}");
    assert_eq!(a.ok(&["text", "--selector", "#count"]), "5");
    assert!(a.err(&["webmcp-call", "nope"]).contains("it has: "));
}

/// `cdp`: any command of the protocol on the tab or the browser, its own
/// events caught, the running browser's protocol read (a shared browser
/// runs over a pipe: its executable is started once more with a port),
/// and the few commands that would cut navigera off refused.
#[test]
fn raw_cdp_commands_their_events_and_the_browsers_own_protocol() {
    let Some((engine, bin)) = engines().into_iter().find(|(e, _)| *e == "chrome") else { return };
    let a = Agent::new("rawcdp", engine, bin);
    a.ok(&["goto", "data:text/html,<title>Raw</title><p>x</p>"]);
    let v = a.ok(&["cdp", "--browser", "Browser.getVersion"]);
    assert!(v["result"]["product"].as_str().unwrap_or_default().contains('/'), "{v}");
    let e = a.ok(&["cdp", "Runtime.evaluate", r#"{"expression":"document.title","returnByValue":true}"#]);
    assert_eq!(e["result"]["result"]["value"], "Raw", "{e}");
    let r = a.ok(&["cdp", "Page.reload", "--listen", "Page.*", "--for", "3000"]);
    let names: Vec<&str> = r["events"].as_array().unwrap().iter().filter_map(|ev| ev["method"].as_str()).collect();
    assert!(names.iter().all(|n| n.starts_with("Page.")) && names.contains(&"Page.loadEventFired"), "{r}");
    // The session still works after it: navigera's own watcher saw the reload too.
    assert_eq!(a.ok(&["title"]), "Raw");

    let domains = a.ok(&["cdp", "--list"]);
    assert!(domains["domains"].as_array().unwrap().iter().any(|d| d == "Page"), "{domains}");
    let one = a.ok(&["cdp", "--list", "Page.navigate"]);
    assert_eq!(one["kind"], "command", "{one}");
    assert!(one["parameters"].as_array().unwrap().iter().any(|p| p["name"] == "url"), "{one}");

    // Refused before it reaches the browser. (Chrome's refusals of an
    // unknown command or bad parameters are unit-tested: the CDP check of
    // CI's traced runs fails on any such command sent.)
    assert!(a.err(&["cdp", "Page.disable"]).contains("refused"));
    assert_eq!(a.ok(&["title"]), "Raw", "a refused command leaves the session as it was");
}

/// `screencast`: what the tab showed, frame by frame with times, into a
/// directory with a player; it follows the session to a new tab.
#[test]
fn a_screencast_records_frames_with_times_and_follows_the_session_to_a_new_tab() {
    let Some((engine, bin)) = engines().into_iter().find(|(e, _)| *e == "chrome") else { return };
    let a = Agent::new("screencast", engine, bin);
    let dir = tempfile::tempdir().unwrap();
    let rec = dir.path().join("rec");
    // Each colour stays until it has been drawn, however slow the machine is.
    let page = "data:text/html,<body><button onclick=\"let n = 0; const next = () => { \
        document.body.style.background = 'hsl(' + n * 40 + ',70%,60%)'; if (++n > 5) return done = true; \
        setTimeout(() => requestAnimationFrame(() => requestAnimationFrame(next)), 40) }; next()\">go</button>";
    assert!(a.err(&["screencast", "stop"]).contains("nothing is recording"));
    a.ok(&["goto", page]);
    let r = a.ok(&["screencast", "start", rec.to_str().unwrap(), "--size", "320x240", "--quality", "50"]);
    assert_eq!(r["screencast"], rec.display().to_string(), "{r}");
    assert!(a.err(&["screencast", "start", rec.to_str().unwrap()]).contains("already recording"));
    a.ok(&["click", "--text", "go"]);
    a.ok(&["wait", "--js", "window.done"]);
    a.ok(&["tab-new", page]);
    a.ok(&["click", "--text", "go"]);
    a.ok(&["wait", "--js", "window.done"]);
    let r = a.ok(&["screencast", "stop"]);
    let frames = r["frames"].as_u64().unwrap();
    assert!(frames >= 8, "the colour changes of both tabs: {r}");
    let html = std::fs::read_to_string(rec.join("index.html")).unwrap();
    let list = html.split("\"frames\":").nth(1).unwrap();
    let times: Vec<u64> = list.split("\",").skip(1).map_while(|t| t.split(']').next()?.parse().ok()).collect();
    assert_eq!(times.len() as u64, frames, "{list}");
    assert!(times.windows(2).all(|w| w[0] <= w[1]), "times in order: {times:?}");
    assert!(*times.last().unwrap() <= r["ms"].as_u64().unwrap());
    let first = std::fs::read(rec.join("frame-00001.jpg")).unwrap();
    assert_eq!(&first[..2], &[0xFF, 0xD8], "a JPEG");
    assert!(std::fs::metadata(rec.join(format!("frame-{frames:05}.jpg"))).is_ok());
}

/// The pictures of a recording into `dir` while `during` runs.
fn recorded(a: &Agent, dir: &std::path::Path, during: &[&[&str]]) -> Vec<Vec<u8>> {
    a.ok(&["screencast", "start", dir.to_str().unwrap(), "--size", "320x240"]);
    during.iter().for_each(|args| drop(a.ok(args)));
    let frames = a.ok(&["screencast", "stop"])["frames"].as_u64().unwrap();
    (1..=frames).map(|n| std::fs::read(dir.join(format!("frame-{n:05}.jpg"))).unwrap()).collect()
}

/// A page that each key gives another colour.
const A_KEY_PAINTS: &str = "data:text/html,<body><script>n = 0; onkeydown = () => \
    document.body.style.background = `hsl(${n += 40},70%,60%)`</script>";

/// A recording has what the last command did, also when it stops, or goes on
/// in another tab, right after that command. And it begins with what the tab
/// showed before the first one.
#[test]
fn a_screencast_has_what_the_first_command_found_and_the_last_one_did() {
    let Some((engine, bin)) = engines().into_iter().find(|(e, _)| *e == "chrome") else { return };
    let a = Agent::new("lastframe", engine, bin);
    let dir = tempfile::tempdir().unwrap();
    let record = |name: &str, during: &[&[&str]]| recorded(&a, &dir.path().join(name), during);
    a.ok(&["goto", A_KEY_PAINTS]);
    let mut shown = record("still", &[]);
    assert_eq!(shown.len(), 1, "a still page is one picture");
    for round in 0..6 {
        let tab: &[&[&str]] = &[&["press", "a"], &["tab-new", "data:text/html,<p>other"]];
        let moves = round % 2 == 1;
        let got = record(&format!("rec{round}"), if moves { tab } else { &tab[..1] });
        if moves {
            a.ok(&["tab-close"]);
        }
        let after = record(&format!("still{round}"), &[]);
        assert_eq!(after.len(), 1, "round {round}: a still page is one picture");
        assert_ne!(after, shown, "round {round}: the key changed the page");
        assert_eq!(got[0], shown[0], "round {round}: what the page showed before");
        let did = if moves { got.contains(&after[0]) } else { got.last() == after.last() };
        assert!(did, "round {round}: what the key did isn't in the {} pictures", got.len());
        shown = after;
    }
}

/// So has the recording of a tab that can't be seen, or no longer: another is
/// in front of it, as in a person's browser, or its window is minimized. It is
/// drawn for the recording only.
#[test]
fn a_screencast_has_what_a_hidden_tab_does() {
    let Some((engine, bin)) = engines().into_iter().find(|(e, _)| *e == "chrome") else { return };
    if navigera::browser::resolve_executable_for(None, true).is_some_and(|exe| exe.contains("headless-shell")) {
        return; // It shows every tab.
    }
    let a = Agent::new("hiddencast", engine, bin);
    let dir = tempfile::tempdir().unwrap();
    let raw = |method: &str, params: Value| a.ok(&["cdp", method, &params.to_string(), "--browser"])["result"].clone();
    let hidden_by = |how: &str, method: &str, params: Value| {
        let params = params.to_string();
        let hide = ["cdp", method, &params, "--browser"];
        // The first and the last picture, of as many states of the page.
        let record = |name: &str, states: usize, during: &[&[&str]]| {
            let got = recorded(&a, &dir.path().join(how).join(name), during);
            assert!(got.len() >= states, "{how}, {name}: {states} states, {} pictures", got.len());
            (got[0].clone(), got[got.len() - 1].clone())
        };
        let seen = "new Promise(r => { setTimeout(() => r('no'), 3000); \
            requestAnimationFrame(() => requestAnimationFrame(() => setTimeout(() => r('yes'), 200))) })";
        let before = record("before", 1, &[]);
        let meanwhile = record("meanwhile", 3, &[&hide, &["press", "a"], &["eval", seen], &["press", "a"]]);
        a.ok(&["wait", "--js", "document.hidden"]);
        let between = record("between", 1, &[]);
        let all_along = record("all along", 3, &[&["press", "a"], &["eval", seen], &["press", "a"]]);
        let after = record("after", 1, &[]);
        a.ok(&["wait", "--js", "document.hidden"]);
        assert!(meanwhile.0 == before.1 && meanwhile.1 == between.0, "{how}, meanwhile: from the first to the last");
        assert!(all_along.0 == between.1 && all_along.1 == after.0, "{how}, all along: from the first to the last");
    };
    a.ok(&["goto", A_KEY_PAINTS]);
    let own = a.ok(&["cdp", "Target.getTargetInfo"])["result"]["targetInfo"].clone();
    let behind = json!({ "url": "about:blank", "background": true, "browserContextId": own["browserContextId"] });
    let other = raw("Target.createTarget", behind)["targetId"].clone();
    hidden_by("behind another tab", "Target.activateTarget", json!({ "targetId": other }));
    if cfg!(target_os = "linux") {
        raw("Target.activateTarget", json!({ "targetId": own["targetId"] }));
        a.ok(&["wait", "--js", "!document.hidden"]);
        let window = raw("Browser.getWindowForTarget", json!({ "targetId": own["targetId"] }))["windowId"].clone();
        let bounds = json!({ "windowId": window, "bounds": { "windowState": "minimized" } });
        hidden_by("in a minimized window", "Browser.setWindowBounds", bounds);
    }
}

/// A tab that nobody sees does what one in front does: a hover is as fast,
/// what waits for the page's next frame happens, what a scroll brings into
/// view loads, a transition ends, an element's picture comes; and the page
/// is told nothing of it.
#[test]
fn a_hidden_tab_does_what_one_in_front_does() {
    let Some((engine, bin)) = engines().into_iter().find(|(e, _)| *e == "chrome") else { return };
    if navigera::browser::resolve_executable_for(None, true).is_some_and(|exe| exe.contains("headless-shell")) {
        return; // It shows every tab.
    }
    let a = Agent::new("hiddentab", engine, bin);
    let dir = tempfile::tempdir().unwrap();
    let page = "data:text/html,<style>%23fade{transition:opacity .2s}%23fade.x{opacity:.3}</style>\
        <body style='height:4000px'><a id=menu href=%23m onmouseover=\"over++\">menu</a>\
        <button id=next onclick=\"requestAnimationFrame(() => this.textContent = 'drawn')\">next</button>\
        <button id=fade ontransitionend=\"ended++\" onclick=\"this.classList.toggle('x')\">fade</button>\
        <p id=far style='margin-top:3000px;width:90px;height:40px;background:red'>far</p>\
        <script>over = ended = seen = told = 0; document.addEventListener('visibilitychange', () => told++);\
        new IntersectionObserver(e => seen += e[0].isIntersecting).observe(far)</script>";
    let raw = |method: &str, params: Value| a.ok(&["cdp", method, &params.to_string(), "--browser"])["result"].clone();
    let picture = dir.path().join("far.png");
    let works = |how: &str| {
        a.ok(&["goto", page]);
        // While it loads, Chrome may count it as visible for a moment.
        a.ok(&["wait", "--ms", "100"]);
        assert_eq!(a.ok(&["eval", "told = 0; document.hidden"]), how != "in front", "{how}");
        for round in 1..=3 {
            let started = std::time::Instant::now();
            a.ok(&["hover", "--selector", "#menu"]);
            let hover = started.elapsed();
            assert!(hover < std::time::Duration::from_millis(2500), "{how}, {round}: a hover took {hover:?}");
            assert_eq!(a.ok(&["eval", "over"]), 1, "{how}, {round}: hovered");
            a.ok(&["click", "--selector", "#next"]);
            a.ok(&["wait", "--js", "next.textContent === 'drawn'", "--timeout-ms", "3000"]);
            a.ok(&["click", "--selector", "#fade"]);
            a.ok(&["wait", "--js", &format!("ended >= {round}"), "--timeout-ms", "3000"]);
            a.ok(&["scroll", "--selector", "#far"]);
            a.ok(&["wait", "--js", &format!("seen >= {round}"), "--timeout-ms", "3000"]);
            a.ok(&["screenshot", "--selector", "#far", "--timeout-ms", "8000", picture.to_str().unwrap()]);
            let size = a.ok(&["eval", "innerWidth > 400 && innerHeight > 300"]).clone();
            assert_eq!(size, true, "{how}, {round}: the page keeps its size");
            a.ok(&["scroll", "--to", "top"]);
            a.ok(&["eval", "next.textContent = 'next'"]);
            a.ok(&["mouse", "move", "300", "200"]);
            a.ok(&["eval", "over = 0"]);
        }
        assert_eq!(a.ok(&["eval", "told"]), 0, "{how}: the page is told nothing");
        assert_eq!(a.ok(&["eval", "document.hidden"]), how != "in front", "{how}, after it");
    };
    works("in front");
    let own = a.ok(&["cdp", "Target.getTargetInfo"])["result"]["targetInfo"].clone();
    let behind = json!({ "url": "about:blank", "background": true, "browserContextId": own["browserContextId"] });
    let other = raw("Target.createTarget", behind)["targetId"].clone();
    raw("Target.activateTarget", json!({ "targetId": other }));
    // The first command there, and a quick one, is followed by a frame too.
    std::thread::sleep(std::time::Duration::from_millis(300));
    a.ok(&["scroll", "--selector", "#far"]);
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert_eq!(
        a.ok(&["eval", "[document.hidden, seen > 3]"]),
        json!([true, true]),
        "what the first scroll brought into view"
    );
    works("behind another tab");
    if cfg!(target_os = "linux") {
        raw("Target.activateTarget", json!({ "targetId": own["targetId"] }));
        a.ok(&["wait", "--js", "!document.hidden"]);
        let window = raw("Browser.getWindowForTarget", json!({ "targetId": own["targetId"] }))["windowId"].clone();
        raw("Browser.setWindowBounds", json!({ "windowId": window, "bounds": { "windowState": "minimized" } }));
        a.ok(&["wait", "--js", "document.hidden"]);
        works("in a minimized window");
    }
}

/// A viewport set, and set back, in a tab that nobody sees: the page has it
/// at once, and an element's picture in between leaves it as it is.
#[test]
fn a_hidden_tab_takes_a_viewport_and_gives_it_back() {
    let Some((engine, bin)) = engines().into_iter().find(|(e, _)| *e == "chrome") else { return };
    if navigera::browser::resolve_executable_for(None, true).is_some_and(|exe| exe.contains("headless-shell")) {
        return; // It shows every tab.
    }
    let a = Agent::new("hiddenview", engine, bin);
    let dir = tempfile::tempdir().unwrap();
    let picture = dir.path().join("b.png");
    a.ok(&[
        "goto",
        "data:text/html,<body style='height:3000px'><button id=b onclick=\"this.textContent += 'x'\">go</button>",
    ]);
    let own = a.ok(&["cdp", "Target.getTargetInfo"])["result"]["targetInfo"].clone();
    let raw = |method: &str, params: Value| a.ok(&["cdp", method, &params.to_string(), "--browser"])["result"].clone();
    let behind = json!({ "url": "about:blank", "background": true, "browserContextId": own["browserContextId"] });
    let other = raw("Target.createTarget", behind)["targetId"].clone();
    raw("Target.activateTarget", json!({ "targetId": other }));
    a.ok(&["wait", "--js", "document.hidden"]);
    let size = "innerWidth + 'x' + innerHeight";
    let before = a.ok(&["eval", size]).as_str().unwrap().to_string();
    let is = |wanted: &str| a.ok(&["wait", "--js", &format!("{size} === '{wanted}'"), "--timeout-ms", "3000"]);
    let element = || a.ok(&["screenshot", "--selector", "#b", "--timeout-ms", "8000", picture.to_str().unwrap()]);
    for _ in 0..4 {
        a.ok(&["click", "--selector", "#b"]);
        a.ok(&["set", "viewport", "800x600"]);
        is("800x600");
        a.ok(&["click", "--selector", "#b"]);
        element();
        is("800x600");
        a.ok(&["set", "viewport", "off"]);
        is(&before);
        element();
        is(&before);
    }
}

/// `clock`: a page's dates and timers at the test's command, in later
/// documents too, while navigera's own waits keep real time.
#[test]
fn the_clock_starts_paused_runs_forward_and_carries_into_new_documents() {
    let Some((engine, bin)) = engines().into_iter().find(|(e, _)| *e == "chrome") else { return };
    let a = Agent::new("clock", engine, bin);
    let page = "data:text/html,<p id=now></p><p id=ticks>0</p><p id=later>waiting</p>\
        <button id=b onclick=\"setTimeout(() => later.textContent = 'clicked', 1000)\">go</button>\
        <script>const show = () => now.textContent = new Date().toISOString(); show(); let n = 0;\
        setInterval(() => { ticks.textContent = ++n; show(); }, 1000);\
        setTimeout(() => later.textContent = 'five minutes', 300000);</script>";
    assert!(a.err(&["clock", "run-for", "1s"]).contains("clock install"), "no clock yet");
    let r = a.ok(&["clock", "install", "--time", "2024-02-02T08:00:00Z", "--paused"]);
    assert_eq!(r["time"], "2024-02-02T08:00:00.000Z", "{r}");
    a.ok(&["goto", page]);
    assert_eq!(
        a.text(&["text", "--selector", "#now"]),
        "2024-02-02T08:00:00.000Z",
        "the page starts at the clock's time"
    );
    // Paused: a second of real time changes nothing; navigera's own wait still ends.
    a.ok(&["wait", "--ms", "1100"]);
    assert_eq!(a.text(&["text", "--selector", "#ticks"]), "0");
    let r = a.ok(&["clock", "run-for", "3s"]);
    assert_eq!((r["fired"].as_u64(), r["time"].as_str()), (Some(3), Some("2024-02-02T08:00:03.000Z")), "{r}");
    assert_eq!(a.text(&["text", "--selector", "#ticks"]), "3");
    assert_eq!(a.text(&["text", "--selector", "#now"]), "2024-02-02T08:00:03.000Z");
    a.ok(&["clock", "run-for", "05:00"]);
    assert_eq!(a.text(&["text", "--selector", "#later"]), "five minutes");
    assert_eq!(a.text(&["text", "--selector", "#ticks"]), "303", "an interval fires as often as it comes");
    // A click whose effect waits for a timer: the click returns, the timer waits for the clock.
    a.ok(&["click", "--selector", "#b"]);
    assert_eq!(a.text(&["text", "--selector", "#later"]), "five minutes");
    let r = a.ok(&["clock", "fast-forward", "10s"]);
    assert_eq!(r["fired"], 2, "each timer that came due fires once: {r}");
    assert_eq!(a.text(&["text", "--selector", "#later"]), "clicked");
    // eval is the page's code: it reads the page's clock.
    a.ok(&["clock", "set", "2030-01-01T00:00:00Z"]);
    assert_eq!(a.ok(&["eval", "new Date().getUTCFullYear()"]), 2030);
    assert_eq!(a.ok(&["eval", "Date.now()"]), 1_893_456_000_000u64);
    // A new document goes on from there, and a resumed clock flows.
    a.ok(&["clock", "resume"]);
    a.ok(&["goto", page]);
    let now = a.text(&["text", "--selector", "#now"]);
    assert!(now.starts_with("2030-01-01T00:00:0"), "{now}");
    let r = a.ok(&["clock", "pause-at", "2030-01-01T01:00:00Z"]);
    assert_eq!((r["paused"].as_bool(), r["time"].as_str()), (Some(true), Some("2030-01-01T01:00:00.000Z")), "{r}");
    a.ok(&["clock", "uninstall"]);
    a.ok(&["goto", page]);
    let year = a.ok(&["eval", "new Date().getUTCFullYear()"]).as_u64().unwrap();
    assert!(year >= 2026, "real time again: {year}");
}

/// A small page's tree reads as Chrome's own tree does, refs aside: from
/// the DOM snapshot where that prints the same, from Chrome's tree where
/// it would not (a canvas's fallback content, Chrome's JSON viewer).
#[test]
fn a_small_page_reads_as_chromes_tree_does() {
    if navigera::browser::resolve_executable_for(None, true).is_none() {
        return;
    }
    let pages = [
        "data:text/html,<title>a</title><h1>Hi</h1><p>Hello <a href=%23x>there</a></p><button>Go</button><input placeholder=name>",
        "data:text/html,<title>c</title><canvas width=50 height=50>fallback <button>Draw</button></canvas><canvas role=img aria-label=chart></canvas>",
        "data:application/json,{\"name\":\"navigera\",\"items\":[1,2,3]}",
    ];
    let a = Agent::new("small-tree", "chrome", None);
    let chrome = Agent::with_env("small-tree-chrome", "chrome", None, &[("NAVIGERA_AX_SOURCE", "chrome")]);
    let refs = |t: &str| {
        let mut out = String::new();
        for (k, part) in t.split("[ref=").enumerate() {
            out.push_str(if k == 0 { part } else { part.split_once(']').map_or(part, |(_, rest)| rest) });
        }
        out
    };
    for page in pages {
        a.ok(&["goto", page]);
        chrome.ok(&["goto", page]);
        let (mine, theirs) = (a.text(&["ax"]), chrome.text(&["ax"]));
        assert_eq!(refs(&mine), refs(&theirs), "{page}");
    }
    // Both kept what only Chrome's tree holds.
    a.ok(&["goto", pages[1]]);
    assert!(a.text(&["ax"]).contains("fallback"));
    a.ok(&["goto", pages[2]]);
    assert!(a.text(&["ax"]).contains("Pretty-print"));
}

/// An `ax` again on a large page nothing changed is patched, not captured
/// whole, where the page has buttons Chrome counts clickable by their kind
/// (a form's submit and reset buttons, one outside naming its form), not
/// by a listener: the snapshot's mark on them is no listener taken off.
/// Read as an agent reads (compact output), where the journal is kept.
#[test]
fn an_unchanged_page_with_form_buttons_is_read_again_patched() {
    if navigera::browser::resolve_executable_for(None, true).is_none() {
        return;
    }
    let trace = std::env::temp_dir().join(format!("nv-cmd-buttons-{}.jsonl", std::process::id()));
    let _ = std::fs::remove_file(&trace);
    let a = Agent::with_env("buttons", "chrome", None, &[("NAVIGERA_CDP_TRACE", trace.to_str().unwrap())]);
    let page = "data:text/html,<form id=f><input id=q><button>Go</button><button type=submit>Send</button>\
                <button type=reset>Clear</button><button type=button>Plain</button></form>\
                <button type=submit form=f>Outside</button><div id=list></div>\
                <script>for(let i=0;i<3000;i++){const p=document.createElement('p');p.textContent='row '+i;list.append(p)}</script>";
    a.ok(&["goto", page]);
    let captures = || {
        std::fs::read_to_string(&trace)
            .unwrap_or_default()
            .lines()
            .filter(|l| l.contains("\"DOMSnapshot.captureSnapshot\""))
            .count()
    };
    // As an agent reads it (compact output: the change journal kept).
    let ax = || {
        let out = a.command().env_remove("NAVIGERA_OUTPUT").arg("ax").stdin(Stdio::null()).output().unwrap();
        String::from_utf8_lossy(&out.stdout).to_string()
    };
    // The first read captures the page and arms the journal; the next
    // may capture again (the journal had not rested); from then on, reads
    // are patched.
    let first = ax();
    assert!(first.contains("row ") && first.contains("Outside"), "{first}");
    assert_eq!(ax(), first);
    let settled = captures();
    for _ in 0..3 {
        assert_eq!(ax(), first);
    }
    assert_eq!(captures(), settled, "an unchanged page read again captured whole:\n{}", a.log_tail());
    drop(a);
    let _ = std::fs::remove_file(&trace);
}

/// Without a session a command that needs an open page is refused before a
/// browser starts, and told how to keep one; `goto` and `eval` work alone.
#[test]
fn a_command_that_needs_a_page_asks_for_a_session() {
    let run = |args: &[&str], browser: Option<&str>| {
        let mut cmd = Command::new(tool_exe());
        cmd.env_remove("NAVIGERA_OUTPUT").env_remove("NAVIGERA_SESSION");
        if let Some(path) = browser {
            cmd.args(["--chromium", path]);
        }
        let out = cmd.args(args).stdin(Stdio::null()).output().expect("run navigera");
        let text = |b: &[u8]| String::from_utf8_lossy(b).trim().to_string();
        (out.status.code(), text(&out.stdout), text(&out.stderr))
    };
    // A browser that isn't there: a launch would fail with another message.
    let none = Some("no-such-browser");
    for args in [
        &["fill", "--label", "Email", "a@b.c"][..],
        &["click", "--text", "Sign up"],
        &["check", "--label", "News"],
        &["ax"],
        &["text"],
        &["text", "--grep", "thanks"],
        &["title"],
        &["screenshot"],
        &["wait", "--text", "Thanks"],
        &["cookies"],
        &["set", "viewport", "800", "600"],
        &["quit"],
    ] {
        let (code, out, err) = run(args, none);
        assert_eq!((code, out.as_str()), (Some(2), ""), "{args:?}: {err}");
        assert!(
            err.starts_with("error: this needs a session") && err.contains("navigera -s me start"),
            "{args:?}: {err}"
        );
    }
    let (code, _, err) = run(&["goto", "about:blank"], none);
    assert!(code == Some(1) && !err.contains("needs a session"), "{err}");
    let chrome = engines().into_iter().find(|(engine, _)| *engine == "chrome").expect("chrome").1;
    let chrome = chrome.as_ref().map(|p| p.to_str().expect("a UTF-8 path"));
    assert_eq!(run(&["eval", "1 + 1"], chrome).1, "2");
    let (code, out, err) = run(&["goto", "data:text/html,<title>Shop</title>"], chrome);
    assert_eq!((code, out.as_str()), (Some(0), "{\"title\":\"Shop\"}"), "{err}");
}
