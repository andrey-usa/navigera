//! The WebDriver engines end to end, one scenario on each: Firefox over
//! WebDriver BiDi (`--engine firefox`), Safari through safaridriver
//! (`--engine safari`, macOS), and a WebDriver server (`--webdriver`) over
//! classic WebDriver and over BiDi (`--bidi`), with chromedriver.
//!
//! Each runs when its browser is named (not found on PATH: the main CI
//! jobs' runners carry these browsers too, and run them only here, in the
//! `webdriver` workflow):
//! - Firefox: `$NAVIGERA_FIREFOX`; `NAVIGERA_REQUIRE_FIREFOX=1` makes a
//!   missing one a failure.
//! - Safari: macOS with `NAVIGERA_SAFARI=1` (safaridriver must be enabled
//!   once, `sudo safaridriver --enable`); `NAVIGERA_REQUIRE_SAFARI=1` too.
//! - chromedriver: `$CHROMEDRIVER` (and `$CHROME_BIN` for its browser);
//!   `NAVIGERA_REQUIRE_CHROMEDRIVER=1`.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

const INDEX: &str = r#"<!doctype html><html><head><title>Fixture</title></head><body>
<h1>Shop</h1>
<nav><a href="/next.html">Next page</a></nav>
<form onsubmit="event.preventDefault(); document.getElementById('out').textContent = 'sent ' + document.getElementById('name').value + ' ' + document.getElementById('size').value + ' ' + document.getElementById('agree').checked;">
<label for="name">Name</label> <input id="name" placeholder="Your name">
<label>Size <select id="size"><option value="s">Small</option><option value="l">Large</option></select></label>
<label><input type="checkbox" id="agree"> I agree</label>
<button type="submit">Send</button>
</form>
<div id="out" role="status"></div>
<div id="js" style="cursor:pointer">Clickable div</div>
<iframe id="inner" src="/frame.html" style="width:300px;height:80px"></iframe>
<script>document.getElementById('js').addEventListener('click', () => { console.log('div clicked'); document.getElementById('out').textContent = 'div'; });</script>
</body></html>"#;

const NEXT: &str = r#"<!doctype html><html><head><title>Next</title></head><body><p>Second page</p>
<button onclick="document.body.dataset.answer = String(confirm('sure?'))">Confirm</button></body></html>"#;

/// Clicks that load a new document, and clicks that look as if they would.
const NAV: &str = r##"<!doctype html><html><head><title>Nav</title></head><body>
<form action="/next.html"><button id="submit">Go</button></form>
<form action="/next.html"><input required name="q"><button id="invalid">Needs a value</button></form>
<form id="scripted" action="/next.html"></form>
<button type="button" id="by-form" onclick="document.getElementById('scripted').submit()">Submits by script</button>
<div id="by-script" onclick="location.href = '/next.html'">Leaves by script</div>
<a id="routed" href="/next.html" onclick="event.preventDefault(); document.title = 'Routed'">Router link</a>
<a id="hash" href="#here">Same page</a>
<button type="button" id="plain" onclick="document.title = 'Pressed'">Plain</button>
<a id="blank" href="/next.html" target="_blank">Other tab</a>
<button type="button" id="opens" onclick="window.open('/next.html')">Opens a tab</button>
</body></html>"##;

/// A TodoMVC-style router: the view follows the fragment, and only once the
/// browser fires `hashchange`, a task of its own after the URL changed.
const HASH: &str = r##"<!doctype html><html><head><title>Hash</title></head><body>
<ul id="todos"><li class="done">Write tests</li><li>Ship it</li><li>Rest</li></ul>
<p><a href="#/">All</a> <a href="#/active">Active</a> <a href="#/completed">Completed</a></p>
<p id="shown">3 shown</p>
<script>
window.filter = 'all';
addEventListener('hashchange', () => {
  filter = location.hash.replace('#/', '') || 'all';
  let n = 0;
  for (const li of document.querySelectorAll('#todos li')) {
    const show = filter === 'all' || (filter === 'completed') === li.classList.contains('done');
    li.hidden = !show;
    if (show) n++;
  }
  document.getElementById('shown').textContent = n + ' shown';
});
</script>
</body></html>"##;

const FRAME: &str = r#"<!doctype html><html><head><title>Inner</title></head><body><button onclick="this.textContent = 'pressed'">In frame</button></body></html>"#;

/// Elements to act on by ref: in the page, in an open shadow root (with a
/// light child in its slot), in a same-origin frame, and one the page
/// removes.
/// The cases the page's walk reads apart (see [`walk_matches_its_reference`]).
const WALK_PAGE: &str = include_str!("fixtures/walk_edge.html");
/// The page's walk, and the same answer read the plainest way.
const WALK: &str = include_str!("../src/wd/snapshot.js");
const WALK_REFERENCE: &str = include_str!("fixtures/snapshot_reference.js");

const REFS: &str = r#"<!doctype html><html><head><title>Refs</title></head><body>
<button id="alpha" onclick="this.textContent = 'alpha pressed'">Alpha</button>
<div id="host"><span slot="s">Slotted words</span></div>
<p id="box"><button id="going" onclick="this.textContent = 'going pressed'">Going</button></p>
<iframe id="inner" src="/frame.html" style="width:300px;height:80px"></iframe>
<script>document.getElementById('host').attachShadow({ mode: 'open' }).innerHTML = '<button onclick="this.textContent = \'shadow pressed\'">Shadowed</button><p><slot name="s"></slot></p>';</script>
</body></html>"#;

/// A file the server sends as a download.
const CSV: &str = "a,b\n1,2\n";

const MORE: &str = r#"<!doctype html><html><head><link rel=icon href=data:,><title>More</title></head><body style="margin:0;user-select:none;-webkit-user-select:none">
<input type="file" id="one"> <input type="file" id="many" multiple>
<div id="card" draggable="true" style="width:80px;height:30px;background:#cde">Card</div>
<div id="zone" style="width:120px;height:40px;background:#eee">Drop here</div>
<div id="pad" style="width:300px;height:100px;background:#ddd"></div>
<div id="knob" style="width:30px;height:30px;background:#888"></div>
<script>
window.seen = [];
const card = document.getElementById('card'), zone = document.getElementById('zone'), pad = document.getElementById('pad'), knob = document.getElementById('knob');
card.addEventListener('dragstart', (e) => e.dataTransfer.setData('text/plain', 'card'));
zone.addEventListener('dragover', (e) => e.preventDefault());
zone.addEventListener('drop', (e) => { e.preventDefault(); zone.textContent = 'got ' + e.dataTransfer.getData('text/plain'); });
for (const type of ['mousedown', 'mouseup', 'click']) pad.addEventListener(type, (e) => window.seen.push(type + (e.shiftKey ? '+shift' : '') + (type === 'click' ? '' : '@' + e.offsetX + ',' + e.offsetY)));
pad.addEventListener('mousemove', (e) => { if (e.buttons === 1) window.heldMoves = (window.heldMoves || 0) + 1; });
knob.addEventListener('mousedown', () => { window.knob = 'down'; });
document.addEventListener('mouseup', (e) => { if (window.knob === 'down') window.knob = 'dropped on ' + e.target.id; });
document.addEventListener('keydown', (e) => window.seen.push('down ' + e.key));
document.addEventListener('keyup', (e) => window.seen.push('up ' + e.key));
</script></body></html>"#;

/// A server for the pages, on a thread (not Python's `http.server`:
/// on macOS runners it spends ~35 s per start resolving the host name).
const GONE: &str = "<!doctype html><title>Gone</title><h1>404</h1>";
const CHALLENGE: &str =
    "<!doctype html><title>Just a moment...</title><script>window._cf_chl_opt = { cType: 'managed' };</script>";
const CHALLENGE_PLAIN: &str = "<!doctype html><title>Just a moment...</title>";

fn serve() -> String {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            std::thread::spawn(move || {
                let mut s = s;
                let mut r = BufReader::new(s.try_clone().unwrap());
                loop {
                    let mut line = String::new();
                    if r.read_line(&mut line).unwrap_or(0) == 0 {
                        return;
                    }
                    let path = line.split_whitespace().nth(1).unwrap_or("/").to_string();
                    let mut sent = 0;
                    loop {
                        let mut h = String::new();
                        if r.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" {
                            break;
                        }
                        if let Some((name, value)) = h.split_once(':') {
                            if name.eq_ignore_ascii_case("content-length") {
                                sent = value.trim().parse().unwrap_or(0);
                            }
                        }
                    }
                    // A request's body (a POST's) is read past, not taken
                    // for the next request.
                    if std::io::copy(&mut (&mut r).take(sent), &mut std::io::sink()).is_err() {
                        return;
                    }
                    // `/to?u=<url>`: a redirect there (another origin's page).
                    if let Some(to) = path.strip_prefix("/to?u=") {
                        let head = format!(
                            "HTTP/1.1 302 Found\r\nLocation: {to}\r\nContent-Length: 0\r\nCache-Control: no-store\r\n\r\n"
                        );
                        if s.write_all(head.as_bytes()).is_err() {
                            return;
                        }
                        continue;
                    }
                    // The server's error page, and Cloudflare's challenge
                    // page with its own script or by its headers alone.
                    let (status, extra, body) = match path.as_str() {
                        "/gone.html" => ("404 Not Found", "", GONE),
                        "/challenge.html" => ("403 Forbidden", "cf-mitigated: challenge\r\n", CHALLENGE),
                        "/challenge-plain.html" => ("403 Forbidden", "cf-mitigated: challenge\r\n", CHALLENGE_PLAIN),
                        _ => ("", "", ""),
                    };
                    if !status.is_empty() {
                        let head = format!(
                            "HTTP/1.1 {status}\r\nContent-Type: text/html\r\n{extra}Content-Length: {}\r\nCache-Control: no-store\r\n\r\n",
                            body.len()
                        );
                        if s.write_all(head.as_bytes()).and_then(|_| s.write_all(body.as_bytes())).is_err() {
                            return;
                        }
                        continue;
                    }
                    // A form's GET adds a query.
                    let (status, body) = match path.split('?').next().unwrap_or("/") {
                        "/" => ("200 OK", INDEX),
                        "/next.html" => ("200 OK", NEXT),
                        "/frame.html" => ("200 OK", FRAME),
                        "/more.html" => ("200 OK", MORE),
                        "/nav.html" => ("200 OK", NAV),
                        "/hash.html" => ("200 OK", HASH),
                        "/refs.html" => ("200 OK", REFS),
                        "/walk.html" => ("200 OK", WALK_PAGE),
                        "/report.csv" => ("200 OK", CSV),
                        _ => ("404 Not Found", "not found"),
                    };
                    let kind = if body == CSV {
                        "text/csv\r\nContent-Disposition: attachment; filename=\"report.csv\""
                    } else {
                        "text/html; charset=utf-8"
                    };
                    let head = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nCache-Control: no-store\r\n\r\n",
                        body.len()
                    );
                    if s.write_all(head.as_bytes()).and_then(|_| s.write_all(body.as_bytes())).is_err() {
                        return;
                    }
                }
            });
        }
    });
    format!("http://127.0.0.1:{port}")
}

/// Run `script` (JSON lines) through `navigera <args> serve`; the answers.
fn session(args: &[&str], script: &[Value]) -> Vec<Value> {
    session_in(args, &[], script)
}

/// [`session`] with environment variables set for navigera.
fn session_in(args: &[&str], env: &[(&str, &std::path::Path)], script: &[Value]) -> Vec<Value> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_navigera"))
        .envs(env.iter().copied())
        .args(args)
        .arg("serve")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("navigera starts");
    let mut stdin = child.stdin.take().unwrap();
    let mut out = BufReader::new(child.stdout.take().unwrap());
    let mut answers = Vec::new();
    for cmd in script {
        // A pause of the client's own, between commands.
        if let Some(ms) = cmd["pause_ms"].as_u64() {
            std::thread::sleep(Duration::from_millis(ms));
            continue;
        }
        writeln!(stdin, "{cmd}").unwrap();
        let mut line = String::new();
        out.read_line(&mut line).unwrap();
        if line.is_empty() {
            let mut err = String::new();
            child.stderr.take().unwrap().read_to_string(&mut err).ok();
            panic!("navigera ended before answering {cmd}: {err}");
        }
        answers.push(serde_json::from_str::<Value>(&line).unwrap_or_else(|e| panic!("{e}: {line}")));
    }
    drop(stdin);
    let started = Instant::now();
    while child.try_wait().unwrap().is_none() {
        assert!(started.elapsed() < Duration::from_secs(30), "navigera did not exit after quit");
        std::thread::sleep(Duration::from_millis(50));
    }
    answers
}

/// A session asked one command at a time, for steps that use an earlier
/// answer (a ref from `ax`).
struct Live {
    child: std::process::Child,
    stdin: std::process::ChildStdin,
    out: BufReader<std::process::ChildStdout>,
}

impl Live {
    fn start(args: &[&str]) -> Live {
        Live::start_in(args, &[])
    }

    /// [`Live::start`] with environment variables set for navigera.
    fn start_in(args: &[&str], env: &[(&str, &std::path::Path)]) -> Live {
        let mut child = Command::new(env!("CARGO_BIN_EXE_navigera"))
            .envs(env.iter().copied())
            .args(args)
            .arg("serve")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            // Into the test's own output: it says why navigera ended.
            .stderr(Stdio::inherit())
            .spawn()
            .expect("navigera starts");
        let stdin = child.stdin.take().unwrap();
        let out = BufReader::new(child.stdout.take().unwrap());
        Live { child, stdin, out }
    }

    fn ask(&mut self, cmd: Value) -> Value {
        writeln!(self.stdin, "{cmd}").unwrap();
        let mut line = String::new();
        self.out.read_line(&mut line).unwrap();
        assert!(!line.is_empty(), "navigera ended before answering {cmd}");
        serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line}"))
    }

    fn ok(&mut self, cmd: Value) -> Value {
        let a = self.ask(cmd.clone());
        assert_eq!(a["ok"], true, "{cmd}: {a}");
        a["result"].clone()
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        let _ = writeln!(self.stdin, "{}", json!({ "op": "quit" }));
        let started = Instant::now();
        while self.child.try_wait().ok().flatten().is_none() && started.elapsed() < Duration::from_secs(30) {
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = self.child.kill();
    }
}

/// The ref `ax` printed for `line` (e.g. `button "Alpha"`).
fn ref_in(tree: &str, line: &str) -> u64 {
    let at = tree.find(&format!("{line} [ref=")).unwrap_or_else(|| panic!("no {line} with a ref in\n{tree}"));
    let rest = &tree[at + line.len() + 6..];
    rest[..rest.find(']').unwrap()].parse().unwrap()
}

/// Ops by ref: an element in the page, in an open shadow root, in a
/// same-origin frame, one the page moved, the same ref twice, and one the
/// page removed (an error that says to read again).
fn refs(args: &[&str], engine: &str) {
    let site = serve();
    let mut s = Live::start(args);
    s.ok(json!({ "op": "goto", "url": format!("{site}/refs.html") }));
    let tree = s.ok(json!({ "op": "ax", "format": "text" })).as_str().unwrap().to_string();
    assert!(tree.contains("Slotted words"), "{engine}: the slotted child\n{tree}");
    let (alpha, shadowed) = (ref_in(&tree, "button \"Alpha\""), ref_in(&tree, "button \"Shadowed\""));
    let (framed, going) = (ref_in(&tree, "button \"In frame\""), ref_in(&tree, "button \"Going\""));
    let read = "() => [document.getElementById('alpha').textContent, document.getElementById('host').shadowRoot.querySelector('button').textContent, document.getElementById('inner').contentDocument.querySelector('button').textContent]";
    for r in [alpha, shadowed, framed] {
        s.ok(json!({ "op": "click", "ref": r }));
    }
    assert_eq!(
        s.ok(json!({ "op": "eval", "expression": read })),
        json!(["alpha pressed", "shadow pressed", "pressed"]),
        "{engine}"
    );
    // Moved within the page: the same node, so the same ref.
    s.ok(json!({ "op": "eval", "expression": "document.body.appendChild(document.getElementById('alpha')); 0" }));
    s.ok(json!({ "op": "eval", "expression": "document.getElementById('alpha').textContent = 'Alpha'; 0" }));
    s.ok(json!({ "op": "click", "ref": alpha }));
    s.ok(json!({ "op": "click", "ref": alpha }));
    assert_eq!(
        s.ok(json!({ "op": "eval", "expression": "document.getElementById('alpha').textContent" })),
        "alpha pressed",
        "{engine}"
    );
    s.ok(json!({ "op": "eval", "expression": "document.getElementById('box').remove(); 0" }));
    let gone = s.ask(json!({ "op": "click", "ref": going }));
    let says = gone["error"].as_str().unwrap_or_default();
    assert!(
        gone["ok"] == false && says.contains(&format!("ref {going} is not on the page any more")),
        "{engine}: {gone}"
    );
    // A ref no read gave.
    let never = s.ask(json!({ "op": "click", "ref": 999_999 }));
    assert!(never["error"].as_str().unwrap_or_default().contains("is not on the page any more"), "{engine}: {never}");
    // A new document's refs start again: the old one's are not found in it.
    s.ok(json!({ "op": "goto", "url": format!("{site}/refs.html") }));
    let stale = s.ask(json!({ "op": "click", "ref": alpha }));
    assert!(stale["error"].as_str().unwrap_or_default().contains("is not on the page any more"), "{engine}: {stale}");
}

fn ok(answers: &[Value], id: u64) -> &Value {
    let a = answers.iter().find(|a| a["id"] == id).unwrap_or_else(|| panic!("no answer {id}"));
    assert_eq!(a["ok"], true, "step {id} failed: {a}");
    &a["result"]
}

/// The same scenario on every engine: read, act by role, label, text and
/// ref, a frame, console, a dialog, navigation and history.
fn scenario(args: &[&str], engine: &str) {
    let site = serve();
    let script: Vec<Value> = vec![
        json!({ "id": 1, "op": "goto", "url": format!("{site}/") }),
        json!({ "id": 2, "op": "ax", "format": "text" }),
        json!({ "id": 3, "op": "fill", "label": "Name", "value": "Ada" }),
        json!({ "id": 4, "op": "select", "selector": "#size", "value": "Large" }),
        json!({ "id": 5, "op": "set-checked", "selector": "#agree", "checked": true }),
        json!({ "id": 6, "op": "click", "role": "button", "name": "Send" }),
        json!({ "id": 7, "op": "text", "selector": "#out" }),
        json!({ "id": 8, "op": "click", "text": "Clickable div" }),
        json!({ "id": 9, "op": "console" }),
        json!({ "id": 10, "op": "eval", "expression": "({ a: 1, b: [document.title, 2] })" }),
        json!({ "id": 11, "op": "click", "role": "button", "name": "In frame" }),
        json!({ "id": 12, "op": "eval", "expression": "document.getElementById('inner').contentDocument.body.innerText" }),
        json!({ "id": 13, "op": "ax", "format": "text" }),
        json!({ "id": 14, "op": "click", "text": "Next page" }),
        json!({ "id": 15, "op": "dialog", "accept": false }),
        json!({ "id": 16, "op": "click", "role": "button", "name": "Confirm" }),
        json!({ "id": 17, "op": "eval", "expression": "document.body.dataset.answer" }),
        json!({ "id": 18, "op": "back" }),
        json!({ "id": 19, "op": "status" }),
        json!({ "id": 20, "op": "quit" }),
    ];
    // Printing is the browser's own: Firefox and Chrome have it, Safari's
    // driver does not.
    let dir = tempfile::tempdir().unwrap();
    let pdf = dir.path().join("page.pdf");
    let mut script = script;
    // `eval`'s forms, as on Chrome: an arrow function is called; statements
    // with `await` and `return` run as a function's body.
    script.insert(script.len() - 1, json!({ "id": 22, "op": "eval", "expression": "() => 6 * 7" }));
    script.insert(
        script.len() - 1,
        json!({ "id": 23, "op": "eval", "expression": "const n = await Promise.resolve(6); return n * 7" }),
    );
    // A SyntaxError the code throws as it runs is its answer, and the code
    // runs once: it is not taken for source that did not parse.
    script.insert(
        script.len() - 1,
        json!({ "id": 24, "op": "eval", "expression": "() => document.querySelector('a[')" }),
    );
    script.insert(
        script.len() - 1,
        json!({ "id": 25, "op": "eval", "expression": "window.__runs = (window.__runs || 0) + 1; JSON.parse('{bad')" }),
    );
    script.insert(script.len() - 1, json!({ "id": 26, "op": "eval", "expression": "window.__runs" }));
    // `ax --grep`, and a wait for what never comes ends at the element
    // wait (5 s), as on Chrome, not the navigation timeout.
    script.insert(script.len() - 1, json!({ "id": 27, "op": "grep", "query": "Send" }));
    script.insert(script.len() - 1, json!({ "id": 28, "op": "wait", "text": "Not on this page" }));
    script.insert(script.len() - 1, json!({ "id": 29, "op": "scroll", "to": "top" }));
    if engine != "safari" {
        script.insert(script.len() - 1, json!({ "id": 21, "op": "pdf", "path": pdf.display().to_string() }));
    }
    let a = session(args, &script);
    if engine != "safari" {
        let bytes = std::fs::read(&pdf)
            .unwrap_or_else(|e| panic!("{engine}: no PDF ({e}): {:?}", a.iter().find(|x| x["id"] == 21)));
        assert!(bytes.starts_with(b"%PDF-") && bytes.len() > 500, "{engine}: {} bytes", bytes.len());
        assert_eq!(ok(&a, 21)["bytes"], bytes.len(), "{engine}");
    }
    assert_eq!(ok(&a, 1)["title"], "Fixture");
    assert_eq!(ok(&a, 22), 42, "{engine}: an arrow function is called");
    assert_eq!(ok(&a, 23), 42, "{engine}: await and return at the top");
    for id in [24, 25] {
        let step = a.iter().find(|x| x["id"] == id).unwrap();
        assert_eq!(step["ok"], false, "{engine}: step {id} throws: {step}");
    }
    assert_eq!(ok(&a, 26), 1, "{engine}: the statements ran once");
    let grep = ok(&a, 27).as_str().unwrap_or_default().to_string();
    assert!(grep.contains("line with \"Send\"") && grep.contains("button \"Send\" [ref="), "{engine}: {grep}");
    let waited = a.iter().find(|x| x["id"] == 28).unwrap();
    assert!(waited["error"].as_str().unwrap_or("").contains("within 5000 ms"), "{engine}: {waited}");
    let at = ok(&a, 29);
    assert!(at["scrollY"] == 0 && at["scrollHeight"].is_number() && at["viewport"].is_number(), "{engine}: {at}");
    let tree = ok(&a, 2).as_str().unwrap().to_string();
    for want in [
        "heading \"Shop\"",
        "link \"Next page\"",
        "textbox \"Name\"",
        "combobox \"Size\"",
        "checkbox \"I agree\"",
        "button \"Send\"",
    ] {
        assert!(tree.contains(want), "{engine}: no {want} in\n{tree}");
    }
    assert_eq!(ok(&a, 7), "sent Ada l true", "{engine}");
    let console = ok(&a, 9).to_string();
    assert!(console.contains("div clicked"), "{engine}: console {console}");
    assert_eq!(ok(&a, 10), &json!({ "a": 1, "b": ["Fixture", 2] }), "{engine}");
    assert_eq!(ok(&a, 12), "pressed", "{engine}: the click in the frame");
    let tree = ok(&a, 13).as_str().unwrap();
    assert!(tree.contains("button \"pressed\""), "{engine}: the frame's tree\n{tree}");
    assert_eq!(ok(&a, 14)["title"], "Next", "{engine}");
    let confirm = a.iter().find(|x| x["id"] == 16).unwrap();
    assert_eq!(confirm["ok"], true, "{engine}: {confirm}");
    let dialogs = confirm["dialogs"].to_string();
    assert!(dialogs.contains("sure?") && dialogs.contains("false"), "{engine}: dialogs {confirm}");
    assert_eq!(ok(&a, 17), "false", "{engine}: confirm answered by the dismiss policy");
    assert_eq!(ok(&a, 18)["title"], "Fixture", "{engine}");
    assert_eq!(ok(&a, 19)["engine"], engine);
    assert_eq!(ok(&a, 20)["bye"], true);
}

/// A click answers with the page it leads to, and with the page it is on
/// when it leads nowhere: a submit, a script that submits a form or sets
/// `location`; a form that fails validation, a link a router handles, a
/// link into the same page, a plain button.
fn nav_clicks(args: &[&str], engine: &str) {
    let site = serve();
    let cases = [
        ("#submit", "Next"),
        ("#by-form", "Next"),
        ("#by-script", "Next"),
        ("#invalid", "Nav"),
        ("#routed", "Routed"),
        ("#hash", "Nav"),
        ("#plain", "Pressed"),
    ];
    let mut script = Vec::new();
    for (i, (selector, _)) in cases.iter().enumerate() {
        let id = i as u64 * 2;
        script.push(json!({ "id": id + 1, "op": "goto", "url": format!("{site}/nav.html") }));
        script.push(json!({ "id": id + 2, "op": "click", "selector": selector }));
    }
    script.push(json!({ "id": 100, "op": "quit" }));
    let a = session(args, &script);
    for (i, (selector, title)) in cases.iter().enumerate() {
        let id = i as u64 * 2;
        assert_eq!(ok(&a, id + 1)["title"], "Nav", "{engine}");
        assert_eq!(ok(&a, id + 2)["title"], *title, "{engine}: the click on {selector}: {}", ok(&a, id + 2));
        // Only the submit the form's checks held back says so, naming the
        // field.
        let note = ok(&a, id + 2)["not_submitted"].as_str().map(str::to_string);
        if *selector == "#invalid" {
            let note = note.unwrap_or_default();
            assert!(note.starts_with("the browser did not submit the form: input[name=\"q\"]: "), "{engine}: {note}");
            assert!(note.ends_with(". Fill in that field, then submit again"), "{engine}: {note}");
        } else {
            assert_eq!(note, None, "{engine}: the click on {selector}");
        }
    }
    // A click that opens a tab says so.
    let script: Vec<Value> = vec![
        json!({ "id": 1, "op": "goto", "url": format!("{site}/nav.html") }),
        json!({ "id": 2, "op": "click", "selector": "#blank" }),
        json!({ "id": 3, "op": "click", "selector": "#opens" }),
        json!({ "id": 4, "op": "click", "selector": "#plain" }),
        json!({ "id": 5, "op": "quit" }),
    ];
    let a = session(args, &script);
    // Enter in a form's field submits it; a character typed there does not.
    let script: Vec<Value> = vec![
        json!({ "id": 1, "op": "goto", "url": format!("{site}/nav.html") }),
        json!({ "id": 2, "op": "type", "selector": "input[name=q]", "value": "ab" }),
        json!({ "id": 3, "op": "press", "selector": "input[name=q]", "key": "c" }),
        json!({ "id": 4, "op": "press", "selector": "input[name=q]", "key": "Enter" }),
        json!({ "id": 5, "op": "quit" }),
    ];
    let keys = session(args, &script);
    assert_eq!(ok(&keys, 2)["title"], "Nav", "{engine}");
    assert_eq!(ok(&keys, 3)["title"], "Nav", "{engine}");
    assert_eq!(ok(&keys, 4)["title"], "Next", "{engine}: Enter in a form's field: {}", ok(&keys, 4));
    assert!(ok(&keys, 4)["url"].as_str().unwrap_or("").ends_with("/next.html?q=abc"), "{engine}: {}", ok(&keys, 4));
    assert_eq!(ok(&a, 2)["tabs"], 2, "{engine}: a link with target=_blank: {}", ok(&a, 2));
    assert_eq!(ok(&a, 3)["tabs"], 3, "{engine}: window.open in a click handler: {}", ok(&a, 3));
    // The session's tab is still the one in front: behind the new one a
    // driver waited 5 s for a frame at every press.
    assert_eq!(ok(&a, 4)["title"], "Pressed", "{engine}");
    let took = |id: u64| a.iter().find(|x| x["id"] == id).and_then(|x| x["elapsed_ms"].as_f64()).unwrap_or(f64::MAX);
    assert!(
        took(3) < 3000.0 && took(4) < 3000.0,
        "{engine}: a click behind an opened tab took {} and {} ms",
        took(3),
        took(4)
    );
}

/// A click on a link to a fragment of the page, and Enter on one, answer
/// once the page's `hashchange` listeners have run: the read right after
/// shows the view the URL names (on Chrome's own engine the old view came
/// back 34 times in 40 before it waited).
fn hash_links(args: &[&str], engine: &str) {
    let site = serve();
    let links = [("#/completed", "completed 1 shown"), ("#/active", "active 2 shown"), ("#/", "all 3 shown")];
    let view = "filter + ' ' + document.getElementById('shown').textContent";
    let mut script = vec![json!({ "id": 1, "op": "goto", "url": format!("{site}/hash.html") })];
    let mut checks = Vec::new();
    for round in 0..4u64 {
        for (i, (href, shown)) in links.iter().enumerate() {
            let id = 10 + round * 100 + i as u64 * 10;
            let selector = format!("a[href=\"{href}\"]");
            script.push(json!({ "id": id, "op": "click", "selector": selector }));
            script.push(json!({ "id": id + 1, "op": "eval", "expression": view }));
            script.push(json!({ "id": id + 2, "op": "press", "selector": selector, "key": "Enter" }));
            script.push(json!({ "id": id + 3, "op": "eval", "expression": "location.hash = '#/x'; ''" }));
            script.push(json!({ "id": id + 4, "op": "wait", "js": "filter === 'x'" }));
            script.push(json!({ "id": id + 5, "op": "press", "selector": selector, "key": "Enter" }));
            script.push(json!({ "id": id + 6, "op": "eval", "expression": view }));
            checks.push((id, id + 1, format!("click {href}"), *shown));
            checks.push((id + 5, id + 6, format!("Enter on {href}"), *shown));
        }
    }
    script.push(json!({ "id": 9999, "op": "quit" }));
    let a = session(args, &script);
    let stale: Vec<String> = checks
        .iter()
        .filter(|(_, read, _, shown)| ok(&a, *read) != *shown)
        .map(|(act, read, what, shown)| format!("{what}: read {} for {shown} ({})", ok(&a, *read), ok(&a, *act)))
        .collect();
    assert!(stale.is_empty(), "{engine}: {} of {} reads saw the old view: {stale:#?}", stale.len(), checks.len());
}

/// The ops past the core set, on every engine: files for a file input, a
/// drag of a `draggable` and of a plain element, the raw mouse and held
/// keys, storage, the viewport, and a script that runs before the page's.
/// `bidi`: the engine speaks WebDriver BiDi (it has preload scripts).
fn more_ops(args: &[&str], engine: &str, bidi: bool) {
    let site = serve();
    let dir = tempfile::tempdir().unwrap();
    let (a_txt, b_txt) = (dir.path().join("a.txt"), dir.path().join("b.txt"));
    std::fs::write(&a_txt, "alpha").unwrap();
    std::fs::write(&b_txt, "be").unwrap();
    let (fa, fb) = (a_txt.display().to_string(), b_txt.display().to_string());
    // A request the page makes, its outcome kept for the next step.
    let ask = |path: &str| {
        format!("window.got = undefined; fetch('{path}').then((r) => r.text().then((t) => {{ window.got = r.status + ' ' + r.headers.get('content-type') + ' ' + t; }}), () => {{ window.got = 'failed'; }}); 0")
    };
    let files = "[...document.querySelectorAll('input[type=file]')].map((i) => [...i.files].map((f) => f.name + ':' + f.size).join(','))";
    let script: Vec<Value> = vec![
        json!({ "id": 1, "op": "goto", "url": format!("{site}/more.html") }),
        json!({ "id": 2, "op": "upload", "selector": "#one", "files": [fa] }),
        json!({ "id": 3, "op": "upload", "selector": "#many", "files": [fa, fb] }),
        json!({ "id": 4, "op": "eval", "expression": files }),
        json!({ "id": 5, "op": "upload", "selector": "#one", "files": [fa, fb] }),
        json!({ "id": 6, "op": "upload", "selector": "#pad", "files": [fa] }),
        json!({ "id": 7, "op": "drag", "from": { "selector": "#card" }, "to": { "selector": "#zone" } }),
        json!({ "id": 8, "op": "text", "selector": "#zone" }),
        json!({ "id": 9, "op": "drag", "from": { "selector": "#knob" }, "to": { "selector": "#pad" } }),
        json!({ "id": 10, "op": "eval", "expression": "[window.knob, window.heldMoves > 0]" }),
        // The page cancels the drag: no drop.
        json!({ "id": 45, "op": "eval", "expression": "zone.textContent = 'empty'; card.addEventListener('dragstart', (e) => e.preventDefault()); 0" }),
        json!({ "id": 46, "op": "drag", "from": { "selector": "#card" }, "to": { "selector": "#zone" } }),
        json!({ "id": 47, "op": "text", "selector": "#zone" }),
        json!({ "id": 11, "op": "eval", "expression": "window.seen.length = 0" }),
        json!({ "id": 12, "op": "keydown", "key": "Shift" }),
        json!({ "id": 13, "op": "mouse", "action": "click", "x": 10, "y": 20, "selector": "#pad" }),
        json!({ "id": 14, "op": "keyup", "key": "Shift" }),
        json!({ "id": 15, "op": "mouse", "action": "down", "selector": "#pad" }),
        json!({ "id": 16, "op": "mouse", "action": "move", "x": 200, "y": 60, "selector": "#pad", "steps": 4 }),
        json!({ "id": 17, "op": "mouse", "action": "up" }),
        json!({ "id": 18, "op": "eval", "expression": "window.seen" }),
        json!({ "id": 19, "op": "storage", "action": "set", "key": "k", "value": "v 1" }),
        json!({ "id": 20, "op": "storage", "key": "k" }),
        json!({ "id": 21, "op": "storage" }),
        json!({ "id": 22, "op": "storage", "action": "clear" }),
        json!({ "id": 23, "op": "storage" }),
        json!({ "id": 24, "op": "set", "what": "viewport", "values": ["800", "600"] }),
        json!({ "id": 25, "op": "eval", "expression": "[window.innerWidth, window.innerHeight]" }),
        json!({ "id": 26, "op": "init-script", "source": "window.early = 'before the page';" }),
        json!({ "id": 27, "op": "reload" }),
        json!({ "id": 28, "op": "eval", "expression": "String(window.early)" }),
        json!({ "id": 29, "op": "init-script", "clear": true }),
        json!({ "id": 31, "op": "route", "pattern": "*/api/data*", "body": "{\"n\":7}" }),
        json!({ "id": 32, "op": "route", "pattern": "*/api/gone", "abort": true }),
        json!({ "id": 33, "op": "eval", "expression": ask("/api/data?x=1") }),
        json!({ "id": 34, "op": "wait", "js": "window.got !== undefined" }),
        json!({ "id": 35, "op": "eval", "expression": "window.got" }),
        json!({ "id": 36, "op": "eval", "expression": ask("/api/gone") }),
        json!({ "id": 37, "op": "wait", "js": "window.got !== undefined" }),
        json!({ "id": 38, "op": "eval", "expression": "window.got" }),
        json!({ "id": 39, "op": "route" }),
        json!({ "id": 40, "op": "unroute" }),
        json!({ "id": 41, "op": "eval", "expression": ask("/api/data?x=1") }),
        json!({ "id": 42, "op": "wait", "js": "window.got !== undefined" }),
        json!({ "id": 43, "op": "eval", "expression": "window.got" }),
        json!({ "id": 44, "op": "set", "what": "locale", "values": ["de-DE"] }),
        json!({ "id": 30, "op": "quit" }),
    ];
    let a = session(args, &script);
    let failed = |id: u64| {
        let x = a.iter().find(|x| x["id"] == id).unwrap();
        assert_eq!(x["ok"], false, "{engine}: step {id} should fail: {x}");
        x["error"].to_string()
    };
    assert_eq!(ok(&a, 2)["files"], 1, "{engine}");
    assert_eq!(ok(&a, 3)["files"], 2, "{engine}");
    assert_eq!(ok(&a, 4), &json!(["a.txt:5", "a.txt:5,b.txt:2"]), "{engine}: the inputs' files");
    assert!(failed(5).contains("takes one file"), "{engine}: {}", failed(5));
    assert!(failed(6).contains("not an <input type=file>"), "{engine}: {}", failed(6));
    assert_eq!(ok(&a, 7)["drag"]["dropped"], true, "{engine}: {}", ok(&a, 7));
    assert_eq!(ok(&a, 8), "got card", "{engine}: the drop's data");
    assert_eq!(ok(&a, 9)["drag"]["path"], "mouse", "{engine}: {}", ok(&a, 9));
    assert_eq!(ok(&a, 10), &json!(["dropped on pad", true]), "{engine}: a held mouse from the knob to the pad");
    assert_eq!(ok(&a, 46)["drag"]["path"], "mouse", "{engine}: {}", ok(&a, 46));
    assert_eq!(ok(&a, 47), "empty", "{engine}: a cancelled drag drops nothing");
    assert_eq!(ok(&a, 12)["down"], "Shift", "{engine}");
    assert_eq!(ok(&a, 15)["mouse"]["held"], json!(["left"]), "{engine}");
    assert_eq!(ok(&a, 17)["mouse"]["held"], json!([]), "{engine}");
    let seen: Vec<String> = ok(&a, 18).as_array().unwrap().iter().map(|s| s.as_str().unwrap().to_string()).collect();
    let want = [
        "down Shift",
        "mousedown+shift@10,20",
        "mouseup+shift@10,20",
        "click+shift",
        "up Shift",
        "mousedown@150,50",
        "mouseup@200,60",
        "click",
    ];
    // (A click's own offset is not compared: Safari gives it a pixel less
    // than the press and release it follows.)
    assert_eq!(seen, want, "{engine}: keys held over a click, then a press, a move and a release");
    assert_eq!(ok(&a, 19), true, "{engine}");
    assert_eq!(ok(&a, 20), "v 1", "{engine}");
    assert_eq!(ok(&a, 21), &json!({ "k": "v 1" }), "{engine}");
    assert_eq!(ok(&a, 23), &json!({}), "{engine}");
    assert_eq!(ok(&a, 24)["viewport"], json!([800, 600]), "{engine}: {}", ok(&a, 24));
    assert_eq!(ok(&a, 25), &json!([800, 600]), "{engine}");
    if bidi {
        assert_eq!(ok(&a, 26)["init_scripts"], 1, "{engine}");
        assert_eq!(ok(&a, 28), "before the page", "{engine}: the script ran in the reloaded page");
        assert_eq!(ok(&a, 29)["removed"], 1, "{engine}");
        // Requests answered by a rule, refused by one, and let through
        // again once the rules are gone.
        assert_eq!(ok(&a, 31)["action"], "fulfill 200", "{engine}");
        assert_eq!(ok(&a, 35), "200 application/json {\"n\":7}", "{engine}: a request answered by its rule");
        assert_eq!(ok(&a, 38), "failed", "{engine}: a request its rule aborts");
        let rules = ok(&a, 39).as_str().unwrap();
        assert!(
            rules.contains("*/api/data* -> fulfill 200 (1 hits)") && rules.contains("*/api/gone -> abort (1 hits)"),
            "{engine}: {rules}"
        );
        assert_eq!(ok(&a, 40)["removed"], 2, "{engine}");
        assert!(
            ok(&a, 43).as_str().unwrap().starts_with("404 "),
            "{engine}: the server's own answer again: {}",
            ok(&a, 43)
        );
    } else {
        assert!(failed(31).contains("classic WebDriver cannot see a page's requests"), "{engine}: {}", failed(31));
        // (Several statements in one `eval`, and the server's own answer.)
        assert!(ok(&a, 35).as_str().unwrap().starts_with("404 "), "{engine}: {}", ok(&a, 35));
        assert!(failed(26).contains("classic WebDriver has no script"), "{engine}: {}", failed(26));
        assert!(failed(44).contains("classic WebDriver has no emulation"), "{engine}: {}", failed(44));
        assert_eq!(ok(&a, 28), "undefined", "{engine}");
    }
    assert_eq!(ok(&a, 30)["bye"], true);
}

/// `set device` with a device that has no user agent of its own, then
/// `off`, and `set viewport` then `off`: the device's viewport, then the one
/// the window had before. (Classic WebDriver sizes the window: it takes a
/// laptop and refuses a phone, whose user agent it cannot set.)
fn viewport_back(args: &[&str], engine: &str) {
    let site = serve();
    let size = "[window.innerWidth, window.innerHeight]";
    let set = |id: u64, what: &str, values: &[&str]| json!({ "id": id, "op": "set", "what": what, "values": values });
    let eval = |id: u64| json!({ "id": id, "op": "eval", "expression": size });
    let script: Vec<Value> = vec![
        json!({ "id": 1, "op": "goto", "url": format!("{site}/more.html") }),
        // The first tab keeps its own size in the page, for the wait at 15.
        json!({ "id": 2, "op": "eval", "expression": "(window.__own = [window.innerWidth, window.innerHeight])" }),
        set(3, "device", &["Laptop"]),
        eval(4),
        set(5, "device", &["off"]),
        eval(6),
        set(7, "viewport", &["800", "600"]),
        set(8, "viewport", &["off"]),
        eval(9),
        // Every tab of the session, as on Chrome: `off` from a second tab
        // gives the first its own back too (over BiDi it stayed at the size).
        // The wait is for its own size, not any other than 800x600: a tab
        // shown again can first read a size between (macOS, chromedriver
        // classic: the whole window, [756,469] for [756,356]).
        set(10, "viewport", &["800", "600"]),
        json!({ "id": 11, "op": "tab-new" }),
        eval(12),
        set(13, "viewport", &["off"]),
        json!({ "id": 14, "op": "tab-select", "index": 0 }),
        json!({ "id": 15, "op": "wait", "js": "innerWidth === __own[0] && innerHeight === __own[1]", "timeout_ms": 2000 }),
        eval(16),
        json!({ "id": 17, "op": "quit" }),
    ];
    let a = session(args, &script);
    let start = ok(&a, 2).clone();
    assert_eq!(ok(&a, 3)["device"], "Laptop", "{engine}: {}", ok(&a, 3));
    assert_eq!(ok(&a, 4), &json!([1366, 768]), "{engine}: the device's viewport");
    assert_eq!(ok(&a, 6), &start, "{engine}: `set device off` gives back the viewport the window had");
    assert_eq!(ok(&a, 9), &start, "{engine}: `set viewport off` gives back the viewport the window had");
    assert_eq!(ok(&a, 12), &json!([800, 600]), "{engine}: a tab opened after `set viewport`");
    assert_eq!(ok(&a, 16), &start, "{engine}: `set viewport off` from the second tab, in the first ({})", a[14]);
    ok(&a, 15);
}

/// Classic WebDriver sizes a window, not a viewport: `off` gives back the
/// window it sized, also from another window of the session (a popup the
/// page opened as a window of its own). It gave the first window's size
/// to the window it was in and left the first at the size set.
fn viewport_back_per_window(args: &[&str], engine: &str) {
    let site = serve();
    let size = "[window.innerWidth, window.innerHeight]";
    let set = |id: u64, what: &str, values: &[&str]| json!({ "id": id, "op": "set", "what": what, "values": values });
    let eval = |id: u64| json!({ "id": id, "op": "eval", "expression": size });
    let popup = format!("window.open('{site}/more.html', '_blank', 'popup,width=520,height=410'); 1");
    let script: Vec<Value> = vec![
        json!({ "id": 1, "op": "goto", "url": format!("{site}/more.html") }),
        eval(2),
        set(3, "viewport", &["800", "600"]),
        json!({ "id": 4, "op": "eval", "expression": popup }),
        json!({ "id": 5, "op": "wait", "js": "true", "timeout_ms": 500 }),
        json!({ "id": 6, "op": "tab-select", "index": 1 }),
        eval(7),
        set(8, "viewport", &["off"]),
        eval(9),
        json!({ "id": 10, "op": "tab-select", "index": 0 }),
        eval(11),
        json!({ "id": 12, "op": "quit" }),
    ];
    let a = session(args, &script);
    let start = ok(&a, 2).clone();
    ok(&a, 6);
    let popup_own = ok(&a, 7).clone();
    assert_ne!(popup_own, start, "{engine}: the popup is a window of its own size");
    assert_eq!(ok(&a, 9), &popup_own, "{engine}: `off` from the popup leaves the popup as it was");
    assert_eq!(ok(&a, 11), &start, "{engine}: `off` from the popup gives the sized window its own back");
}

/// `set` over WebDriver BiDi's `emulation.*` (Firefox): locale, timezone,
/// the color scheme, the user agent and offline, for every tab, a new one
/// too; what Firefox cannot emulate is refused with the engine to use.
fn emulate_ops(args: &[&str], engine: &str) {
    let site = serve();
    let set = |id: u64, what: &str, values: &[&str]| json!({ "id": id, "op": "set", "what": what, "values": values });
    let eval = |id: u64, expression: &str| json!({ "id": id, "op": "eval", "expression": expression });
    let fetch = "window.got = undefined; fetch('/more.html').then((r) => { window.got = r.status; }, () => { window.got = 'failed'; }); 0";
    // Another server is another origin: the permission follows the tab there,
    // through a redirect, and into a tab the page opens.
    let other = serve();
    let (third, fourth) = (serve(), serve());
    let position = "new Promise((ok) => navigator.geolocation.getCurrentPosition(\
                    (p) => ok([p.coords.latitude, p.coords.longitude, p.coords.accuracy]), (e) => ok('error ' + e.code), \
                    { timeout: 5000 }))";
    let state = "[navigator.language, new Intl.NumberFormat().format(1234.5), Intl.DateTimeFormat().resolvedOptions().timeZone, \
                 matchMedia('(prefers-color-scheme: dark)').matches, navigator.userAgent]";
    let script: Vec<Value> = vec![
        json!({ "id": 1, "op": "goto", "url": format!("{site}/more.html") }),
        set(2, "locale", &["de-DE"]),
        set(3, "timezone", &["Asia/Tokyo"]),
        set(4, "media", &["dark"]),
        set(5, "ua", &["NavigeraTest/1.0", "(emulated)"]),
        json!({ "id": 6, "op": "reload" }),
        eval(7, state),
        set(8, "media", &["print"]),
        set(9, "cpu", &["4"]),
        set(10, "offline", &[]),
        eval(11, fetch),
        json!({ "id": 12, "op": "wait", "js": "window.got !== undefined" }),
        eval(13, "window.got"),
        set(14, "offline", &["off"]),
        eval(15, fetch),
        json!({ "id": 16, "op": "wait", "js": "window.got !== undefined" }),
        eval(17, "window.got"),
        json!({ "id": 18, "op": "tab-new" }),
        json!({ "id": 19, "op": "goto", "url": format!("{site}/more.html") }),
        eval(20, state),
        set(21, "locale", &["off"]),
        set(22, "timezone", &["off"]),
        set(23, "media", &["off"]),
        set(24, "ua", &["off"]),
        json!({ "id": 25, "op": "reload" }),
        eval(26, state),
        set(27, "device", &["iPhone", "15"]),
        eval(28, "[innerWidth, devicePixelRatio, navigator.userAgent.includes('iPhone')]"),
        set(29, "device", &["off"]),
        set(30, "geo", &["52.52", "13.405"]),
        eval(31, position),
        json!({ "id": 32, "op": "goto", "url": format!("{other}/more.html") }),
        eval(33, position),
        // A redirect to an origin the session has not been to: granted where
        // the navigation lands, not where it was asked to go.
        json!({ "id": 45, "op": "goto", "url": format!("{site}/to?u={third}/more.html") }),
        eval(46, "location.origin"),
        eval(47, position),
        // A tab the page opens, on another origin again.
        eval(
            48,
            &format!(
                "(document.body.insertAdjacentHTML('beforeend', '<button id=\"pop\" onclick=\"window.w = window.open(\\'{fourth}/more.html\\')\">Pop</button>'), 1)"
            ),
        ),
        json!({ "id": 49, "op": "click", "selector": "#pop" }),
        json!({ "id": 51, "op": "wait", "js": "!!window.w" }),
        json!({ "id": 52, "op": "tab-select", "index": 2 }),
        json!({ "id": 53, "op": "wait", "js": format!("location.origin === '{fourth}' && document.readyState === 'complete'") }),
        eval(54, position),
        json!({ "id": 55, "op": "tab-select", "index": 1 }),
        set(34, "geo", &["off"]),
        // One user agent, the one set last: a device without one (a
        // laptop) and `device off` leave a `set ua` alone, and take back
        // a device's.
        set(35, "ua", &["Bot/1.0"]),
        set(36, "device", &["Laptop"]),
        set(37, "device", &["off"]),
        json!({ "id": 38, "op": "reload" }),
        eval(39, "navigator.userAgent"),
        set(41, "device", &["iPhone", "15"]),
        set(42, "device", &["Laptop"]),
        json!({ "id": 43, "op": "reload" }),
        eval(44, "[navigator.userAgent.includes('iPhone'), navigator.userAgent.startsWith('Bot/')]"),
        json!({ "id": 50, "op": "quit" }),
    ];
    let a = session(args, &script);
    let failed = |id: u64| {
        let x = a.iter().find(|x| x["id"] == id).unwrap();
        assert_eq!(x["ok"], false, "{engine}: step {id} should fail: {x}");
        x["error"].to_string()
    };
    assert_eq!(ok(&a, 2), &json!({ "locale": "de-DE" }), "{engine}");
    assert_eq!(ok(&a, 4), &json!({ "media": "dark" }), "{engine}");
    let emulated = json!(["de-DE", "1.234,5", "Asia/Tokyo", true, "NavigeraTest/1.0 (emulated)"]);
    assert_eq!(ok(&a, 7), &emulated, "{engine}: the page sees every override");
    assert!(failed(8).contains("--engine chrome"), "{engine}: {}", failed(8));
    assert!(failed(9).contains("--engine chrome"), "{engine}: {}", failed(9));
    assert_eq!(ok(&a, 10), &json!({ "offline": true }), "{engine}");
    assert_eq!(ok(&a, 13), "failed", "{engine}: a request while offline");
    assert_eq!(ok(&a, 17), 200, "{engine}: online again");
    assert_eq!(ok(&a, 20), &emulated, "{engine}: a tab opened after the overrides has them too");
    let back = ok(&a, 26);
    assert!(
        back[0] != "de-DE" && back[2] != "Asia/Tokyo" && back[4] != "NavigeraTest/1.0 (emulated)",
        "{engine}: {back}"
    );
    assert_eq!(ok(&a, 27)["device"], "iPhone 15", "{engine}");
    assert!(ok(&a, 27)["note"].as_str().is_some_and(|n| n.contains("touch")), "{engine}: {}", ok(&a, 27));
    assert_eq!(ok(&a, 28), &json!([393, 3, true]), "{engine}: the page sees the device");
    assert_eq!(ok(&a, 29), &json!({ "device": "default" }), "{engine}");
    let nums = |v: &Value| v.as_array().map(|n| n.iter().map(Value::as_f64).collect::<Vec<_>>());
    let berlin = Some(vec![Some(52.52), Some(13.405), Some(50.0)]);
    assert_eq!(
        (nums(&ok(&a, 30)["geo"]), ok(&a, 30)["accuracy"].as_f64()),
        (nums(&json!([52.52, 13.405])), Some(50.0))
    );
    assert_eq!(nums(ok(&a, 31)), berlin, "{engine}: the page reads the position, no prompt: {}", ok(&a, 31));
    assert_eq!(nums(ok(&a, 33)), berlin, "{engine}: and so does the next origin: {}", ok(&a, 33));
    assert_eq!(ok(&a, 46), &json!(third), "{engine}: the redirect landed on the third origin");
    assert_eq!(nums(ok(&a, 47)), berlin, "{engine}: a redirect's target reads it too: {}", ok(&a, 47));
    assert_eq!(nums(ok(&a, 54)), berlin, "{engine}: and so does a tab the page opened: {}", ok(&a, 54));
    assert_eq!(ok(&a, 34), &json!({ "geo": "default" }), "{engine}");
    assert_eq!(ok(&a, 39), "Bot/1.0", "{engine}: a laptop and `device off` leave a `set ua` alone");
    assert_eq!(ok(&a, 44), &json!([false, false]), "{engine}: a laptop takes back the phone's user agent");
    assert_eq!(ok(&a, 50)["bye"], true);
}

/// A file a page downloads is listed, waited for and saved where
/// `downloads --dir` says.
/// `network`: the requests a page made, as on Chrome: a redirect is two
/// entries, a 404 is failed, `clear` empties it, and a POST's body is kept
/// (16 KiB of it, in bytes, what was cut said). `bodies`: the server keeps
/// response bodies the page doesn't read (chromedriver over BiDi has none).
fn network_ops(args: &[&str], engine: &str, bodies: bool) {
    let site = serve();
    let dir = tempfile::tempdir().unwrap();
    let har = dir.path().join("next.har");
    let posts_har = dir.path().join("posts.har");
    let calls = "fetch('/to?u=' + location.origin + '/next.html').then(() => fetch('/nope')).then(r => r.status)";
    let posts = "Promise.all([fetch('/nope?small', { method: 'POST', body: 'q=\\u00e9&n=1' }), \
                 fetch('/nope?big', { method: 'POST', body: '\\u{1F980}'.repeat(20000) })]).then(rs => rs.length)";
    let script: Vec<Value> = vec![
        json!({ "id": 1, "op": "goto", "url": format!("{site}/more.html") }),
        json!({ "id": 2, "op": "network", "clear": true }),
        json!({ "id": 3, "op": "eval", "expression": calls }),
        json!({ "id": 4, "op": "network" }),
        json!({ "id": 5, "op": "network", "failed": true }),
        json!({ "id": 6, "op": "network", "filter": "/next.html", "har": har.display().to_string() }),
        json!({ "id": 7, "op": "network", "clear": true }),
        json!({ "id": 8, "op": "network" }),
        json!({ "id": 10, "op": "eval", "expression": posts }),
        json!({ "id": 11, "op": "network", "filter": "/nope?", "har": posts_har.display().to_string() }),
        json!({ "id": 9, "op": "quit" }),
    ];
    let a = session(args, &script);
    assert_eq!(ok(&a, 3), &json!(404), "{engine}");
    let list = ok(&a, 4).as_str().unwrap_or("").to_string();
    let lines: Vec<&str> = list.lines().collect();
    assert_eq!(lines.len(), 3, "{engine}: {list}");
    assert!(lines[0].contains(" GET 302 Fetch /to?u="), "{engine}: {list}");
    assert!(lines[1].contains(" GET 200 Fetch /next.html"), "{engine}: {list}");
    assert!(lines[2].contains(" GET 404 Fetch /nope"), "{engine}: {list}");
    let failed = ok(&a, 5).as_str().unwrap_or("").to_string();
    assert!(failed.lines().count() == 1 && failed.contains("/nope"), "{engine}: {failed}");
    // The redirect (its query names the target) and the target.
    assert_eq!(ok(&a, 6)["entries"], 2, "{engine}");
    // The response body the browser kept, as `route --har` replays it.
    let har: Value = serde_json::from_slice(&std::fs::read(&har).unwrap()).unwrap();
    let target = &har["log"]["entries"][1]["response"];
    assert_eq!(target["status"], 200, "{engine}: {target}");
    if bodies {
        assert_eq!(target["content"]["text"], NEXT, "{engine}: {target}");
        // The redirect has none: the body under the request's id is the
        // target's.
        let redirect = &har["log"]["entries"][0]["response"];
        assert_eq!((&redirect["status"], redirect["content"].get("text")), (&json!(302), None), "{engine}: {redirect}");
    }
    assert_eq!(ok(&a, 8), &json!("(no requests)"), "{engine}");
    assert_eq!(ok(&a, 10), &json!(2), "{engine}");
    // The page reads none of these bodies, and Chrome calls such a request
    // unfinished for good: `network` waited 30 s for each.
    let took = |id: u64| a.iter().find(|x| x["id"] == id).and_then(|x| x["elapsed_ms"].as_f64()).unwrap_or(f64::MAX);
    assert!(took(6) < 5000.0 && took(11) < 5000.0, "{engine}: the HARs took {} and {} ms", took(6), took(11));
    let har: Value = serde_json::from_slice(&std::fs::read(&posts_har).unwrap()).unwrap();
    let posted = |which: &str| {
        let entries = har["log"]["entries"].as_array().unwrap();
        let e = entries.iter().find(|e| e["request"]["url"].as_str().unwrap_or("").ends_with(which));
        e.unwrap_or_else(|| panic!("{engine}: no {which} in {har}"))["request"]["postData"]["text"]
            .as_str()
            .unwrap_or_else(|| panic!("{engine}: {which} has no body: {har}"))
            .to_string()
    };
    assert_eq!(posted("?small"), "q=\u{e9}&n=1", "{engine}");
    let big = posted("?big");
    let kept = big.len() - "…(+63636 bytes)".len();
    assert!(
        big.len() <= 16 << 10 && big.ends_with("…(+63636 bytes)"),
        "{engine}: {} bytes, ends {:?}",
        big.len(),
        &big[kept..]
    );
    assert!(big[..kept].chars().all(|c| c == '\u{1F980}') && kept == 4 * 4091, "{engine}: {kept} bytes kept");
}

/// `screencast` over WebDriver BiDi (Firefox, a WebDriver server): a frame
/// at the start and one for each change, also while no command runs,
/// JPEGs, and the player. Each state stays longer than a still page's
/// longest gap between looks. Where it is not served (`refused`), the start
/// says why.
fn screencast_ops(args: &[&str], engine: &str, refused: Option<&str>) {
    let site = serve();
    let dir = tempfile::tempdir().unwrap();
    let rec = dir.path().join("rec");
    let paint = |id: u64, color: &str| json!({ "id": id, "op": "eval", "expression": format!("document.body.style.background = '{color}'; 1") });
    // Green for 1.5 s while no command runs, then blue again: seen only if
    // the session looks between commands.
    let by_itself = "setTimeout(() => { document.body.style.background = 'rgb(0, 200, 0)'; }, 200); \
                     setTimeout(() => { document.body.style.background = 'rgb(0, 0, 200)'; }, 1700); 1";
    let script: Vec<Value> = vec![
        json!({ "id": 1, "op": "goto", "url": format!("{site}/more.html") }),
        json!({ "id": 2, "op": "screencast", "action": "start", "dir": rec.display().to_string() }),
        json!({ "id": 3, "op": "wait", "ms": 1500 }),
        paint(4, "rgb(200, 0, 0)"),
        json!({ "id": 5, "op": "wait", "ms": 1500 }),
        paint(6, "rgb(0, 0, 200)"),
        json!({ "id": 7, "op": "wait", "ms": 1500 }),
        json!({ "id": 8, "op": "eval", "expression": by_itself }),
        json!({ "pause_ms": 2500 }),
        json!({ "id": 9, "op": "screencast", "action": "stop" }),
        json!({ "id": 10, "op": "screencast", "action": "stop" }),
        json!({ "id": 11, "op": "quit" }),
    ];
    let a = session(args, &script);
    if let Some(why) = refused {
        let x = a.iter().find(|x| x["id"] == 2).unwrap();
        assert!(x["error"].as_str().is_some_and(|e| e.contains(why)), "{engine}: {x}");
        return;
    }
    ok(&a, 2);
    let done = ok(&a, 9);
    assert!(done.get("error").is_none(), "{engine}: {done}");
    // The page as it was, red, blue, then green and blue again while the
    // client paused: each a frame of its own.
    let frames = done["frames"].as_u64().unwrap_or(0);
    assert!(frames >= 5, "{engine}: {done}");
    for n in 1..=frames {
        let jpeg = std::fs::read(rec.join(format!("frame-{n:05}.jpg"))).unwrap();
        assert_eq!(&jpeg[..2], &[0xff, 0xd8], "{engine}: frame {n} is a JPEG");
    }
    let player = std::fs::read_to_string(rec.join("index.html")).unwrap();
    assert!(player.contains("frame-00001.jpg"), "{engine}");
    let again = a.iter().find(|x| x["id"] == 10).unwrap();
    assert!(again["error"].as_str().is_some_and(|e| e.contains("nothing is recording")), "{engine}: {again}");
}

fn download_ops(args: &[&str], engine: &str) {
    let site = serve();
    let dir = tempfile::tempdir().unwrap();
    let start = "(() => { const a = document.createElement('a'); a.href = '/report.csv'; document.body.append(a); a.click(); return 1; })()";
    // Firefox says that a download is over once the system is done with the
    // file too. The first one on a fresh Mac took longer than a `wait` does.
    let script: Vec<Value> = vec![
        json!({ "id": 1, "op": "goto", "url": format!("{site}/more.html") }),
        json!({ "id": 2, "op": "downloads" }),
        json!({ "id": 3, "op": "eval", "expression": start }),
        json!({ "id": 4, "op": "wait", "download": "*.csv", "timeout_ms": 30_000 }),
        json!({ "id": 5, "op": "downloads", "dir": dir.path().display().to_string() }),
        json!({ "id": 6, "op": "eval", "expression": start }),
        json!({ "id": 7, "op": "wait", "download": "" }),
        json!({ "id": 8, "op": "downloads", "format": "json" }),
        json!({ "id": 9, "op": "wait", "download": "*.pdf", "timeout_ms": 300 }),
        json!({ "id": 10, "op": "quit" }),
    ];
    let a = session(args, &script);
    // In the log of a run that passes too: how near the first is to a limit.
    let took = |id: u64| a.iter().find(|x| x["id"] == id).map_or(Value::Null, |x| x["elapsed_ms"].clone());
    eprintln!("{engine}: the first download ended after {} ms, the second after {} ms", took(4), took(7));
    assert_eq!(ok(&a, 2), "(no downloads)", "{engine}");
    let first = &ok(&a, 4)["download"];
    assert_eq!(
        (&first["state"], &first["file"], &first["bytes"]),
        (&json!("completed"), &json!("report.csv"), &json!(CSV.len())),
        "{engine}: {first}"
    );
    let second = &ok(&a, 7)["download"];
    let saved = std::path::Path::new(second["path"].as_str().unwrap_or(""));
    // Both sides canonical: a temporary directory may be named through a
    // link (macOS) or by its short name (Windows).
    let parent = saved.parent().and_then(|p| p.canonicalize().ok());
    assert_eq!(parent, dir.path().canonicalize().ok(), "{engine}: {second}");
    assert_eq!(std::fs::read_to_string(saved).unwrap(), CSV, "{engine}");
    // The second wait took the second file, though the first was in the
    // list, finished.
    assert_eq!(ok(&a, 8).as_array().map(Vec::len), Some(2), "{engine}: {}", ok(&a, 8));
    let x = a.iter().find(|x| x["id"] == 9).unwrap();
    assert!(
        x["error"].as_str().is_some_and(|e| e.contains("no finished download matching \"*.pdf\"")),
        "{engine}: {x}"
    );
}

/// A lone UTF-16 surrogate in a page (half of an emoji pair) reads as
/// U+FFFD in `text`, `ax` and `eval`, where it failed the command: the
/// page's and the browser's JSON write it as `\ud800`, which JSON in UTF-8
/// cannot hold.
fn lone_surrogates(args: &[&str], engine: &str) {
    let site = serve();
    let eval = |id: u64, expression: &str| json!({ "id": id, "op": "eval", "expression": expression });
    // An `eval` value holding one crosses Firefox's own BiDi server; the
    // other servers refuse it themselves (chromedriver over BiDi does not
    // answer at all), and over classic chromedriver the error says what to
    // do. `text` and `ax` come back on every engine.
    let firefox = args.contains(&"firefox");
    let classic_chromedriver = args.contains(&"--webdriver") && !args.contains(&"--bidi");
    let mut script: Vec<Value> = vec![
        json!({ "id": 1, "op": "goto", "url": format!("{site}/more.html") }),
        eval(2, "(document.body.innerHTML = '<p>x\\ud800y</p><button>Go\\udc00</button>', 1)"),
        json!({ "id": 3, "op": "text" }),
        json!({ "id": 4, "op": "ax", "format": "text" }),
    ];
    if firefox || classic_chromedriver {
        script.push(eval(5, "'\\ud800' + '\\ud83d\\ude00'"));
    }
    script.push(json!({ "id": 9, "op": "quit" }));
    let a = session(args, &script);
    assert!(ok(&a, 3).as_str().is_some_and(|t| t.contains("x\u{fffd}y")), "{engine}: {}", ok(&a, 3));
    assert!(ok(&a, 4).as_str().is_some_and(|t| t.contains("Go\u{fffd}")), "{engine}: {}", ok(&a, 4));
    if firefox {
        assert_eq!(ok(&a, 5), "\u{fffd}😀", "{engine}");
    } else if classic_chromedriver {
        let x = a.iter().find(|x| x["id"] == 5).unwrap();
        assert!(x["error"].to_string().contains(".toWellFormed()"), "{engine}: {x}");
    }
}

/// The page's walk answers as its reference does, on a page of the cases
/// it reads apart: shadow roots and slots, a frame, SVG and MathML,
/// attribute names with capitals and in namespaces, clickable attributes,
/// text-transform, neighbours with other styles. The reference reads each
/// value the plainest way; a faster walk keeps its answer.
fn walk_matches_its_reference(args: &[&str], engine: &str) {
    let site = serve();
    let walk = |id: u64, source: &str| json!({ "id": id, "op": "eval", "expression": format!("JSON.stringify(({})(400000))", source.trim()) });
    let a = session(
        args,
        &[
            json!({ "id": 1, "op": "goto", "url": format!("{site}/walk.html") }),
            walk(2, WALK_REFERENCE),
            walk(3, WALK),
            json!({ "id": 9, "op": "quit" }),
        ],
    );
    let (reference, walked) = (ok(&a, 2).as_str().unwrap_or_default(), ok(&a, 3).as_str().unwrap_or_default());
    for read in ["\"fourth\"", "\"upper\"", "\"slotted\"", "\"svg text\"", "frame "] {
        assert!(reference.contains(read), "{engine}: the reference read no {read}: {reference}");
    }
    assert_eq!(walked, reference, "{engine}");
}

/// A read of a page nothing changed on prints what the last read did, and
/// a change, or another view of the same page, is printed anew.
fn reads_again(args: &[&str], engine: &str) {
    let site = serve();
    let ax = |id: u64| json!({ "id": id, "op": "ax", "format": "text" });
    let a = session(
        args,
        &[
            json!({ "id": 1, "op": "goto", "url": format!("{site}/more.html") }),
            ax(2),
            ax(3),
            json!({ "id": 4, "op": "eval", "expression": "(document.body.insertAdjacentHTML('beforeend', '<button>Fresh one</button>'), 1)" }),
            ax(5),
            json!({ "id": 6, "op": "ax", "format": "text", "limit": 3 }),
            ax(7),
            json!({ "id": 9, "op": "quit" }),
        ],
    );
    let text = |id| ok(&a, id).as_str().unwrap_or_default().to_string();
    let (first, again, changed, short, back) = (text(2), text(3), text(5), text(6), text(7));
    assert_eq!(again, first, "{engine}");
    assert!(!first.contains("Fresh one") && changed.contains("Fresh one"), "{engine}: {first}\n---\n{changed}");
    assert!(short.lines().count() < changed.lines().count(), "{engine}: --limit 3 printed {short}");
    assert_eq!(back, changed, "{engine}");
}

/// A login in an address opens the page, whose own requests work, and
/// stands in no answer.
fn login_in_an_address(args: &[&str], engine: &str) {
    struct Site(std::process::Child);
    impl Drop for Site {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let server = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/signin_site.py");
    let mut site = Site(Command::new("python3").arg(server).stdout(Stdio::piped()).spawn().expect("python3 starts"));
    let mut line = String::new();
    BufReader::new(site.0.stdout.take().unwrap()).read_line(&mut line).unwrap();
    let host = line.trim().rsplit_once('/').unwrap().1;
    let at = |path: &str| format!("http://bob:pw-of-bob@{host}{path}");
    let a = session(
        args,
        &[
            json!({ "id": 1, "op": "goto", "url": at("/") }),
            json!({ "id": 2, "op": "wait", "text": "the page is bob" }),
            json!({ "id": 3, "op": "ax", "format": "text" }),
            json!({ "id": 4, "op": "tab-new", "url": at("/two") }),
            json!({ "id": 5, "op": "wait", "text": "the page is bob" }),
            json!({ "id": 6, "op": "goto", "url": "http://bob:pw-of-bob@127.0.0.1:1/" }),
            json!({ "id": 7, "op": "goto", "url": "http://bob:pw-of/bob@127.0.0.1:1/" }),
            json!({ "id": 9, "op": "quit" }),
        ],
    );
    for id in [2, 5] {
        ok(&a, id);
    }
    let tree = ok(&a, 3).as_str().unwrap();
    assert!(tree.starts_with(&format!("page \"Hello bob\" http://{host}/\n")), "{engine}: {tree}");
    assert!(!a.iter().any(|answer| answer.to_string().contains("pw-of")), "{engine}: {a:?}");
}

/// A document that is not the page asked for says so where the engine can
/// tell: Cloudflare's challenge page by its own script on every engine; an
/// error status where the engine gives the page one (`responseStatus`:
/// Chrome, Firefox) or from a request log already on (BiDi, after
/// `network`); the challenge headers alone from that log too. Said once
/// per document, and nothing on a page that is fine.
fn error_pages(args: &[&str], engine: &str, status_on_page: bool, log: bool) {
    let site = serve();
    let goto = |id: u64, path: &str| json!({ "id": id, "op": "goto", "url": format!("{site}{path}") });
    let mut script =
        vec![goto(1, "/"), goto(2, "/gone.html"), goto(3, "/challenge.html"), json!({ "id": 4, "op": "url" })];
    if log {
        script.push(json!({ "id": 5, "op": "network" }));
        script.push(goto(6, "/gone.html"));
        script.push(goto(7, "/challenge-plain.html"));
    }
    script.push(json!({ "id": 9, "op": "quit" }));
    let a = session(args, &script);
    let answer =
        |id: u64| a.iter().find(|x| x["id"] == id).unwrap_or_else(|| panic!("{engine}: no answer {id}: {a:?}"));
    assert!(ok(&a, 1).get("status").is_none() && answer(1).get("notes").is_none(), "{engine}: {}", answer(1));
    if status_on_page {
        assert_eq!(ok(&a, 2)["status"], 404, "{engine}: {}", answer(2));
        assert!(answer(2)["notes"].to_string().contains("404 Not Found"), "{engine}: {}", answer(2));
        assert_eq!(ok(&a, 3)["status"], 403, "{engine}: {}", answer(3));
    } else {
        assert!(ok(&a, 2).get("status").is_none(), "{engine}: {}", answer(2));
    }
    assert_eq!(ok(&a, 3)["challenge"], "cloudflare", "{engine}: {}", answer(3));
    assert!(answer(3)["notes"].to_string().contains("a bot challenge (Cloudflare)"), "{engine}: {}", answer(3));
    assert!(answer(4).get("notes").is_none(), "{engine}: said once: {}", answer(4));
    if log {
        assert_eq!(ok(&a, 6)["status"], 404, "{engine}: {}", answer(6));
        assert_eq!(ok(&a, 7)["challenge"], "cloudflare", "{engine}: {}", answer(7));
        assert_eq!(ok(&a, 7)["status"], 403, "{engine}: {}", answer(7));
    }
}

/// A list of allowed hosts is held by Chrome's engine only: a WebDriver
/// engine refuses to start with one, rather than run unrestricted.
#[test]
fn an_allowlist_is_refused_on_a_webdriver_engine() {
    for engine in [&["--engine", "firefox"][..], &["--engine", "safari"], &["--webdriver", "http://127.0.0.1:9"]] {
        let out = Command::new(env!("CARGO_BIN_EXE_navigera"))
            .args(engine)
            .args(["--allow-domains", "example.com", "goto", "https://example.com/"])
            .env_remove("NAVIGERA_SESSION")
            .output()
            .expect("navigera starts");
        let said = String::from_utf8_lossy(&out.stderr).to_string() + &String::from_utf8_lossy(&out.stdout);
        assert!(!out.status.success(), "{engine:?}: {said}");
        assert!(said.contains("--allow-domains is not on the"), "{engine:?}: {said}");
    }
}

fn found(env: &str) -> Option<String> {
    std::env::var_os(env).map(std::path::PathBuf::from).filter(|p| p.is_file()).map(|p| p.display().to_string())
}

fn required(var: &str) -> bool {
    std::env::var(var).is_ok_and(|v| v == "1")
}

#[test]
fn firefox_over_bidi_reads_acts_and_navigates() {
    let Some(firefox) = found("NAVIGERA_FIREFOX") else {
        assert!(!required("NAVIGERA_REQUIRE_FIREFOX"), "NAVIGERA_REQUIRE_FIREFOX is set but no Firefox was found");
        eprintln!("skipped: no Firefox");
        return;
    };
    scenario(&["--engine", "firefox", "--executable", &firefox], "firefox");
    refs(&["--engine", "firefox", "--executable", &firefox], "firefox");
    more_ops(&["--engine", "firefox", "--executable", &firefox], "firefox", true);
    emulate_ops(&["--engine", "firefox", "--executable", &firefox], "firefox");
    lone_surrogates(&["--engine", "firefox", "--executable", &firefox], "firefox");
    walk_matches_its_reference(&["--engine", "firefox", "--executable", &firefox], "firefox");
    reads_again(&["--engine", "firefox", "--executable", &firefox], "firefox");
    download_ops(&["--engine", "firefox", "--executable", &firefox], "firefox");
    network_ops(&["--engine", "firefox", "--executable", &firefox], "firefox", true);
    screencast_ops(&["--engine", "firefox", "--executable", &firefox], "firefox", None);
    nav_clicks(&["--engine", "firefox", "--executable", &firefox], "firefox");
    hash_links(&["--engine", "firefox", "--executable", &firefox], "firefox");
    error_pages(&["--engine", "firefox", "--executable", &firefox], "firefox", true, true);
    no_startup_cache(&["--engine", "firefox", "--executable", &firefox]);
    #[cfg(target_os = "linux")]
    goes_on_after_a_pause(&["--engine", "firefox", "--executable", &firefox]);
}

/// navigera is stopped while it waits for the page, and goes on: Ctrl+Z and
/// `fg`. Linux ends the read it was in with an error.
#[cfg(target_os = "linux")]
fn goes_on_after_a_pause(args: &[&str]) {
    let mut s = Live::start(args);
    let page = "<p id=a>one</p><script>setTimeout(() => a.textContent = 'two', 1000)</script>";
    s.ok(json!({ "op": "goto", "url": format!("data:text/html,{page}") }));
    writeln!(s.stdin, "{}", json!({ "op": "wait", "text": "two" })).unwrap();
    for signal in ["-STOP", "-CONT", "-STOP", "-CONT"] {
        std::thread::sleep(Duration::from_millis(100));
        let sent = Command::new("kill").args([signal, &s.child.id().to_string()]).status().unwrap();
        assert!(sent.success(), "{signal}");
    }
    let mut waited = String::new();
    s.out.read_line(&mut waited).unwrap();
    assert!(waited.contains(r#""ok":true"#), "{waited}");
    assert_eq!(s.ok(json!({ "op": "text" })), "two");
}

/// A Firefox that navigera starts doesn't write its startup cache: the
/// profile goes with the session, and Firefox 162.0 waits for that write.
fn no_startup_cache(args: &[&str]) {
    let temp = tempfile::tempdir().unwrap();
    let env = ["TMPDIR", "TEMP", "TMP"].map(|name| (name, temp.path()));
    let mut s = Live::start_in(args, &env);
    s.ok(json!({ "op": "goto", "url": "data:text/html,<p>here</p>" }));
    let of = |dir: &std::path::Path| -> Vec<std::path::PathBuf> {
        std::fs::read_dir(dir).map(|d| d.map(|e| e.unwrap().path()).collect()).unwrap_or_default()
    };
    let profile = of(temp.path()).into_iter().find(|p| p.join("user.js").is_file()).expect("Firefox's profile");
    // Firefox writes it right after its start. Its preloaders write files of
    // their own into the same folder, three seconds after the start's work is
    // over: the page is there later than that on a slow machine, and nothing
    // waits for those.
    s.ok(json!({ "op": "wait", "ms": 1500 }));
    let mut written = of(&profile.join("startupCache"));
    written.retain(|file| file.file_name().is_some_and(|name| name.to_string_lossy().starts_with("startupCache")));
    assert!(written.is_empty(), "written: {written:?}");
}

/// One WebDriver BiDi command in a session of its own, ended after it:
/// what the user set in their own Firefox before navigera attaches
/// (Firefox serves one session at a time).
fn bidi_once(port: &str, method: &str, params: Value) {
    use tokio_tungstenite::tungstenite::{self, Message};
    let stream = std::net::TcpStream::connect(("127.0.0.1", port.parse::<u16>().unwrap())).expect("BiDi port");
    stream.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
    let url = format!("ws://127.0.0.1:{port}/session");
    let (mut ws, _) = tungstenite::client::client(url.as_str(), stream).expect("BiDi handshake");
    let mut ask = |id: u64, method: &str, params: Value| {
        let asked = Instant::now();
        ws.send(Message::text(json!({ "id": id, "method": method, "params": params }).to_string())).unwrap();
        loop {
            let Message::Text(text) =
                ws.read().unwrap_or_else(|e| panic!("{method}: no answer from Firefox in {:?}: {e}", asked.elapsed()))
            else {
                continue;
            };
            let v: Value = serde_json::from_str(text.as_str()).unwrap();
            if v["id"] == id {
                assert_eq!(v["type"], "success", "{method}: {v}");
                return;
            }
        }
    };
    ask(1, "session.new", json!({ "capabilities": { "alwaysMatch": {} } }));
    ask(2, method, params);
    ask(3, "session.end", json!({}));
}

/// A Firefox the user started with remote debugging is found by name and
/// by its port, worked in through a window of navigera's own, and left
/// running with the user's tab as it was.
#[test]
fn a_running_firefox_is_attached_to_and_left_running() {
    let Some(firefox) = found("NAVIGERA_FIREFOX") else {
        assert!(!required("NAVIGERA_REQUIRE_FIREFOX"), "NAVIGERA_REQUIRE_FIREFOX is set but no Firefox was found");
        eprintln!("skipped: no Firefox");
        return;
    };
    let site = serve();
    // A home of the user's, with the profile where Firefox keeps profiles.
    let home = std::env::temp_dir().join(format!("nv-ff-home-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    let (var, profiles) = if cfg!(windows) {
        ("APPDATA", home.join("Mozilla").join("Firefox").join("Profiles"))
    } else if cfg!(target_os = "macos") {
        ("HOME", home.join("Library/Application Support/Firefox/Profiles"))
    } else {
        ("HOME", home.join(".mozilla/firefox"))
    };
    let profile = profiles.join("u1.default");
    std::fs::create_dir_all(&profile).unwrap();
    let mut browser = Command::new(&firefox)
        .arg("--remote-debugging-port=0")
        .arg("--profile")
        .arg(&profile)
        // A user's Firefox has this file from an earlier start. Writing it
        // stops Firefox 162.0 for up to 50 s on Windows (Mozilla's bug
        // 2095840).
        .env("MOZ_STARTUP_CACHE", home.join("no-startup-cache").join("file"))
        .args(["--no-remote", "--new-instance", "--headless"])
        .arg(format!("{site}/next.html"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("Firefox starts");
    // The file navigera finds it by, written once the endpoint is up.
    let file = profile.join("WebDriverBiDiServer.json");
    let started = Instant::now();
    let port = loop {
        let port = std::fs::read_to_string(&file)
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .and_then(|v| v["ws_port"].as_u64());
        if let Some(port) = port {
            break port.to_string();
        }
        if started.elapsed() > Duration::from_secs(90) || browser.try_wait().unwrap().is_some() {
            let _ = browser.kill();
            panic!("Firefox wrote no {} in {:?}", file.display(), started.elapsed());
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    // The user's own setting for the site: location blocked.
    let blocked = json!({ "descriptor": { "name": "geolocation" }, "state": "denied", "origin": site });
    bidi_once(&port, "permissions.setPermission", blocked);
    let state = "navigator.permissions.query({ name: 'geolocation' }).then((s) => s.state)";
    let position = "new Promise((ok) => navigator.geolocation.getCurrentPosition(\
                    (p) => ok([p.coords.latitude, p.coords.longitude]), (e) => ok('error ' + e.code), { timeout: 5000 }))";
    let script: Vec<Value> = vec![
        json!({ "id": 1, "op": "status" }),
        json!({ "id": 2, "op": "goto", "url": format!("{site}/") }),
        json!({ "id": 3, "op": "fill", "label": "Name", "value": "Ada" }),
        json!({ "id": 4, "op": "click", "role": "button", "name": "Send" }),
        json!({ "id": 5, "op": "text", "selector": "#out" }),
        // `set geo` lets the page read the position it sets; `off` gives the
        // site back the user's own setting, not "ask".
        json!({ "id": 19, "op": "eval", "expression": state }),
        json!({ "id": 20, "op": "set", "what": "geo", "values": ["52.52", "13.405"] }),
        json!({ "id": 21, "op": "eval", "expression": position }),
        json!({ "id": 22, "op": "set", "what": "geo", "values": ["off"] }),
        json!({ "id": 23, "op": "eval", "expression": state }),
        json!({ "id": 6, "op": "tab-list" }),
        // A rule set before a tab is opened holds that tab's requests too.
        json!({ "id": 29, "op": "route", "pattern": "*/routed*", "body": "mocked" }),
        json!({ "id": 7, "op": "tab-new" }),
        json!({ "id": 8, "op": "tab-list" }),
        // The requests of a tab it opened are its own too.
        json!({ "id": 24, "op": "network", "clear": true }),
        json!({ "id": 25, "op": "goto", "url": format!("{site}/more.html") }),
        json!({ "id": 26, "op": "network", "filter": "/more.html" }),
        json!({ "id": 30, "op": "eval", "expression": "fetch('/routed').then((r) => r.text())" }),
        // A tab its page opens is its own too: listed, and switched to.
        json!({ "id": 10, "op": "tab-select", "index": 0 }),
        // A frame in its tab is its own: the frame's console line is
        // heard and the frame's dialog answered.
        json!({ "id": 16, "op": "eval", "expression": "(document.getElementById('inner').contentWindow.console.log('from the frame'), 1)" }),
        json!({ "id": 17, "op": "eval", "expression": "(document.getElementById('inner').contentWindow.alert('in the frame'), 2)" }),
        json!({ "id": 18, "op": "console" }),
        json!({ "id": 11, "op": "eval", "expression": "(document.body.insertAdjacentHTML('beforeend', '<button onclick=\"window.w = window.open(\\'/next.html\\')\">Pop</button>'), 1)" }),
        json!({ "id": 12, "op": "click", "role": "button", "name": "Pop" }),
        json!({ "id": 13, "op": "wait", "js": "!!window.w && window.w.document.title === 'Next'" }),
        json!({ "id": 14, "op": "tab-list" }),
        json!({ "id": 15, "op": "tab-select", "index": 2 }),
        // And those of a tab its page opened, from when navigera heard of it.
        json!({ "id": 27, "op": "eval", "expression": "fetch('/more.html?from=popup').then((r) => r.status)" }),
        json!({ "id": 28, "op": "network", "filter": "from=popup" }),
        json!({ "id": 31, "op": "eval", "expression": "fetch('/routed?from=popup').then((r) => r.text())" }),
        // With the rules gone, nothing is held: the site answers.
        json!({ "id": 32, "op": "unroute" }),
        json!({ "id": 33, "op": "eval", "expression": "fetch('/routed?from=popup').then((r) => r.status)" }),
        json!({ "id": 9, "op": "quit" }),
    ];
    let home_env: [(&str, &std::path::Path); 1] = [(var, &home)];
    // By name (the profile's file), then by port: the second works only
    // if the first ended its session, since Firefox serves one at a time.
    for (how, args, env) in [
        ("by name", vec!["--attach", "firefox"], &home_env[..]),
        ("by port", vec!["--engine", "firefox", "--attach", port.as_str()], &[][..]),
    ] {
        let a = session_in(&args, env, &script);
        let status = ok(&a, 1);
        assert_eq!(status["engine"], "firefox", "{how}: {status}");
        assert_eq!(ok(&a, 2)["title"], "Fixture", "{how}");
        assert_eq!(ok(&a, 5), "sent Ada s false", "{how}");
        assert_eq!(ok(&a, 19), "denied", "{how}: the setting made before navigera attached did not hold");
        assert_eq!(ok(&a, 21), &json!([52.52, 13.405]), "{how}: the page reads the position set");
        assert_eq!(ok(&a, 23), ok(&a, 19), "{how}: `set geo off` gives the site back the user's own setting");
        // Only what it opened counts: its window, not the user's tab.
        let tabs = |id: u64| ok(&a, id).as_array().map(Vec::len);
        assert_eq!((tabs(6), tabs(8)), (Some(1), Some(2)), "{how}: tabs {} then {}", ok(&a, 6), ok(&a, 8));
        assert_eq!(ok(&a, 17), 2, "{how}: a dialog in a frame");
        let console = ok(&a, 18).to_string();
        assert!(console.contains("from the frame"), "{how}: a frame's console line is not heard: {console}");
        assert_eq!(tabs(14), Some(3), "{how}: a tab the page opened is not listed: {}", ok(&a, 14));
        assert_eq!(ok(&a, 15)["title"], "Next", "{how}");
        let listed = |id: u64| ok(&a, id).as_str().unwrap_or("").to_string();
        assert!(listed(26).contains(" GET 200 Document /more.html"), "{how}: a tab it opened: {}", listed(26));
        assert_eq!(ok(&a, 27), 200, "{how}");
        assert!(
            listed(28).contains(" GET 200 Fetch /more.html?from=popup"),
            "{how}: a tab its page opened: {}",
            listed(28)
        );
        let routed = (ok(&a, 30), ok(&a, 31));
        assert_eq!(routed, (&json!("mocked"), &json!("mocked")), "{how}: the rule in tabs opened after it");
        assert_eq!(ok(&a, 33), 404, "{how}: the rule is gone");
        assert_eq!(ok(&a, 9)["bye"], true, "{how}");
        assert!(browser.try_wait().unwrap().is_none(), "{how}: the user's Firefox was closed");
    }
    // The user's tab is where they left it; navigera's windows are gone.
    let after = [
        json!({ "id": 1, "op": "tab-new" }),
        json!({ "id": 2, "op": "eval", "expression": "1 + 1" }),
        json!({ "id": 3, "op": "quit" }),
    ];
    let a = session_in(&["--engine", "firefox", "--attach", &port], &[], &after);
    assert_eq!(ok(&a, 2), 2);
    let _ = browser.kill();
    let _ = browser.wait();
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn safari_over_safaridriver_reads_acts_and_navigates() {
    if !cfg!(target_os = "macos") || !required("NAVIGERA_SAFARI") {
        assert!(!required("NAVIGERA_REQUIRE_SAFARI"), "NAVIGERA_REQUIRE_SAFARI is set but Safari is not enabled here");
        eprintln!("skipped: Safari runs on macOS with NAVIGERA_SAFARI=1");
        return;
    }
    scenario(&["--engine", "safari"], "safari");
    refs(&["--engine", "safari"], "safari");
    more_ops(&["--engine", "safari"], "safari", false);
    nav_clicks(&["--engine", "safari"], "safari");
    hash_links(&["--engine", "safari"], "safari");
    lone_surrogates(&["--engine", "safari"], "safari");
}

/// A chromedriver of the test's own, ended with it.
struct Driver {
    child: std::process::Child,
    url: String,
    caps: String,
}

impl Drop for Driver {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            extern "C" {
                fn kill(pid: i32, sig: i32) -> i32;
            }
            // SAFETY: kill(2) on the process group the driver was started in.
            unsafe {
                kill(-(self.child.id() as i32), 9);
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// chromedriver on a free port, for the `--webdriver` scenarios.
fn chromedriver() -> Option<Driver> {
    let Some(exe) = found("CHROMEDRIVER") else {
        assert!(
            !required("NAVIGERA_REQUIRE_CHROMEDRIVER"),
            "NAVIGERA_REQUIRE_CHROMEDRIVER is set but no chromedriver was found"
        );
        eprintln!("skipped: no chromedriver");
        return None;
    };
    let mut opts = json!({ "args": ["--headless=new", "--no-sandbox", "--disable-gpu"] });
    if let Ok(bin) = std::env::var("CHROME_BIN") {
        opts["binary"] = json!(bin);
    }
    let caps = json!({ "browserName": "chrome", "goog:chromeOptions": opts }).to_string();
    let started = Instant::now();
    loop {
        // Kept from the other test here, whose chromedriver would end with
        // that test. When any other program takes it before chromedriver
        // does, chromedriver ends and gets another.
        let held = navigera::port::FreePort::pick().unwrap();
        let port = held.number();
        let mut cmd = Command::new(&exe);
        cmd.arg(format!("--port={port}")).arg("--disable-build-check").stdout(Stdio::null()).stderr(Stdio::null());
        // Its own process group: a wrapper script's chromedriver goes with it.
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
        let child = cmd.spawn().expect("chromedriver starts");
        let mut driver = Driver { child, url: format!("http://127.0.0.1:{port}"), caps: caps.clone() };
        while driver.child.try_wait().unwrap().is_none() {
            if says_ready(port) {
                return Some(driver);
            }
            assert!(started.elapsed() < Duration::from_secs(20), "chromedriver did not listen");
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(started.elapsed() < Duration::from_secs(20), "chromedriver ended as it started");
    }
}

/// A driver answers on this port. That something takes the connection is not
/// enough: a try at a port nobody listens on can be connected to itself.
fn says_ready(port: u16) -> bool {
    let Ok(mut c) = std::net::TcpStream::connect(("127.0.0.1", port)) else { return false };
    let _ = c.set_read_timeout(Some(Duration::from_secs(2)));
    let ask = format!("GET /status HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    let mut said = String::new();
    c.write_all(ask.as_bytes()).is_ok() && {
        let _ = c.read_to_string(&mut said);
        said.starts_with("HTTP/1.1 200")
    }
}

#[test]
fn a_webdriver_server_is_driven_over_classic_webdriver() {
    let Some(driver) = chromedriver() else { return };
    let args = ["--webdriver", &driver.url, "--capabilities", &driver.caps];
    scenario(&args, "webdriver");
    refs(&args, "webdriver classic");
    more_ops(&args, "webdriver", false);
    nav_clicks(&args, "webdriver");
    hash_links(&args, "webdriver classic");
    lone_surrogates(&args, "webdriver");
    walk_matches_its_reference(&args, "webdriver classic");
    reads_again(&args, "webdriver classic");
    login_in_an_address(&args, "webdriver classic");
    screencast_ops(&args, "webdriver classic", Some("add --bidi"));
    viewport_back(&args, "webdriver classic");
    viewport_back_per_window(&args, "webdriver classic");
    error_pages(&args, "webdriver classic", true, false);
}

#[test]
fn a_webdriver_server_is_driven_over_bidi() {
    let Some(driver) = chromedriver() else { return };
    let args = ["--webdriver", &driver.url, "--bidi", "--capabilities", &driver.caps];
    scenario(&args, "webdriver");
    refs(&args, "webdriver bidi");
    more_ops(&args, "webdriver", true);
    nav_clicks(&args, "webdriver");
    hash_links(&args, "webdriver bidi");
    lone_surrogates(&args, "webdriver");
    walk_matches_its_reference(&args, "webdriver bidi");
    reads_again(&args, "webdriver bidi");
    login_in_an_address(&args, "webdriver bidi");
    network_ops(&args, "webdriver bidi", false);
    screencast_ops(&args, "webdriver bidi", None);
    viewport_back(&args, "webdriver bidi");
    error_pages(&args, "webdriver bidi", true, true);
}
