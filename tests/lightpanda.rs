//! The Lightpanda engine (`--engine lightpanda`) end to end: the Acme Supply
//! flows that differ from Chrome under the hood (dialogs answered from an
//! armed response, popups that are frames rather than targets, iframes and
//! stylesheets that `serve` only loads on request, a hit test that can't see
//! into shadow roots, accessibility names computed from content) and a
//! navigation that must wait for a slow server and the page's scripts.
//!
//! Runs when `$LIGHTPANDA_BIN` or `lightpanda` on PATH is found; with
//! `NAVIGERA_REQUIRE_LIGHTPANDA=1` (CI) a missing binary is a failure.

use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

use serde_json::Value;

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

fn lightpanda() -> Option<PathBuf> {
    let found = std::env::var_os("LIGHTPANDA_BIN").map(PathBuf::from).filter(|p| p.is_file()).or_else(|| {
        std::env::split_paths(&std::env::var_os("PATH")?)
            .map(|d| d.join(if cfg!(windows) { "lightpanda.exe" } else { "lightpanda" }))
            .find(|p| p.is_file())
    });
    assert!(
        found.is_some() || std::env::var_os("NAVIGERA_REQUIRE_LIGHTPANDA").is_none(),
        "NAVIGERA_REQUIRE_LIGHTPANDA is set but no lightpanda binary was found"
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

/// Start a fixture server (`args` pick a free port) and read its base URL.
fn start_site(script: &str, args: &[&str]) -> Option<Site> {
    let script = format!("{}/{script}", env!("CARGO_MANIFEST_DIR"));
    let mut child =
        Command::new(python()).arg(&script).args(args).stdout(Stdio::piped()).stderr(Stdio::inherit()).spawn().ok()?;
    let mut line = String::new();
    BufReader::new(child.stdout.take()?).read_line(&mut line).ok()?;
    let base = line.split_whitespace().nth(1);
    assert!(base.is_some() || std::env::var_os("NAVIGERA_REQUIRE_LIGHTPANDA").is_none(), "{script} did not start");
    Some(Site { child, base: base?.to_string() })
}

/// One named Lightpanda session, driven one CLI call per step like an agent.
struct Agent {
    session: String,
    bin: PathBuf,
}

impl Agent {
    fn new(name: &str, bin: PathBuf) -> Self {
        Self::started_by(Command::new(tool_exe()), name, bin)
    }

    /// [`Agent::new`], with `navigera` the command that runs navigera.
    fn started_by(navigera: Command, name: &str, bin: PathBuf) -> Self {
        let session =
            std::env::temp_dir().join(format!("nv-lp-{name}-{}.sock", std::process::id())).display().to_string();
        let agent = Agent { session, bin };
        let r = agent.run_by(navigera, &["start", "--idle-timeout-s", "300"]);
        assert_eq!(r["ok"], true, "start failed: {r}");
        agent
    }

    fn run(&self, args: &[&str]) -> Value {
        self.run_by(Command::new(tool_exe()), args)
    }

    fn run_by(&self, mut navigera: Command, args: &[&str]) -> Value {
        let out = navigera
            .args(["--session", &self.session, "--engine", "lightpanda", "--chromium"])
            .arg(&self.bin)
            .args(args)
            // `serve` is headless: no X server, no xvfb-run.
            .env_remove("DISPLAY")
            .stdin(Stdio::null())
            .output()
            .expect("run navigera");
        let text = String::from_utf8_lossy(&out.stdout);
        serde_json::from_str(text.trim()).unwrap_or_else(|_| {
            panic!(
                "stdout must be one JSON object for {args:?}: {text}\nstderr: {}",
                String::from_utf8_lossy(&out.stderr)
            )
        })
    }

    /// The whole response of a step that must succeed.
    fn ok_response(&self, args: &[&str]) -> Value {
        let r = self.run(args);
        assert_eq!(r["ok"], true, "{args:?} failed: {r}");
        r
    }

    fn ok(&self, args: &[&str]) -> Value {
        self.ok_response(args)["result"].clone()
    }

    fn ax(&self, extra: &[&str]) -> String {
        let mut args = vec!["ax"];
        args.extend_from_slice(extra);
        self.ok(&args).as_str().expect("ax returns text").to_string()
    }
}

impl Drop for Agent {
    fn drop(&mut self) {
        let _ = Command::new(tool_exe()).args(["--session", &self.session, "quit"]).stdin(Stdio::null()).output();
    }
}

fn server_state(base: &str) -> Value {
    use std::io::{Read, Write};
    let addr = base.trim_start_matches("http://");
    let mut s = std::net::TcpStream::connect(addr).expect("connect site");
    write!(s, "GET /__state HTTP/1.0\r\nHost: {addr}\r\n\r\n").unwrap();
    let mut body = String::new();
    s.read_to_string(&mut body).unwrap();
    serde_json::from_str(&body[body.find("\r\n\r\n").expect("http body") + 4..]).expect("state json")
}

/// A crash says what Lightpanda printed last. `NAVIGERA_CHROME_LOG` keeps all
/// of it, and nothing stays in the temp directory.
#[cfg(unix)]
#[test]
fn a_crash_of_lightpanda_is_quoted() {
    use std::io::Write as _;
    let Some(bin) = lightpanda() else { return };
    let temp = tempfile::tempdir().unwrap();
    let log = tempfile::NamedTempFile::new().unwrap();
    let mut serve = Command::new(tool_exe())
        .args(["serve", "--engine", "lightpanda", "--chromium"])
        .arg(&bin)
        .env("TMPDIR", temp.path())
        .env("NAVIGERA_PROFILE_DIR", temp.path())
        .env("NAVIGERA_CHROME_LOG", log.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut answers = BufReader::new(serve.stdout.take().unwrap());
    let mut ask = |serve: &mut Child| {
        writeln!(serve.stdin.as_mut().unwrap(), r#"{{"id":1,"op":"eval","expression":"document.title"}}"#).unwrap();
        let mut answer = String::new();
        answers.read_line(&mut answer).unwrap();
        answer
    };
    ask(&mut serve);
    let ps = Command::new("ps").args(["-A", "-o", "pid=,ppid="]).output().expect("run ps");
    let ps = String::from_utf8(ps.stdout).unwrap();
    let us = serve.id().to_string();
    let engine = ps.lines().map(|l| l.split_whitespace().collect::<Vec<_>>()).find(|p| p[1] == us).unwrap()[0];
    assert!(Command::new("kill").args(["-SEGV", engine]).status().unwrap().success());
    // Where the system writes a core dump, the crash takes some seconds.
    let ended = || {
        let state = Command::new("ps").args(["-o", "stat=", "-p", engine]).output().unwrap().stdout;
        state.is_empty() || state.starts_with(b"Z")
    };
    for _ in 0..300 {
        if ended() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    std::thread::sleep(std::time::Duration::from_millis(300));
    let answer: Value = serde_json::from_str(&ask(&mut serve)).unwrap();
    let error = answer["error"].as_str().unwrap_or_else(|| panic!("{answer}"));
    let said = error.split("its stderr ends with:\n").nth(1).unwrap_or_else(|| panic!("{error}"));
    let last = said.lines().last().unwrap().split(");").next().unwrap();
    let all = std::fs::read_to_string(log.path()).unwrap();
    assert!(!last.is_empty() && all.trim_end().ends_with(last), "{error}\n\nThe log:\n{all}");
    drop(serve.stdin.take());
    serve.wait().unwrap();
    let find = Command::new("find").arg(temp.path()).args(["-mindepth", "1", "!", "-name", "navigera-[0-9]*"]).output();
    assert_eq!(String::from_utf8_lossy(&find.expect("run find").stdout), "", "left behind");
}

/// Lightpanda listens on a port, so it doesn't notice that navigera is gone,
/// as Chrome notices its closed pipe. It ends with it all the same: after
/// Ctrl-C, or an MCP client that ends its server, and on Linux however
/// navigera dies.
#[cfg(unix)]
#[test]
fn lightpanda_ends_with_navigera() {
    use std::io::Write as _;
    let Some(bin) = lightpanda() else { return };
    let ps = |columns: &str| {
        let out = Command::new("ps").args(["-A", "-o", columns]).output().expect("run ps");
        let text = String::from_utf8(out.stdout).unwrap();
        text.lines().map(|l| l.split_whitespace().map(str::to_string).collect::<Vec<_>>()).collect::<Vec<_>>()
    };
    // On Linux the kernel would end it after any signal; elsewhere only the
    // handlers of SIGHUP (1), SIGINT (2) and SIGTERM (15) do.
    let handles = |pid: &str| {
        let Ok(status) = std::fs::read_to_string(format!("/proc/{pid}/status")) else { return true };
        let caught = status.lines().find_map(|l| l.strip_prefix("SigCgt:")).unwrap().trim();
        let mask = 1 << 0 | 1 << 1 | 1 << 14;
        u64::from_str_radix(caught, 16).unwrap() & mask == mask
    };
    let killed_outright = cfg!(target_os = "linux").then_some("KILL");
    for signal in ["INT", "TERM"].into_iter().chain(killed_outright) {
        let mut serve = Command::new(tool_exe())
            .args(["serve", "--engine", "lightpanda", "--chromium"])
            .arg(&bin)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        writeln!(serve.stdin.as_mut().unwrap(), r#"{{"id":1,"op":"url"}}"#).unwrap();
        BufReader::new(serve.stdout.take().unwrap()).read_line(&mut String::new()).unwrap();
        let us = serve.id().to_string();
        let engine: Vec<String> = ps("pid=,ppid=").into_iter().filter(|p| p[1] == us).map(|p| p[0].clone()).collect();
        assert_eq!(engine.len(), 1, "one browser: {engine:?}");
        assert!(handles(&us), "navigera leaves SIGHUP, SIGINT or SIGTERM to the default");
        let send = |signal: &str, pid: &str| Command::new("kill").args([&format!("-{signal}"), pid]).status();
        assert!(send(signal, &us).unwrap().success());
        serve.wait().unwrap();
        let runs = || ps("pid=,stat=").iter().any(|p| p[0] == engine[0] && !p[1].starts_with('Z'));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while runs() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let left = runs();
        let _ = send("KILL", &engine[0]);
        assert!(!left, "SIG{signal} ended navigera and left Lightpanda running");
    }
}

#[test]
fn goto_waits_for_a_slow_server_and_the_load_event() {
    let Some(bin) = lightpanda() else {
        eprintln!("skipping: no lightpanda binary");
        return;
    };
    let Some(site) = start_site("tests/fixtures/edge_site.py", &["0"]) else {
        eprintln!("skipping: python3 not available for the fixture site");
        return;
    };
    let agent = Agent::new("slow", bin);
    // The server answers after 1.5 s; goto used to give up after 500 ms
    // and report success on the old page.
    let started = std::time::Instant::now();
    let state = agent.ok(&["goto", &format!("{}/slow?ms=1500", site.base)]);
    assert!(started.elapsed() >= std::time::Duration::from_millis(1400), "returned before the response");
    assert_eq!(state["title"], "slow", "{state}");
    // Scripts ran before goto returned: the load event has fired.
    let ready = agent.ok(&["eval", "document.readyState"]);
    assert_eq!(ready, "complete");
}

#[test]
fn acme_supply_on_lightpanda() {
    let Some(bin) = lightpanda() else {
        eprintln!("skipping: no lightpanda binary");
        return;
    };
    let Some(site) = start_site("bench/site/server.py", &["--port", "0"]) else {
        eprintln!("skipping: python3 not available for the fixture site");
        return;
    };
    let base = site.base.clone();
    let url = |path: &str| format!("{base}{path}");
    let agent = Agent::new("acme", bin);

    // Orders table: every cell readable (Lightpanda names the table with
    // all of its text and leaves the cells unnamed).
    agent.ok(&["goto", &url("/account")]);
    // Lightpanda says `*****` for every password field; the snapshot says
    // what the field holds, as Chrome's does.
    let login = agent.ax(&[]);
    assert!(login.contains("textbox \"Password\" [required, ref="), "{login}");
    assert!(!login.contains("*****"), "an empty password field reads as filled:\n{login}");
    agent.ok(&["fill", "--selector", "#email", "demo@acme.test"]);
    agent.ok(&["fill", "--selector", "#password", "hunter2"]);
    let login = agent.ax(&[]);
    assert!(login.contains("value=\"•••••••\""), "{login}");
    agent.ok(&["press", "Enter", "--selector", "#password"]);
    agent.ok(&["click", "--text", "Next page"]);
    let table = agent.ax(&["--selector", "table"]);
    assert!(table.contains("- cell: A-1042"), "cells carry their text:\n{table}");
    assert!(table.contains("Awaiting pickup"), "{table}");
    assert!(!table.contains("table \""), "the table is not named with its own text:\n{table}");

    // Docs open in a new tab (target=_blank): one tab here, so the docs
    // load in it and the response says so.
    agent.ok(&["goto", &url("/shop")]);
    let r = agent.ok_response(&["click", "--text", "Docs"]);
    assert!(r["result"]["url"].as_str().unwrap().ends_with("/docs"), "{r}");
    let note = r["notes"][0].as_str().unwrap_or_default();
    assert!(note.contains("/docs") && note.contains("one tab"), "{r}");
    agent.ok(&["click", "--text", "Returns FAQ"]);
    let faq = agent.ax(&["--selector", "#returns-faq"]);
    assert!(faq.contains("37 days"), "{faq}");

    // Shadow-DOM coupon: no hit test inside shadow roots, and no 3 s wait
    // for one either.
    agent.ok(&["goto", &url("/shop?q=brass+sprocket")]);
    agent.ok(&["click", "--text", "Accept all"]);
    agent.ok(&["click", "--text", "Add Brass Sprocket to cart"]);
    agent.ok(&["wait", "--js", "document.querySelector('#cart-count').textContent === '1'"]);
    agent.ok(&["goto", &url("/cart")]);
    // What is inside the shadow root is there once: in its place, or at the
    // end where Lightpanda's tree stops at the root (before 1.0.10).
    let cart = agent.ax(&[]);
    for line in ["- textbox \"Coupon code\"", "- button \"Apply coupon\""] {
        assert_eq!(cart.matches(line).count(), 1, "{line}: {cart}");
    }
    assert!(!agent.ax(&["--selector", "table"]).contains("shadow root"), "a scope leaves it out");
    agent.ok(&["fill", "--text", "Coupon code", "SAVE10"]);
    let started = std::time::Instant::now();
    let r = agent.ok_response(&["click", "--text", "Apply coupon"]);
    assert!(started.elapsed() < std::time::Duration::from_secs(2), "coupon click took {:?}", started.elapsed());
    assert!(r["result"].get("synthetic_click").is_none(), "no overlay warning on lightpanda: {r}");
    agent.ok(&["wait", "--text", "Discount (SAVE10)"]);

    // Checkout: card fields live in an iframe (loaded only with
    // --load-resources iframe); Place order asks confirm(), which must
    // return true for the order to be placed.
    // The button's click handler sets location.href: Lightpanda reports
    // that navigation only after the click's reply, and the click still
    // returns the page it leads to rather than the cart, `loading`.
    let r = agent.ok_response(&["click", "--text", "Proceed to checkout"]);
    assert!(r["result"]["url"].as_str().unwrap().ends_with("/checkout"), "{r}");
    assert!(r["result"].get("loading").is_none(), "{r}");
    agent.ok(&["fill", "--selector", "#name", "Ada Lovelace"]);
    agent.ok(&["select", "--selector", "#country", "Canada"]);
    agent.ok(&["click", "--selector", "input[value=express]"]);
    agent.ok(&["click", "--text", "Continue to payment"]);
    let pay = agent.ax(&[]);
    assert!(pay.contains("Card number"), "the payment iframe is loaded:\n{pay}");
    agent.ok(&[
        "eval",
        "() => { const d = document.querySelector('#payframe').contentDocument; \
         for (const [id, v] of [['card','4242 4242 4242 4242'],['exp','12/30'],['cvc','123']]) \
         { const el = d.getElementById(id); el.value = v; el.dispatchEvent(new Event('input')); } return true; }",
    ]);
    let r = agent.ok_response(&["click", "--text", "Place order"]);
    assert_eq!(r["dialogs"][0]["type"], "confirm", "{r}");
    assert_eq!(r["dialogs"][0]["accepted"], true, "{r}");
    agent.ok(&["wait", "--url", "/orders/"]);
    assert_eq!(server_state(&base)["orders"].as_array().map(Vec::len), Some(1), "one order placed");

    // A dismiss policy reaches the page too, and is reported as such.
    agent.ok(&["dialog", "--dismiss"]);
    let r = agent.ok_response(&["eval", "() => confirm('Really?')"]);
    assert_eq!(r["result"], false, "{r}");
    assert_eq!(r["dialogs"][0]["accepted"], false, "{r}");
    agent.ok(&["dialog", "--accept", "--prompt-text", "Ada"]);
    assert_eq!(agent.ok(&["eval", "() => prompt('Name?')"]), "Ada");

    // A long settings form reads as on Chrome: checkboxes without the
    // default value "on" that looks like a state, a select named by its
    // label alone, one line per table cell.
    agent.ok(&["goto", &url("/preferences")]);
    let prefs = agent.ax(&[]);
    assert!(!prefs.contains("value=\"on\""), "{prefs}");
    assert!(prefs.contains("- combobox \"Currency\" [ref="), "{prefs}");
    assert!(prefs.contains("- cell: checkbox \"Email alerts for Drive\" [checked, ref="), "{prefs}");
    assert!(prefs.lines().count() < 190, "{} lines", prefs.lines().count());
    assert!(prefs.contains("- checkbox \"Price-drop alerts\" [ref="), "{prefs}");
    assert!(prefs.contains("- checkbox \"Weekly newsletter\" [checked, ref="), "{prefs}");
    // A click changes the state the tree shows. Lightpanda's own tree keeps
    // the `checked` attribute the page loaded with, so a ticked box read as
    // unticked and an agent clicked it back.
    agent.ok(&["click", "--text", "Price-drop alerts"]);
    agent.ok(&["click", "--text", "Weekly newsletter"]);
    agent.ok(&["click", "--text", "Compact"]);
    let prefs = agent.ax(&[]);
    assert!(prefs.contains("- checkbox \"Price-drop alerts\" [checked, ref="), "{prefs}");
    assert!(prefs.contains("- checkbox \"Weekly newsletter\" [ref="), "{prefs}");
    assert!(prefs.contains("- radio \"Compact\" [checked, ref="), "{prefs}");
    assert!(prefs.contains("- radio \"Comfortable\" [ref="), "{prefs}");

    // Support form inside an iframe: in the tree, with refs.
    agent.ok(&["goto", &url("/support")]);
    let support = agent.ax(&[]);
    assert!(support.contains("button \"Submit request\" [ref="), "{support}");
}

/// A page whose tree is larger than tungstenite's default 16 MiB frame:
/// Lightpanda starts a navigation that a click's handler asks for only after
/// it has answered the click, and the click still returns the page it leads
/// to. With both programs on one processor core, 7 of 10 clicks returned the
/// page being left.
#[cfg(target_os = "linux")]
#[test]
fn a_click_whose_handler_navigates_returns_the_new_page() {
    let Some(bin) = lightpanda() else {
        eprintln!("skipping: no lightpanda binary");
        return;
    };
    let Some(site) = start_site("tests/fixtures/edge_site.py", &["0"]) else {
        eprintln!("skipping: python3 not available for the fixture site");
        return;
    };
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let cores = status.lines().find_map(|l| l.strip_prefix("Cpus_allowed_list:")).unwrap().trim();
    let mut one_core = Command::new("taskset");
    one_core.args(["-c", cores.split([',', '-']).next().unwrap(), &tool_exe()]);
    let agent = Agent::started_by(one_core, "turn", bin);
    let button = |does: &str| {
        agent.ok(&["goto", &format!("{}/slow?ms=0", site.base)]);
        let add = "const b = document.createElement('button'); b.textContent = 'Go'; document.body.append(b);";
        agent.ok(&["eval", &format!("() => {{ {add} {does} }}")]);
        agent.ok_response(&["click", "--text", "Go"])
    };
    for _ in 0..12 {
        let r = button("b.onclick = () => { location.href = '/slow?ms=1'; };");
        let page = &r["result"];
        assert!(page["url"].as_str().unwrap().ends_with("ms=1") && page.get("loading").is_none(), "{r}");
    }
    // It waits for no timer of a page that has put its own in their place,
    // and is no sooner there either. The text of a bound function and of a
    // proxy says native code too.
    for own in ["() => 1", "(() => 1).bind(null)", "new Proxy(setTimeout, { apply: () => 1 })"] {
        for does in ["", "b.onclick = () => { location.href = '/slow?ms=1'; };"] {
            let r = button(&format!("window.setTimeout = {own}; {does}"));
            let (page, left) = (&r["result"], if does.is_empty() { "ms=0" } else { "ms=1" });
            assert!(page["url"].as_str().unwrap().ends_with(left) && page.get("loading").is_none(), "{own}: {r}");
            assert!(r["elapsed_ms"].as_f64().unwrap() < 400.0, "{own}: {r}");
        }
    }
}

/// Lightpanda never reports that a drag began. It isn't waited for: with the
/// eight moves and the five before them that took over 5 s.
#[test]
fn a_drag_of_a_draggable_element_waits_for_no_report() {
    let Some(bin) = lightpanda() else {
        eprintln!("skipping: no lightpanda binary");
        return;
    };
    let Some(site) = start_site("tests/fixtures/interactions_site.py", &[]) else {
        eprintln!("skipping: python3 not available for the fixture site");
        return;
    };
    let agent = Agent::new("drag", bin);
    agent.ok(&["goto", &format!("{}/drag-native", site.base)]);
    let r = agent.ok_response(&["drag", "#a", "#c"]);
    assert_eq!(r["result"]["drag"]["dropped"], true, "{r}");
    assert!(r["elapsed_ms"].as_f64().unwrap() < 2000.0, "{r}");
    // A page that cancels the drag gets the mouse, and no drop.
    agent.ok(&["goto", &format!("{}/drag-own?own", site.base)]);
    let r = agent.ok_response(&["drag", "#src", "#dst"]);
    assert_eq!(r["result"]["drag"]["path"], "mouse", "{r}");
    let seen = agent.ok(&["eval", "seen.join(' ')"]).to_string();
    assert!(seen.contains("start") && !seen.contains("drop"), "{seen}: {r}");
}

/// Lightpanda sends such an answer in one frame (30.6 MB for the bench's
/// 60,051-element page), and the session read it instead of losing the
/// connection ("the browser is gone").
#[test]
fn a_page_whose_tree_is_larger_than_a_websocket_frame_is_read() {
    let Some(bin) = lightpanda() else {
        eprintln!("skipping: no lightpanda binary");
        return;
    };
    let Some(site) = start_site("tests/fixtures/edge_site.py", &["0"]) else {
        eprintln!("skipping: python3 not available for the fixture site");
        return;
    };
    let agent = Agent::new("large", bin);
    agent.ok(&["goto", &format!("{}/slow?ms=0", site.base)]);
    let rows = agent.ok(&[
        "eval",
        "(() => { const pad = 'x'.repeat(60); for (let i = 0; i < 150000; i++) { const d = document.createElement('div'); \
         d.textContent = 'row ' + i + ' ' + pad; document.body.appendChild(d); } return document.body.children.length })()",
    ]);
    assert!(rows.as_u64().is_some_and(|n| n >= 150000), "{rows}");
    let ax = agent.ax(&["--limit", "20"]);
    assert!(ax.contains("row 0"), "{ax}");
    assert_eq!(agent.ok(&["eval", "1 + 1"]), 2, "the session lived through the large answer");
}

#[test]
fn start_refuses_a_session_running_another_engine() {
    let Some(bin) = lightpanda() else {
        eprintln!("skipping: no lightpanda binary");
        return;
    };
    let agent = Agent::new("engine", bin);
    let status = agent.ok(&["status"]);
    assert_eq!(status["engine"], "lightpanda", "{status}");
    // The same session name without --engine asks for Chrome.
    let out = Command::new(tool_exe()).args(["--session", &agent.session, "start"]).output().expect("run navigera");
    let r: Value = serde_json::from_slice(&out.stdout).expect("json");
    assert_eq!(r["ok"], false, "{r}");
    assert!(r["error"].as_str().unwrap().contains("already running the lightpanda engine"), "{r}");
    // Asking for the engine it runs is fine.
    assert_eq!(agent.ok(&["start"])["already_running"], true);
}

/// On Lightpanda too, an error page or a bot challenge is said in the
/// answer that first shows it (the page's `responseStatus`, the request
/// log's headers, `LP.getPageStatus` last).
#[test]
fn an_error_page_or_a_bot_challenge_is_said() {
    let Some(bin) = lightpanda() else {
        eprintln!("skipping: no lightpanda binary");
        return;
    };
    let Some(site) = start_site("tests/fixtures/edge_site.py", &["0"]) else {
        eprintln!("skipping: python3 not available for the fixture site");
        return;
    };
    let agent = Agent::new("docstatus", bin);
    let fine = agent.ok_response(&["goto", &format!("{}/keys", site.base)]);
    assert!(fine["result"].get("status").is_none() && fine.get("notes").is_none(), "{fine}");
    for (path, status, challenge) in [
        ("/status?code=404", 404, None),
        ("/status?code=500", 500, None),
        ("/status?challenge=cloudflare&marker=1", 403, Some("cloudflare")),
        ("/status?challenge=cloudflare", 403, Some("cloudflare")),
        ("/status?challenge=vercel", 429, Some("vercel")),
    ] {
        let r = agent.ok_response(&["goto", &format!("{}{path}", site.base)]);
        assert_eq!(r["result"]["status"], status, "{path}: {r}");
        assert_eq!(r["result"].get("challenge").and_then(Value::as_str), challenge, "{path}: {r}");
        assert!(r["notes"].as_array().is_some_and(|n| !n.is_empty()), "{path}: {r}");
    }
    let r = agent.ok_response(&["url"]);
    assert!(r.get("notes").is_none(), "said once: {r}");
}

/// Since 1.0.9 a Lightpanda popup is a page of its own, whose first
/// request navigera can't check: one the session's `--allow-domains`
/// refuses is closed at once and never loaded in the tab, and the response
/// says its first request may have gone out whenever one did.
#[test]
fn a_popup_outside_the_allowlist_is_refused_and_said() {
    let Some(bin) = lightpanda() else {
        eprintln!("skipping: no lightpanda binary");
        return;
    };
    let script = format!("{}/tests/fixtures/allow_site.py", env!("CARGO_MANIFEST_DIR"));
    let Ok(mut child) = Command::new(python()).arg(&script).stdout(Stdio::piped()).stderr(Stdio::inherit()).spawn()
    else {
        eprintln!("skipping: python3 not available for the fixture site");
        return;
    };
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).unwrap();
    let port = line.split_whitespace().nth(1).expect("LISTENING <port>").to_string();
    let site = Site { child, base: format!("http://127.0.0.1:{port}") };
    let hits = || {
        use std::io::{Read, Write};
        let mut s = std::net::TcpStream::connect(format!("127.0.0.1:{port}")).unwrap();
        write!(s, "GET /hits HTTP/1.0\r\nHost: 127.0.0.1:{port}\r\n\r\n").unwrap();
        let mut body = String::new();
        s.read_to_string(&mut body).unwrap();
        body[body.find("\r\n\r\n").unwrap() + 4..].trim().parse::<u32>().unwrap()
    };
    let session = std::env::temp_dir().join(format!("nv-lp-allow-{}.sock", std::process::id())).display().to_string();
    let agent = Agent { session, bin };
    agent.ok(&["start", "--idle-timeout-s", "300", "--allow-domains", "127.0.0.1"]);
    for (text, sink) in [("Away by link", "/sink-link"), ("Away by script", "/sink-open")] {
        agent.ok(&["goto", &format!("{}/popup", site.base)]);
        let before = hits();
        let r = agent.ok_response(&["click", "--text", text]);
        let note = r["notes"][0].as_str().unwrap_or_default();
        assert!(note.contains(sink) && note.contains("refused by --allow-domains: localhost"), "{r}");
        assert_ne!(agent.ok(&["eval", "document.title"]), "Allowlist probe", "the refused page loaded: {r}");
        // The popup's own first request, if it beat the close, is all that
        // arrives, and then the response says it may have.
        std::thread::sleep(std::time::Duration::from_millis(300));
        let sent = hits() - before;
        let said = note.contains("may have sent the new tab's own first request");
        println!("refused popup ({text}): {sent} request(s) reached the refused host; said: {said}");
        assert!(sent <= 1, "{sent} requests reached the refused host: {r}");
        assert!(said || sent == 0, "a request reached the refused host and the response did not say so: {r}");
    }
}
