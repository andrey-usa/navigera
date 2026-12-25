//! Obscura (`--engine obscura`) and Moli (`--engine moli`) end to end: the
//! first compatibility pass on each, through navigera's own protocol layer.
//! Navigation, the accessibility tree and acting on its refs, basic input
//! (fill, a keyboard submit, a checkbox click, a select), tabs, a
//! screenshot, and cleanup: after `quit` the engine's CDP server is gone.
//! The pages are rendered by the server, so the pass does not lean on what
//! an engine does with content its scripts add later (the differences
//! that remain are listed in docs/concepts/obscura-moli.md).
//!
//! Each engine runs when `$OBSCURA_BIN` / `$MOLI_BIN` or the binary on PATH
//! is found; with `NAVIGERA_REQUIRE_OBSCURA=1` / `NAVIGERA_REQUIRE_MOLI=1`
//! (CI) a missing binary is a failure.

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

/// The engine's binary: `$<ENGINE>_BIN`, else `<engine>` on PATH.
fn binary(engine: &str) -> Option<PathBuf> {
    let var = format!("{}_BIN", engine.to_ascii_uppercase());
    let found = std::env::var_os(&var).map(PathBuf::from).filter(|p| p.is_file()).or_else(|| {
        std::env::split_paths(&std::env::var_os("PATH")?)
            .map(|d| d.join(if cfg!(windows) { format!("{engine}.exe") } else { engine.to_string() }))
            .find(|p| p.is_file())
    });
    let require = format!("NAVIGERA_REQUIRE_{}", engine.to_ascii_uppercase());
    assert!(
        found.is_some() || std::env::var_os(&require).is_none(),
        "{require} is set but no {engine} binary was found"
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

/// The Acme Supply fixture site on a free port.
fn acme() -> Option<Site> {
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/bench/site/server.py");
    let mut child = Command::new(python())
        .args([script, "--port", "0"])
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .ok()?;
    let mut line = String::new();
    BufReader::new(child.stdout.take()?).read_line(&mut line).ok()?;
    let base = line.split_whitespace().nth(1)?.to_string();
    Some(Site { child, base })
}

/// tests/fixtures/edge_site.py on a free port.
fn edge_site() -> Option<Site> {
    fixture(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/edge_site.py"))
}

fn fixture(script: &str) -> Option<Site> {
    let mut child =
        Command::new(python()).args([script, "0"]).stdout(Stdio::piped()).stderr(Stdio::inherit()).spawn().ok()?;
    let mut line = String::new();
    BufReader::new(child.stdout.take()?).read_line(&mut line).ok()?;
    let base = line.split_whitespace().nth(1)?.to_string();
    Some(Site { child, base })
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

/// One named session on `engine`, driven one CLI call per step like an agent.
struct Agent {
    session: String,
    engine: &'static str,
    bin: PathBuf,
}

impl Agent {
    /// `test` names the session's socket: the tests of one engine run at once.
    fn new(engine: &'static str, bin: PathBuf, test: &str) -> Self {
        let session =
            std::env::temp_dir().join(format!("nv-{engine}-{test}-{}.sock", std::process::id())).display().to_string();
        let agent = Agent { session, engine, bin };
        agent.ok(&["start", "--idle-timeout-s", "300"]);
        agent
    }

    fn output(&self, args: &[&str], format: &str) -> std::process::Output {
        Command::new(tool_exe())
            .args(["--session", &self.session, "--engine", self.engine, "--chromium"])
            .arg(&self.bin)
            .args(args)
            .env("NAVIGERA_OUTPUT", format)
            // `serve` is headless: no X server, no xvfb-run.
            .env_remove("DISPLAY")
            .stdin(Stdio::null())
            .output()
            .expect("run navigera")
    }

    /// What an agent reads: the default output, and the notes beside it.
    fn compact(&self, args: &[&str]) -> (String, String) {
        let out = self.output(args, "compact");
        let read = |bytes: &[u8]| String::from_utf8_lossy(bytes).to_string();
        (read(&out.stdout), read(&out.stderr))
    }

    fn run(&self, args: &[&str]) -> Value {
        let out = self.output(args, "json");
        let text = String::from_utf8_lossy(&out.stdout);
        serde_json::from_str(text.trim()).unwrap_or_else(|_| {
            panic!(
                "stdout must be one JSON object for {args:?}: {text}\nstderr: {}",
                String::from_utf8_lossy(&out.stderr)
            )
        })
    }

    fn ok(&self, args: &[&str]) -> Value {
        let r = self.run(args);
        assert_eq!(r["ok"], true, "{}: {args:?} failed: {r}", self.engine);
        r["result"].clone()
    }

    fn ax(&self) -> String {
        self.ok(&["ax"]).as_str().expect("ax returns text").to_string()
    }
}

impl Drop for Agent {
    fn drop(&mut self) {
        let _ = Command::new(tool_exe()).args(["--session", &self.session, "quit"]).stdin(Stdio::null()).output();
    }
}

/// The ref the tree gives the first line that contains `what`.
fn ref_of(tree: &str, what: &str) -> String {
    let line = tree.lines().find(|l| l.contains(what)).unwrap_or_else(|| panic!("no {what:?} in the tree:\n{tree}"));
    let at = line.find("ref=").unwrap_or_else(|| panic!("{what:?} has no ref: {line}")) + 4;
    line[at..].chars().take_while(char::is_ascii_digit).collect()
}

fn first_pass(engine: &'static str) {
    let Some(bin) = binary(engine) else {
        eprintln!("skipping: no {engine} binary");
        return;
    };
    let Some(site) = acme() else {
        eprintln!("skipping: python3 not available for the fixture site");
        return;
    };
    let url = |path: &str| format!("{}{path}", site.base);
    let agent = Agent::new(engine, bin.clone(), "first");

    // The session runs the engine asked for, from its binary.
    let status = agent.ok(&["status"]);
    assert_eq!(status["engine"], engine, "{status}");
    assert_eq!(status["executable"], bin.display().to_string(), "{status}");
    let endpoint = status["endpoint"].as_str().expect("an endpoint").to_string();

    // Navigation and the tree: a form read with refs, acted on by ref.
    let page = agent.ok(&["goto", &url("/login")]);
    assert_eq!(page["title"], "Sign in — Acme Supply", "{page}");
    let tree = agent.ax();
    assert!(tree.starts_with("page \"Sign in — Acme Supply\""), "the tree names its page:\n{tree}");
    for want in ["textbox \"Email\"", "textbox \"Password\"", "button \"Sign in\""] {
        assert!(tree.contains(want), "{want} missing:\n{tree}");
    }
    let email = ref_of(&tree, "textbox \"Email\"");
    agent.ok(&["fill", &email, "demo@acme.test"]);
    assert_eq!(agent.ok(&["get", "value", "--selector", "#email"]), "demo@acme.test");
    agent.ok(&["fill", "--selector", "#password", "hunter2"]);
    // A keyboard submit: the form posts and the server signs the session in.
    agent.ok(&["press", "Enter", "--selector", "#password"]);
    agent.ok(&["wait", "--url", "/account"]);
    assert_eq!(server_state(&site.base)["logins"][0], "demo@acme.test", "the server saw the sign-in");

    // An eval with an effect runs once: Obscura 0.2.7 runs what it is asked
    // to check under `throwOnSideEffect`, and the read tried first sent this
    // POST twice (the check, then the awaited read).
    let posted = agent.ok(&[
        "eval",
        "fetch('/api/tickets', {method: 'POST', headers: {'content-type': 'application/json'}, \
         body: JSON.stringify({category: 'Billing', priority: 'low', message: 'once'})}).then(r => r.status)",
    ]);
    // Obscura answers a whole number as a float (200.0).
    assert_eq!(posted.as_f64(), Some(200.0), "{posted}");
    let tickets = server_state(&site.base)["tickets"].as_array().map(Vec::len);
    assert_eq!(tickets, Some(1), "one eval, one POST");
    // What navigera asks each browser before it tries an eval as a read:
    // V8 refuses the write under the check (Moli hands `Runtime` to V8's
    // own inspector); Obscura runs it (a no-op: `undefined` is not
    // writable), so there every eval is an action. The one POST above is
    // the proof: the read tried first would have sent it twice.
    let probe = agent.ok(&[
        "cdp",
        "Runtime.evaluate",
        r#"{"expression":"globalThis.undefined = undefined","returnByValue":true,"throwOnSideEffect":true}"#,
    ]);
    let refused = probe["result"]["exceptionDetails"]["exception"]["className"] == "EvalError";
    assert_eq!(refused, engine != "obscura", "{engine}: {probe}");

    // Dialogs: answered per the session's policy and reported, on an engine
    // that announces them (Moli) and on one whose own `confirm()` answers
    // false and `prompt()` null at once and tells no one (Obscura 0.2.7):
    // there navigera's page-side functions answer instead.
    let r = agent.run(&["eval", "confirm('Delete it?')"]);
    assert_eq!(r["result"], true, "{engine}: accepted by default: {r}");
    assert_eq!(r["dialogs"][0]["type"], "confirm", "{engine}: {r}");
    assert_eq!(r["dialogs"][0]["message"], "Delete it?", "{engine}: {r}");
    agent.ok(&["dialog", "--dismiss"]);
    let r = agent.run(&["eval", "[confirm('Really?'), prompt('Name?', 'x')]"]);
    assert_eq!(r["result"], serde_json::json!([false, null]), "{engine}: {r}");
    assert_eq!(r["dialogs"].as_array().map(Vec::len), Some(2), "{engine}: {r}");
    assert_eq!(r["dialogs"][1]["type"], "prompt", "{engine}: {r}");
    assert_eq!(r["dialogs"][1]["accepted"], false, "{engine}: {r}");
    // A new document keeps the policy.
    agent.ok(&["dialog", "--accept", "--prompt-text", "Ada"]);
    agent.ok(&["goto", &url("/docs")]);
    let r = agent.run(&["eval", "prompt('Name?')"]);
    assert_eq!(r["result"], "Ada", "{engine}: {r}");
    assert_eq!(r["dialogs"][0]["accepted"], true, "{engine}: {r}");

    // A click that changes a control's state: the first box not ticked
    // (near the top: Moli 1.1.27 keeps an element's box where it was before
    // a scroll), and a select.
    agent.ok(&["goto", &url("/preferences")]);
    let before = agent.ax();
    let unticked = before
        .lines()
        .find(|l| l.contains("checkbox \"") && !l.contains("[checked"))
        .unwrap_or_else(|| panic!("no unticked checkbox:\n{before}"));
    let name = unticked.split('"').nth(1).expect("a named checkbox").to_string();
    let box_ref = ref_of(unticked, "ref=");
    agent.ok(&["click", &box_ref]);
    assert_eq!(agent.ok(&["is", "checked", &box_ref]), true, "the click ticked {name:?}");
    agent.ok(&["select", "--selector", "select[name=currency]", "EUR"]);
    assert_eq!(agent.ok(&["get", "value", "--selector", "select[name=currency]"]), "EUR");

    // Tabs: a second one opens, is listed, and closes.
    agent.ok(&["tab-new", &url("/docs")]);
    let tabs = agent.ok(&["tab-list"]);
    assert_eq!(tabs["tabs"].as_array().map(Vec::len), Some(2), "{tabs}");
    assert!(tabs["tabs"][1]["url"].as_str().unwrap_or_default().ends_with("/docs"), "{tabs}");
    agent.ok(&["tab-close"]);
    assert_eq!(agent.ok(&["tab-list"])["tabs"].as_array().map(Vec::len), Some(1));

    // A screenshot is a PNG of the page.
    let shot = std::env::temp_dir().join(format!("nv-{engine}-first-{}.png", std::process::id()));
    agent.ok(&["screenshot", &shot.display().to_string()]);
    let png = std::fs::read(&shot).expect("the screenshot file");
    assert!(png.starts_with(b"\x89PNG\r\n\x1a\n") && png.len() > 1000, "{} bytes", png.len());
    let _ = std::fs::remove_file(&shot);

    // Cleanup: quit takes the engine's server down with the session.
    agent.ok(&["quit"]);
    let port = endpoint.trim_start_matches("ws://").split(['/', ':']).nth(1).expect("a port").to_string();
    let addr = format!("127.0.0.1:{port}");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while std::net::TcpStream::connect(&addr).is_ok() {
        assert!(std::time::Instant::now() < deadline, "{engine} still listens on {addr} after quit");
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

#[test]
fn first_pass_on_obscura() {
    first_pass("obscura");
}

#[test]
fn first_pass_on_moli() {
    first_pass("moli");
}

/// Content a page's script adds after the first look: a button that shows
/// up later is waited for, clicked with the mouse, and what it adds is
/// waited for and read. Moli 1.1.27 keeps the layout it first built until
/// a screenshot, so without navigera laying the page out again none of
/// this has a box or text there.
fn late_content(engine: &'static str) {
    let Some(bin) = binary(engine) else {
        eprintln!("skipping: no {engine} binary");
        return;
    };
    let Some(site) = acme() else {
        eprintln!("skipping: python3 not available for the fixture site");
        return;
    };
    let agent = Agent::new(engine, bin, "late");
    agent.ok(&["goto", &format!("{}/login", site.base)]);
    // The first look lays the page out.
    agent.ax();
    agent.ok(&[
        "eval",
        "setTimeout(() => { const b = document.createElement('button'); b.id = 'late'; \
         b.textContent = 'Late action'; b.onclick = () => { const p = document.createElement('p'); \
         p.textContent = 'Late result shown'; document.body.prepend(p); }; document.body.prepend(b); }, 300); 0",
    ]);
    agent.ok(&["wait", "--text", "Late action"]);
    let clicked = agent.ok(&["click", "--selector", "#late"]);
    assert!(clicked.get("synthetic_click").is_none(), "{engine}: the late button has a box to click: {clicked}");
    agent.ok(&["wait", "--text", "Late result shown"]);
    let text = agent.ok(&["text"]);
    assert!(text.as_str().is_some_and(|t| t.contains("Late result shown")), "{engine}: text reads it: {text}");
    // Added with no wait in between: the click finds its box at once.
    agent.ok(&[
        "eval",
        "const n = document.createElement('button'); n.id = 'now'; n.textContent = 'Now'; \
         n.onclick = () => { document.title = 'now clicked'; }; document.body.prepend(n); 0",
    ]);
    let clicked = agent.ok(&["click", "--selector", "#now"]);
    assert!(clicked.get("synthetic_click").is_none(), "{engine}: {clicked}");
    assert_eq!(agent.ok(&["eval", "document.title"]), "now clicked", "{engine}");
    // The DOM-change count navigera's waits and the layout token read: a
    // MutationObserver on the document sees each kind of change it counts.
    let seen = agent.ok(&[
        "eval",
        "new Promise((done) => { const seen = { childList: 0, attributes: 0, characterData: 0 }; \
         const o = new MutationObserver((rs) => { for (const r of rs) seen[r.type]++; }); \
         o.observe(document, { subtree: true, childList: true, characterData: true, attributes: true }); \
         const p = document.createElement('p'); p.textContent = 'x'; document.body.appendChild(p); \
         p.setAttribute('data-n', '1'); p.firstChild.data = 'y'; \
         setTimeout(() => { o.disconnect(); done(seen); }, 50); })",
    ]);
    for kind in ["childList", "attributes", "characterData"] {
        assert!(seen[kind].as_u64().is_some_and(|n| n >= 1), "{engine}: no {kind} record: {seen}");
    }
    agent.ok(&["quit"]);
}

#[test]
fn late_content_on_obscura() {
    late_content("obscura");
}

#[test]
fn late_content_on_moli() {
    late_content("moli");
}

/// `ax` shows what an open shadow root (the cart's coupon widget) and a
/// same-origin iframe (the support form) hold, whether the engine's tree
/// has them or navigera lists them from the page.
fn frames_and_shadow_roots(engine: &'static str) {
    let Some(bin) = binary(engine) else {
        eprintln!("skipping: no {engine} binary");
        return;
    };
    let Some(site) = acme() else {
        eprintln!("skipping: python3 not available for the fixture site");
        return;
    };
    let agent = Agent::new(engine, bin, "inner");
    agent.ok(&["goto", &format!("{}/cart", site.base)]);
    agent.ok(&[
        "eval",
        "fetch('/api/cart', { method: 'POST', headers: { 'content-type': 'application/json' }, \
         body: JSON.stringify({ id: 101, set: 1 }) }).then((r) => r.status)",
    ]);
    agent.ok(&["goto", &format!("{}/cart", site.base)]);
    agent.ok(&["wait", "--text", "Apply coupon"]);
    let cart = agent.ax();
    for want in ["\"Coupon code\"", "button \"Apply coupon\""] {
        assert!(cart.contains(want), "{engine}: {want} missing from the cart's tree:\n{cart}");
    }
    agent.ok(&["goto", &format!("{}/support", site.base)]);
    agent.ok(&["wait", "--text", "Submit request", "--frame", "iframe"]);
    let support = agent.ax();
    for want in ["textbox \"Message\"", "radio \"High\"", "button \"Submit request\""] {
        assert!(support.contains(want), "{engine}: {want} missing from the support page's tree:\n{support}");
    }
    // The page is not in its own iframe: Obscura 0.2.9 answers for the frame
    // with the page's tree, which printed itself 166 deep, 1 MB of it.
    assert!(support.len() < 3000, "{engine}: {} bytes for a small form:\n{:.3000}", support.len(), support);
    // Each element once: listed from the page only where the tree has none.
    assert_eq!(support.matches("textbox \"Message\"").count(), 1, "{engine}:\n{support}");
    assert_eq!(cart.matches("button \"Apply coupon\"").count(), 1, "{engine}:\n{cart}");
    // A click on the button inside the coupon's shadow root runs its own
    // handler: the coupon is posted and the page reloads with the discount.
    agent.ok(&["goto", &format!("{}/cart", site.base)]);
    agent.ok(&["fill", "--text", "Coupon code", "SAVE10"]);
    let r = agent.ok(&["click", "--text", "Apply coupon"]);
    assert!(r.get("click_missed").is_none() && r.get("synthetic_click").is_none(), "{engine}: {r}");
    agent.ok(&["wait", "--text", "Discount (SAVE10)"]);
    agent.ok(&["quit"]);
}

#[test]
fn frames_and_shadow_roots_on_obscura() {
    frames_and_shadow_roots("obscura");
}

#[test]
fn frames_and_shadow_roots_on_moli() {
    frames_and_shadow_roots("moli");
}

/// A page that loads again at its own address says so, and what it changed.
/// The refs of the one look before go on naming the elements they named,
/// also where each document's elements are numbered from the start
/// (Obscura): there an old number is another element's now.
fn loads_again(engine: &'static str) {
    let Some(bin) = binary(engine) else {
        eprintln!("skipping: no {engine} binary");
        return;
    };
    let Some(site) = fixture(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/again_site.py")) else {
        eprintln!("skipping: python3 not available for the fixture site");
        return;
    };
    let agent = Agent::new(engine, bin, "again");
    for how in ["form", "fetch"] {
        agent.ok(&["goto", &format!("{}/cart?id={how}&how={how}", site.base)]);
        let (tree, _) = agent.compact(&["ax"]);
        let refs: Vec<String> =
            tree.lines().filter(|line| line.contains("button \"Remove\"")).map(|line| ref_of(line, "Remove")).collect();
        assert_eq!(refs.len(), 3, "[{engine}] {how}: {tree}");
        for (n, name) in [(1, "Birch Hook"), (0, "Alder Clamp")] {
            let (out, notes) = agent.compact(&["click", &refs[n]]);
            assert!(out.contains(&format!("{name} removed")), "[{engine}] {how} {name}: {out}{notes}");
            assert!(notes.contains("the page loaded again"), "[{engine}] {how} {name}: {out}{notes}");
        }
        let (out, notes) = agent.compact(&["click", &refs[1]]);
        assert!(out.is_empty() && notes.contains("no element has that ref now"), "[{engine}] {how}: {out}{notes}");
        let (tree, _) = agent.compact(&["ax"]);
        let left = tree.matches("button \"Remove\"").count();
        assert!(left == 1 && tree.contains("Cedar Latch"), "[{engine}] {how}: {tree}");

        // A ref an answer has printed is the new element's, whatever had
        // that number before.
        agent.ok(&["goto", &format!("{}/cart?id={how}-undo&how={how}&undo=1", site.base)]);
        let (tree, _) = agent.compact(&["ax"]);
        let (out, _) = agent.compact(&["click", &ref_of(&tree, "button \"Remove\"")]);
        let undo: Vec<String> =
            out.lines().filter(|line| line.contains("button \"Undo")).map(|line| ref_of(line, "Undo")).collect();
        let had = undo.iter().find(|r| tree.contains(&format!("ref={r}]")));
        assert_eq!(had.is_some(), engine == "obscura", "[{engine}] {how}: {tree}{out}");
        let (out, notes) = agent.compact(&["click", had.unwrap_or(&undo[0])]);
        assert!(out.contains("3 items") && out.contains("Alder Clamp"), "[{engine}] {how}: {out}{notes}");

        // So is one a note gives.
        agent.ok(&["goto", &format!("{}/cart?id={how}-quiet&how={how}&quiet=1", site.base)]);
        let (tree, _) = agent.compact(&["ax"]);
        let refs: Vec<String> =
            tree.lines().filter(|line| line.contains("button \"Remove\"")).map(|line| ref_of(line, "Remove")).collect();
        agent.compact(&["click", &refs[0]]);
        let (_, notes) = agent.compact(&["hover", &refs[1]]);
        let now = notes.trim_end().rsplit(' ').next().unwrap_or_default().to_string();
        assert!(notes.contains(&format!("ref {} is now ref {now}", refs[1])), "[{engine}] {how}: {notes}");
        assert_eq!(now == refs[0], engine == "obscura", "[{engine}] {how}: {tree}{notes}");
        let (out, notes) = agent.compact(&["click", &now]);
        assert!(out.contains("1 items") && out.contains("Birch Hook"), "[{engine}] {how}: {out}{notes}");
    }

    // One printed for another page names nothing here, whatever has it now.
    agent.ok(&["goto", &format!("{}/cart?id=first", site.base)]);
    let old = ref_of(&agent.compact(&["ax"]).0, "button \"Remove\"");
    agent.ok(&["goto", &format!("{}/cart?id=second", site.base)]);
    assert_eq!(agent.ok(&["is", "visible", &old]), false, "[{engine}]");
    let (out, notes) = agent.compact(&["click", &old]);
    assert!(out.is_empty() && notes.contains("no element has that ref now"), "[{engine}]: {out}{notes}");
    let (tree, _) = agent.compact(&["ax"]);
    assert!(tree.contains("3 items"), "[{engine}]: {tree}");
    assert_eq!(tree.contains(&format!("ref={old}]")), engine == "obscura", "[{engine}] {old}: {tree}");
}

#[test]
fn a_page_loads_again_on_obscura() {
    loads_again("obscura");
}

#[test]
fn a_page_loads_again_on_moli() {
    loads_again("moli");
}

/// An error page or a bot challenge is said in the answer that first
/// shows it, on an engine that is its own CDP server too.
fn error_pages(engine: &'static str) {
    let Some(bin) = binary(engine) else {
        eprintln!("skipping: no {engine} binary");
        return;
    };
    let Some(site) = edge_site() else {
        eprintln!("skipping: python3 not available for the fixture site");
        return;
    };
    let agent = Agent::new(engine, bin, "docstatus");
    let fine = agent.run(&["goto", &format!("{}/keys", site.base)]);
    assert!(fine["result"].get("status").is_none() && fine.get("notes").is_none(), "{engine}: {fine}");
    for (path, status, challenge) in [
        ("/status?code=404", 404, None),
        ("/status?code=500", 500, None),
        ("/status?challenge=cloudflare&marker=1", 403, Some("cloudflare")),
        ("/status?challenge=cloudflare", 403, Some("cloudflare")),
    ] {
        let r = agent.run(&["goto", &format!("{}{path}", site.base)]);
        assert_eq!(r["ok"], true, "{engine}: {path}: {r}");
        assert_eq!(r["result"]["status"], status, "{engine}: {path}: {r}");
        assert_eq!(r["result"].get("challenge").and_then(Value::as_str), challenge, "{engine}: {path}: {r}");
    }
    agent.ok(&["quit"]);
}

/// `route` answers a request, and fails one, before it leaves.
fn route_rules(engine: &'static str) {
    let Some(bin) = binary(engine) else {
        eprintln!("skipping: no {engine} binary");
        return;
    };
    let Some(site) = edge_site() else {
        eprintln!("skipping: python3 not available for the fixture site");
        return;
    };
    let agent = Agent::new(engine, bin, "route");
    let page = |query: &str| format!("{}/keys?{query}", site.base);
    agent.ok(&["route", "*/keys?made", "--status", "200", "--body", "<title>Made up</title>"]);
    agent.ok(&["route", "*/keys?none", "--abort"]);
    assert_eq!(agent.ok(&["goto", &page("made")])["title"], "Made up", "{engine}");
    let r = agent.run(&["goto", &page("none")]);
    assert!(r["error"].as_str().is_some_and(|e| e.contains("ERR_")), "{engine}: {r}");
    agent.ok(&["unroute"]);
    assert_ne!(agent.ok(&["goto", &page("made")])["title"], "Made up", "{engine}");
    agent.ok(&["quit"]);
}

#[test]
fn route_rules_on_obscura() {
    route_rules("obscura");
}

#[test]
fn route_rules_on_moli() {
    route_rules("moli");
}

#[test]
fn error_pages_on_obscura() {
    error_pages("obscura");
}

#[test]
fn error_pages_on_moli() {
    error_pages("moli");
}

/// Obscura can't hold a session to a list of sites, so that start is
/// refused, once Obscura is up. Nothing is left of it, and the error tells
/// the reason alone, not that a browser went away.
#[cfg(unix)]
#[test]
fn a_refused_start_leaves_no_obscura() {
    let Some(bin) = binary("obscura") else {
        eprintln!("skipping: no obscura binary");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    // A name of its own, to find it by among the running programs.
    let own = dir.path().join("obscura");
    std::os::unix::fs::symlink(bin, &own).unwrap();
    let out = Command::new(tool_exe())
        .args(["serve", "--engine", "obscura", "--allow-domains", "localhost", "--chromium"])
        .arg(&own)
        .stdin(Stdio::null())
        .output()
        .expect("run navigera");
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success() && said.contains("could not install --allow-domains"), "{said}");
    assert!(!said.contains("[cdp]"), "{said}");
    let ps = Command::new("ps").args(["-A", "-ww", "-o", "args="]).output().expect("run ps");
    let running = String::from_utf8_lossy(&ps.stdout);
    assert_eq!(running.lines().find(|l| l.contains(own.to_str().unwrap())), None, "still running");
}

/// What an engine keeps in the temp directory goes with it: Moli has the
/// cookies and pages of a session there, and leaves them however it ends.
#[cfg(unix)]
fn leaves_nothing(engine: &'static str) {
    let Some(bin) = binary(engine) else {
        eprintln!("skipping: no {engine} binary");
        return;
    };
    let Some(site) = acme() else {
        eprintln!("skipping: no python for the fixture site");
        return;
    };
    let temp = tempfile::tempdir().unwrap();
    let page = Command::new(tool_exe())
        .args(["--engine", engine, "--chromium"])
        .arg(bin)
        .args(["goto", &site.base])
        .env("TMPDIR", temp.path())
        .env("NAVIGERA_PROFILE_DIR", temp.path())
        .output()
        .expect("run navigera");
    assert!(page.status.success(), "{page:?}");
    // `navigera-<uid>` itself is for sessions.
    let find = Command::new("find").arg(temp.path()).args(["-mindepth", "1", "!", "-name", "navigera-[0-9]*"]).output();
    assert_eq!(String::from_utf8_lossy(&find.expect("run find").stdout), "", "left behind");
}

#[cfg(unix)]
#[test]
fn obscura_leaves_nothing_in_the_temp_directory() {
    leaves_nothing("obscura");
}

#[cfg(unix)]
#[test]
fn moli_leaves_nothing_in_the_temp_directory() {
    leaves_nothing("moli");
}
