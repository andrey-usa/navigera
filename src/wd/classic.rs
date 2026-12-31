//! Classic W3C WebDriver over HTTP: Safari through `safaridriver`, and any
//! WebDriver server (`--webdriver <url>`: geckodriver, chromedriver,
//! msedgedriver, a Selenium Grid). With `--bidi` the session asks for a
//! `webSocketUrl` and runs over BiDi instead (see [`super::bidi`]).
//!
//! The HTTP client is a few lines over one kept-alive TCP connection: the
//! driver is on this machine or a network next to it, and no crate is
//! needed for that.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::Stdio;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};

use super::{wrap, Wait, Watch, Wire, CONSOLE_HOOK, DIALOG_HOOK, LISTEN};
use crate::owned::Owned;

/// The key WebDriver names an element reference by.
const ELEMENT_KEY: &str = "element-6066-11e4-a52e-4f735466cecf";

/// How long after an action a navigation it starts must have begun (the
/// page's `beforeunload`) to be waited for.
const NAV_WATCH: Duration = Duration::from_millis(50);

/// Before an action: a flag the page's `beforeunload` sets, so a
/// navigation the action starts can be told from none (Safari's driver
/// answers before such a navigation is under way).
const ARM_LEAVE: &str = "const K = Symbol.for('navigera.leaving'); window[K] = false; \
    if (!window[Symbol.for('navigera.leaveHook')]) { window[Symbol.for('navigera.leaveHook')] = true; \
    window.addEventListener('beforeunload', () => { window[K] = true; }, true); }";

/// After it: whether the page is the same one (`same`), on its way out
/// (`leaving`) or a new document (`new`), and its readyState.
const LEAVE_STATE: &str = "const K = Symbol.for('navigera.leaving'); \
    return [K in window ? (window[K] ? 'leaving' : 'same') : 'new', document.readyState];";

/// The most an answer may hold (a full-page screenshot of a long page).
const BODY_MAX: usize = 256 << 20;

/// The most values (numbers, strings, lists, ...) an answer may hold: each
/// costs 32 bytes or more once parsed, whatever it took on the wire, so
/// an answer of two-byte values would grow sixteen times. The largest
/// page tree read (400,000 nodes, some 30 values a node in the
/// snapshot's columns) holds about a third of this.
const VALUES_MAX: usize = 32_000_000;

/// Whether JSON `text` holds at most `max` values, counted without
/// parsing it: every value but the first follows a `,`, a `:`, a `[` or
/// a `{`, and the three counted here are enough to bound them.
fn values_within(text: &str, max: usize) -> bool {
    // A value takes a byte at least: a short answer is not read twice.
    if text.len() <= max {
        return true;
    }
    let (mut count, mut quoted, mut escaped) = (0usize, false, false);
    for &b in text.as_bytes() {
        if quoted {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                quoted = false;
            }
        } else if b == b'"' {
            quoted = true;
        } else if matches!(b, b',' | b'[' | b'{') {
            count += 1;
            if count > max {
                return false;
            }
        }
    }
    true
}

/// `n` more bytes of an answer's body, kept as they arrive: a server that
/// names a size and sends nothing costs no memory.
fn body_part(r: &mut impl BufRead, body: &mut Vec<u8>, n: usize) -> Result<()> {
    if r.by_ref().take(n as u64).read_to_end(body)? < n {
        bail!("the connection closed in the answer's body");
    }
    Ok(())
}

/// In safaridriver's "session not created" when Safari did not answer it
/// in time: "The session timed out while connecting to a Safari instance."
const SAFARI_SLOW_START: &str = "timed out while connecting to a Safari instance";

/// The most an answer's status line and headers may hold together, and
/// the most one chunk's size line and trailers may.
const HEAD_MAX: usize = 64 << 10;

/// A WebDriver server: where it is, and the connection to it.
struct Http {
    host: String,
    /// `/wd/hub` for a grid, empty for a driver.
    base: String,
    auth: Option<String>,
    conn: Option<BufReader<Timed>>,
}

impl Http {
    fn new(url: &str) -> Result<Self> {
        let rest = url.strip_prefix("http://").ok_or_else(|| {
            if url.starts_with("https://") {
                anyhow!("--webdriver {}: https:// servers are not served yet; run a local tunnel to it, or use the server's http:// address", mask(url))
            } else {
                anyhow!("--webdriver {}: give the server's http:// URL, like http://127.0.0.1:4444", mask(url))
            }
        })?;
        let (authority, path) = match rest.find('/') {
            Some(i) => (&rest[..i], rest[i..].trim_end_matches('/')),
            None => (rest, ""),
        };
        let (auth, host) = match authority.rsplit_once('@') {
            Some((user, host)) => {
                use base64::Engine;
                (Some(base64::engine::general_purpose::STANDARD.encode(user)), host)
            }
            None => (None, authority),
        };
        Ok(Self { host: host.to_string(), base: path.to_string(), auth, conn: None })
    }

    fn stream(&mut self, timeout: Duration) -> Result<&mut BufReader<Timed>> {
        if self.conn.is_none() {
            let addr = std::net::ToSocketAddrs::to_socket_addrs(&self.host)
                .with_context(|| format!("WebDriver server {}", self.host))?
                .next()
                .ok_or_else(|| anyhow!("WebDriver server {}: no address", self.host))?;
            let s = TcpStream::connect_timeout(&addr, timeout.min(Duration::from_secs(10)))
                .with_context(|| format!("could not connect to the WebDriver server at {}", self.host))?;
            s.set_nodelay(true).ok();
            self.conn = Some(BufReader::new(Timed { stream: s, until: Instant::now() }));
        }
        let conn = self.conn.as_mut().unwrap();
        // The whole answer is due by then, however it is cut up.
        conn.get_mut().until = Instant::now() + timeout;
        conn.get_ref().stream.set_write_timeout(Some(timeout)).ok();
        Ok(conn)
    }

    /// The kept connection is no good for another request: the server has
    /// closed it by now (or sent something nobody asked for). Looked at
    /// before each request, so a request isn't sent into nothing.
    fn drop_a_closed_connection(&mut self) {
        let Some(conn) = &self.conn else { return };
        let stream = &conn.get_ref().stream;
        let quiet = conn.buffer().is_empty()
            && stream.set_nonblocking(true).is_ok()
            && matches!(stream.peek(&mut [0]), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock);
        if !quiet || stream.set_nonblocking(false).is_err() {
            self.conn = None;
        }
    }

    /// One request; the answer's `value`. When a kept connection ends just
    /// as the request is sent, the server was closing it: the request goes
    /// out once more, on a new one. On a new connection it did arrive, so
    /// it isn't sent again: a click stays one click.
    fn request(&mut self, method: &str, path: &str, body: Option<&Value>, timeout: Duration) -> Result<Value> {
        let body = body.map(|b| b.to_string());
        let mut head =
            format!("{method} {}{path} HTTP/1.1\r\nHost: {}\r\nAccept: application/json\r\n", self.base, self.host);
        if let Some(a) = &self.auth {
            head.push_str(&format!("Authorization: Basic {a}\r\n"));
        }
        match &body {
            Some(b) => head.push_str(&format!(
                "Content-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\n\r\n",
                b.len()
            )),
            None => head.push_str("Content-Length: 0\r\n\r\n"),
        }
        self.drop_a_closed_connection();
        loop {
            let kept = self.conn.is_some();
            let conn = self.stream(timeout)?;
            let sent = conn.get_mut().stream.write_all(head.as_bytes()).and_then(|_| match &body {
                Some(b) => conn.get_mut().stream.write_all(b.as_bytes()),
                None => Ok(()),
            });
            if sent.is_err() {
                self.conn = None;
                if kept {
                    continue;
                }
            }
            sent.with_context(|| format!("{method} {path}: the WebDriver server took no request"))?;
            // The end, or on Windows an error that says the same.
            let over = match self.conn.as_mut().unwrap().fill_buf() {
                Ok(bytes) => bytes.is_empty(),
                Err(e) => {
                    use std::io::ErrorKind::{BrokenPipe, ConnectionAborted, ConnectionReset};
                    matches!(e.kind(), BrokenPipe | ConnectionAborted | ConnectionReset)
                }
            };
            if over {
                self.conn = None;
                if kept {
                    continue;
                }
                bail!("{method} {path}: the WebDriver server closed the connection and gave no answer; look at its log, or start it again");
            }
            match read_response(self.conn.as_mut().unwrap()) {
                Ok((status, text, keep)) => {
                    if !keep {
                        self.conn = None;
                    }
                    if !values_within(&text, VALUES_MAX) {
                        bail!(
                            "{method} {path}: the answer holds over {} million values: too many to read at once",
                            VALUES_MAX / 1_000_000
                        );
                    }
                    let v: Value = serde_json::from_str(&text).map_err(|_| {
                        anyhow!(
                            "{method} {path}: the WebDriver server answered {status} with no JSON: {}",
                            text.chars().take(200).collect::<String>()
                        )
                    })?;
                    let mut v = v;
                    let value = v.get_mut("value").map(Value::take).unwrap_or(Value::Null);
                    if status >= 400 || value.get("error").is_some_and(|e| e.is_string()) {
                        let code = value["error"].as_str().unwrap_or("error");
                        let msg = value["message"].as_str().unwrap_or("");
                        bail!("{code}: {}", msg.lines().next().unwrap_or(msg));
                    }
                    return Ok(value);
                }
                Err(e) => {
                    self.conn = None;
                    return Err(e.context(format!("{method} {path}")));
                }
            }
        }
    }
}

/// The server's side of the connection, read against one time for the
/// whole answer: a server that sends a byte now and then cannot hold a
/// request past its timeout (a timeout per read let it).
struct Timed {
    stream: TcpStream,
    until: Instant,
}

impl Read for Timed {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let left = self.until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "the answer did not end within the timeout"));
        }
        self.stream.set_read_timeout(Some(left))?;
        self.stream.read(buf)
    }
}

/// The URL as shown: any user and key in it masked.
pub fn mask(url: &str) -> String {
    // A query can carry a token (a cloud grid's endpoint): hidden whole.
    let (url, query) = match url.split_once('?') {
        Some((before, _)) => (before, "?***"),
        None => (url, ""),
    };
    match (url.find("://"), url.rfind('@')) {
        (Some(s), Some(at)) if at > s => format!("{}://***@{}{query}", &url[..s], &url[at + 1..]),
        _ => format!("{url}{query}"),
    }
}

/// One line of an answer's head or chunk framing, within what is left of
/// `budget`: a server that never ends a line, or never ends its headers,
/// costs an error instead of memory.
fn head_line(r: &mut impl BufRead, line: &mut String, budget: &mut usize) -> Result<usize> {
    line.clear();
    let n = r.by_ref().take(*budget as u64 + 1).read_line(line)?;
    if n > *budget {
        bail!("the answer's headers are over {} KB", HEAD_MAX >> 10);
    }
    *budget -= n;
    Ok(n)
}

/// (status, body, keep-alive) of one HTTP/1.1 answer.
fn read_response(r: &mut impl BufRead) -> Result<(u16, String, bool)> {
    let mut line = String::new();
    let mut budget = HEAD_MAX;
    if head_line(r, &mut line, &mut budget)? == 0 {
        bail!("the connection closed before an answer");
    }
    let status: u16 = line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| anyhow!("not an HTTP answer: {:?}", line.chars().take(200).collect::<String>()))?;
    let (mut length, mut chunked, mut keep) = (None, false, !line.starts_with("HTTP/1.0"));
    loop {
        if head_line(r, &mut line, &mut budget)? == 0 {
            bail!("the connection closed in the answer's headers");
        }
        let l = line.trim_end();
        if l.is_empty() {
            break;
        }
        if let Some((k, v)) = l.split_once(':') {
            let v = v.trim();
            match k.trim().to_ascii_lowercase().as_str() {
                "content-length" => length = v.parse::<usize>().ok(),
                "transfer-encoding" => chunked = v.eq_ignore_ascii_case("chunked"),
                "connection" => keep = !v.eq_ignore_ascii_case("close"),
                _ => {}
            }
        }
    }
    let mut body = Vec::new();
    if chunked {
        loop {
            // Each chunk's framing has its own budget: a large answer in
            // small chunks is fine, an endless size line is not.
            budget = HEAD_MAX;
            if head_line(r, &mut line, &mut budget)? == 0 {
                bail!("the connection closed in the answer's body");
            }
            let size = usize::from_str_radix(line.trim().split(';').next().unwrap_or("0"), 16)
                .map_err(|_| anyhow!("bad chunk size {:?}", line.chars().take(200).collect::<String>()))?;
            if size == 0 {
                // Trailers, if any, up to the empty line.
                while head_line(r, &mut line, &mut budget)? > 0 && !line.trim_end().is_empty() {}
                break;
            }
            if size > BODY_MAX - body.len() {
                bail!("the answer is over {} MB", BODY_MAX >> 20);
            }
            body_part(r, &mut body, size)?;
            head_line(r, &mut line, &mut budget)?;
        }
    } else if let Some(n) = length {
        if n > BODY_MAX {
            bail!("the answer is over {} MB", BODY_MAX >> 20);
        }
        body_part(r, &mut body, n)?;
    } else {
        r.take(BODY_MAX as u64).read_to_end(&mut body)?;
        keep = false;
    }
    // Without a second copy of a large answer when it is UTF-8, as JSON is.
    let text = String::from_utf8(body).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned());
    Ok((status, text, keep))
}

/// A WebDriver session: the server, the session id, the driver process
/// navigera started (safaridriver), and what the browser said it is.
pub struct Session {
    http: Http,
    id: String,
    caps: Value,
    endpoint: String,
    driver: Option<Owned>,
    ended: bool,
}

impl Session {
    fn new(
        mut http: Http,
        endpoint: String,
        mut caps: Value,
        driver: Option<Owned>,
        timeout: Duration,
    ) -> Result<Self> {
        let (id, caps) = Self::open(&mut http, &mut caps, timeout)?;
        Ok(Self { http, id, caps, endpoint, driver, ended: false })
    }

    /// A new session: its id and the capabilities the server answered with.
    fn open(http: &mut Http, caps: &mut Value, timeout: Duration) -> Result<(String, Value)> {
        let bound = timeout.max(Duration::from_secs(60));
        let body = json!({ "capabilities": { "alwaysMatch": caps } });
        let v = match http.request("POST", "/session", Some(&body), bound) {
            // A driver that doesn't take the prompt behavior: its own default.
            Err(e) if format!("{e:#}").contains("nhandledPromptBehavior") => {
                if let Some(c) = caps.as_object_mut() {
                    c.remove("unhandledPromptBehavior");
                }
                http.request("POST", "/session", Some(&json!({ "capabilities": { "alwaysMatch": caps } })), bound)
            }
            // safaridriver gives up on a Safari that is slow to start (a
            // cold one on a busy Mac); by then Safari is up, and asking
            // again gets the session.
            Err(e) if format!("{e:#}").contains(SAFARI_SLOW_START) => {
                http.request("POST", "/session", Some(&body), bound)
            }
            other => other,
        }
        .context("the WebDriver server refused a session")?;
        let id = v["sessionId"].as_str().ok_or_else(|| anyhow!("the WebDriver server gave no session id"))?.to_string();
        Ok((id, v["capabilities"].clone()))
    }

    fn cmd(&mut self, method: &str, path: &str, body: Option<Value>, timeout: Duration) -> Result<Value> {
        let path = format!("/session/{}{path}", self.id);
        self.http.request(method, &path, body.as_ref(), timeout)
    }

    pub fn describe(&self) -> Value {
        json!({
            "name": self.caps["browserName"].as_str().unwrap_or(""),
            "version": self.caps["browserVersion"].as_str().unwrap_or(""),
            "platform": self.caps["platformName"].as_str().unwrap_or(""),
        })
    }

    pub fn endpoint(&self) -> String {
        self.endpoint.clone()
    }

    pub fn end(&mut self) {
        if !self.ended {
            self.ended = true;
            let _ = self.http.request("DELETE", &format!("/session/{}", self.id), None, Duration::from_secs(10));
        }
        self.driver = None;
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.end();
    }
}

/// What [`PICK_FORM`] throws on a page that may not make a function from
/// text (its CSP), so the caller tries the forms one by one.
const NO_FUNCTION: &str = "navigera: no Function here";

/// `eval`'s forms (function bodies) parsed in the page without running,
/// and the first that parses run, once. When none parses: the error of the
/// source as written (the second form), which names the user's own text.
const PICK_FORM: &str = r#"const forms = arguments[0];
const errors = [];
for (const form of forms) {
    let fn;
    try { fn = new Function(form); } catch (e) {
        if (e instanceof SyntaxError) { errors.push(e); continue; }
        throw new Error('navigera: no Function here (' + e + ')');
    }
    return fn.call(this);
}
throw errors[1] || errors[0];"#;

/// Start `exe` (a WebDriver server that takes `--port`) and wait until it
/// answers `/status`. One that exits before it serves is started again on
/// another port, three tries in all: another program can take the port
/// before the driver does, and safaridriver once exited with
/// status 1 at a test's second session, the first one's just ended (macOS
/// runner, nothing printed: its output was not read then). What it printed
/// last is in the error when every try fails.
fn start_driver(exe: &str, args: &[String], timeout: Duration) -> Result<(Owned, String)> {
    let started = Instant::now();
    let bound = timeout.max(Duration::from_secs(20));
    let mut tries = 0u32;
    loop {
        tries += 1;
        match start_driver_once(exe, args, started, bound) {
            Ok(served) => return Ok(served),
            Err(Start::Exited(e)) if tries < 3 && started.elapsed() + Duration::from_secs(1) < bound => {
                crate::timing::log(&format!("[webdriver] {e:#}; starting it again"));
                std::thread::sleep(Duration::from_millis(250) * tries);
            }
            Err(Start::Exited(e) | Start::Failed(e)) => return Err(e),
        }
    }
}

/// How one start of a driver went wrong: it exited before it served (worth
/// another try), or anything else.
enum Start {
    Exited(anyhow::Error),
    Failed(anyhow::Error),
}

fn start_driver_once(exe: &str, args: &[String], started: Instant, bound: Duration) -> Result<(Owned, String), Start> {
    let held = crate::port::FreePort::pick().map_err(Start::Failed)?;
    let port = held.number();
    let mut cmd = std::process::Command::new(exe);
    cmd.arg(format!("--port={port}")).args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
    let mut child =
        Owned::spawn_tied(&mut cmd).with_context(|| format!("could not start {exe}")).map_err(Start::Failed)?;
    // Read for as long as it runs, so a talkative driver never blocks on a
    // full pipe; the last lines are kept for an error.
    let said = std::sync::Arc::new(std::sync::Mutex::new(Tail::default()));
    if let Some(err) = child.take_stderr() {
        let said = std::sync::Arc::clone(&said);
        std::thread::spawn(move || {
            for line in BufReader::new(err).lines() {
                let Ok(line) = line else { break };
                said.lock().unwrap_or_else(|e| e.into_inner()).push(&line);
            }
            said.lock().unwrap_or_else(|e| e.into_inner()).done = true;
        });
    }
    let url = format!("http://127.0.0.1:{port}");
    let mut http = Http::new(&url).map_err(Start::Failed)?;
    loop {
        if let Some(status) = child.exited() {
            // Its last lines may still be on their way through the pipe.
            let until = Instant::now() + Duration::from_millis(200);
            while !said.lock().unwrap_or_else(|e| e.into_inner()).done && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(10));
            }
            let text = said.lock().unwrap_or_else(|e| e.into_inner()).text();
            let printed = if text.is_empty() { " and printed nothing".to_string() } else { format!(": {text}") };
            return Err(Start::Exited(anyhow!("{exe} exited ({status}) before it served WebDriver{printed}")));
        }
        if let Ok(v) = http.request("GET", "/status", None, Duration::from_secs(2)) {
            if v["ready"].as_bool() != Some(false) {
                return Ok((child, url));
            }
        }
        if started.elapsed() > bound {
            return Err(Start::Failed(anyhow!("{exe} did not answer on port {port} in {} s", bound.as_secs())));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The last lines a driver printed: ten at most, each cut at 300 bytes.
#[derive(Default)]
struct Tail {
    lines: std::collections::VecDeque<String>,
    done: bool,
}

impl Tail {
    fn push(&mut self, line: &str) {
        let line = line.trim_end();
        if line.is_empty() {
            return;
        }
        let mut cut = line.len().min(300);
        while !line.is_char_boundary(cut) {
            cut -= 1;
        }
        if self.lines.len() == 10 {
            self.lines.pop_front();
        }
        self.lines.push_back(line[..cut].to_string());
    }

    fn text(&self) -> String {
        self.lines.iter().map(String::as_str).collect::<Vec<_>>().join(" / ")
    }
}

/// Safari through safaridriver (macOS). `preview`: Safari Technology
/// Preview's own driver. Capabilities may add `platformName: "iOS"` with
/// `safari:useSimulator` or a device (Apple's own capabilities).
pub fn launch_safari(
    preview: bool,
    exe: Option<&str>,
    caps: Value,
    bidi: bool,
    timeout: Duration,
) -> Result<Box<dyn Wire>> {
    let default = if preview {
        "/Applications/Safari Technology Preview.app/Contents/MacOS/safaridriver"
    } else {
        "/usr/bin/safaridriver"
    };
    let exe = exe.unwrap_or(default);
    if !std::path::Path::new(exe).exists() {
        bail!(
            "{exe} is not here: Safari's driver ships with macOS (Safari Technology Preview has its own); \
             on another system, drive a Mac's safaridriver with --webdriver http://<mac>:<port>"
        );
    }
    let (child, url) = start_driver(exe, &[], timeout).map_err(|e| {
        e.context("safaridriver did not start: run `safaridriver --enable` once (it asks for an administrator password), and turn on Develop > Allow Remote Automation in Safari")
    })?;
    let mut always = json!({ "browserName": if preview { "Safari Technology Preview" } else { "safari" } });
    if let (Some(a), Some(extra)) = (always.as_object_mut(), caps.as_object()) {
        for (k, v) in extra {
            a.insert(k.clone(), v.clone());
        }
    }
    start(Http::new(&url)?, url, always, bidi, Some(child), timeout)
}

/// Any WebDriver server at `url`.
pub fn connect(url: &str, caps: Value, bidi: bool, timeout: Duration) -> Result<Box<dyn Wire>> {
    start(Http::new(url)?, mask(url), caps, bidi, None, timeout)
}

fn start(
    http: Http,
    endpoint: String,
    mut caps: Value,
    bidi: bool,
    driver: Option<Owned>,
    timeout: Duration,
) -> Result<Box<dyn Wire>> {
    if let Some(a) = caps.as_object_mut() {
        // Prompts stay open for navigera to answer by the session's policy
        // (a driver that accepts them itself would answer before it).
        a.entry("unhandledPromptBehavior").or_insert(json!("ignore"));
        if bidi {
            a.insert("webSocketUrl".into(), json!(true));
        }
    }
    let session = Session::new(http, endpoint, caps, driver, timeout)?;
    if bidi {
        let Some(ws) = session.caps["webSocketUrl"].as_str().map(str::to_string) else {
            bail!(
                "--bidi: this browser's driver gave no BiDi endpoint (no webSocketUrl in its capabilities); drop --bidi to use classic WebDriver"
            );
        };
        return Ok(Box::new(super::bidi::Bidi::over(session, &ws, timeout)?));
    }
    let window = String::new();
    let mut me = Classic {
        s: session,
        window,
        accept_dialogs: true,
        prompt_text: None,
        dialogs: Vec::new(),
        own_size: Vec::new(),
    };
    me.window =
        me.s.cmd("GET", "/window", None, timeout).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default();
    Ok(Box::new(me))
}

/// A classic session's ops.
pub struct Classic {
    s: Session,
    window: String,
    accept_dialogs: bool,
    prompt_text: Option<String>,
    dialogs: Vec<Value>,
    /// Each window `set viewport` or `set device` sized, in order, given its
    /// own size back at `off`. Per window: a server may open a tab as a
    /// window of its own.
    own_size: Vec<OwnSize>,
}

impl Classic {
    /// The page's size and its window's, both as the page has them.
    fn sizes(&mut self) -> Result<((i64, i64), (i64, i64))> {
        let body = json!({ "script": SIZES, "args": [] });
        let v = self.s.cmd("POST", "/execute/sync", Some(body), Duration::from_secs(10))?;
        let side = |i: usize| v[i].as_i64().unwrap_or(0);
        Ok(((side(0), side(1)), (side(2), side(3))))
    }

    /// [`Wire::evaluate`] where the page may not parse a script itself: each
    /// form run in turn while the driver says it did not parse. (chromedriver
    /// words it "Unexpected token", the others "SyntaxError".)
    fn evaluate_by_words(&mut self, forms: &[String], timeout: Duration) -> Result<Value> {
        let unparsed = |e: &anyhow::Error| {
            let said = format!("{e:#}").to_ascii_lowercase();
            said.contains("syntax") || said.contains("unexpected token") || said.contains("unexpected identifier")
        };
        let mut first = None;
        for form in forms {
            let body = json!({ "script": form, "args": [] });
            match self.with_dialogs(|s| s.cmd("POST", "/execute/sync", Some(body.clone()), timeout)) {
                Err(e) if unparsed(&e) => {
                    first.get_or_insert(e);
                }
                other => return other,
            }
        }
        Err(first.unwrap_or_else(|| anyhow!("the script did not parse")))
    }

    /// Run `body` with this session's dialog policy: a dialog that blocks
    /// the command is answered, and the command sent again once.
    fn with_dialogs<T>(&mut self, mut body: impl FnMut(&mut Session) -> Result<T>) -> Result<T> {
        for _ in 0..3 {
            match body(&mut self.s) {
                Err(e) if format!("{e:#}").contains("unexpected alert open") => {
                    let text = self.s.cmd("GET", "/alert/text", None, Duration::from_secs(5)).ok();
                    let message = text.as_ref().and_then(Value::as_str).unwrap_or("").to_string();
                    if let Some(t) = &self.prompt_text {
                        let _ = self.s.cmd("POST", "/alert/text", Some(json!({ "text": t })), Duration::from_secs(5));
                    }
                    let answer = if self.accept_dialogs { "/alert/accept" } else { "/alert/dismiss" };
                    let _ = self.s.cmd("POST", answer, Some(json!({})), Duration::from_secs(5));
                    self.dialogs.push(json!({ "message": message, "accepted": self.accept_dialogs }));
                }
                other => return other,
            }
        }
        body(&mut self.s)
    }

    /// The page hooks a classic session can't preload: installed in the
    /// document there is now.
    fn hook(&mut self) {
        let script = format!("({LISTEN})(); ({CONSOLE_HOOK})(); ({DIALOG_HOOK})(arguments[0], arguments[1]);");
        let body = json!({ "script": script, "args": [self.accept_dialogs, self.prompt_text] });
        let _ = self.s.cmd("POST", "/execute/sync", Some(body), Duration::from_secs(10));
    }
}

/// The size a window had before it was sized for a viewport.
#[derive(Clone)]
struct OwnSize {
    /// Its handle.
    window: String,
    /// `None`: the server would not say.
    outer: Option<(i64, i64)>,
    /// The size its page had.
    page: (i64, i64),
    /// What the browser's own bars take of the window, measured at that
    /// size: below its least one Chrome tells the page of a wider window
    /// than it has.
    bars: (i64, i64),
}

/// How long the page's size must stay the same to count as the one that the
/// window's new size gives. Only a size other than the one asked for is
/// waited on.
const SIZE_SETTLED: Duration = Duration::from_millis(400);

/// The page's size and its window's, both as the page has them.
const SIZES: &str = "return [window.innerWidth, window.innerHeight, window.outerWidth, window.outerHeight];";

/// The page's size once it is `want`, or has stayed as it is for `settled`.
/// The page hears of a new size a moment after the window has it (seen on
/// macOS: 800x800 for 800x600), so one that is wrong is read again. `settled`
/// is so many looks in a row, not a time: a machine that stands still between
/// two of them has not seen the page stay as it is.
fn page_size(want: (i64, i64), settled: Duration, mut look: impl FnMut() -> Result<(i64, i64)>) -> Result<(i64, i64)> {
    const LOOKS: u32 = 20;
    let (mut page, mut same) = (look()?, 0);
    while page != want && same < LOOKS {
        std::thread::sleep(settled / LOOKS);
        let now = look()?;
        same = if now == page { same + 1 } else { 0 };
        page = now;
    }
    Ok(page)
}

/// Size a window so that its page has the size `want`; gives the page's size
/// at the end. `ask` sizes the window, if it is given a size, and reads the
/// page's.
///
/// The command sizes the window, and the page has that less the browser's
/// own `bars`, so they are added. They come from one look at the page: the
/// window's size from the driver and the page's from the page are of two
/// moments, and a page that had not heard yet of a window given back its
/// own size passed for one that has the size asked for.
fn size_window(
    want: (i64, i64),
    bars: (i64, i64),
    settled: Duration,
    mut ask: impl FnMut(Option<(i64, i64)>) -> Result<(i64, i64)>,
) -> Result<(i64, i64)> {
    let mut to = (want.0 + bars.0, want.1 + bars.1);
    let mut page = want;
    for _ in 0..4 {
        let mut size = Some(to);
        page = page_size(want, settled, || ask(size.take()))?;
        if page == want {
            break;
        }
        to = (to.0 + want.0 - page.0, to.1 + want.1 - page.1);
    }
    Ok(page)
}

impl Wire for Classic {
    fn describe(&self) -> Value {
        self.s.describe()
    }

    fn navigate(&mut self, url: &str, _wait: Wait, timeout: Duration) -> Result<()> {
        self.with_dialogs(|s| s.cmd("POST", "/url", Some(json!({ "url": url })), timeout))?;
        self.hook();
        Ok(())
    }

    fn call(&mut self, function: &str, args_json: &str, timeout: Duration) -> Result<String> {
        // The page's hooks first: a document loaded since the last call has
        // none yet (each returns at once when it is there).
        let script = format!(
            "const done = arguments[arguments.length - 1]; \
             try {{ ({LISTEN})(); ({CONSOLE_HOOK})(); ({DIALOG_HOOK})(arguments[1], arguments[2]); }} catch (_) {{}} \
             ({})(arguments[0]).then(done, (e) => done(JSON.stringify({{ err: String(e && e.message || e) }})));",
            wrap(function)
        );
        let body = json!({ "script": script, "args": [args_json, self.accept_dialogs, self.prompt_text] });
        let v = self
            .with_dialogs(|s| s.cmd("POST", "/execute/async", Some(body.clone()), timeout + Duration::from_secs(1)))?;
        match v {
            Value::String(s) => Ok(s),
            other => bail!("the page's answer was not text ({other})"),
        }
    }

    fn evaluate(&mut self, source: &str, timeout: Duration) -> Result<Value> {
        // As on Chrome: an expression first (an arrow function is called);
        // statements as a function body, `return` giving the answer; then
        // as an async one, for `await`. A promise the script returns is
        // waited for (WebDriver's own rule).
        let forms = [
            format!("return {};", crate::cdp::page::call_if_function(source)),
            source.to_string(),
            format!("return (async () => {{\n{source}\n}})();"),
        ];
        // The page parses each form without running it and runs the first
        // that parses, once: a SyntaxError the code throws as it runs
        // (`JSON.parse`, an invalid selector) is its answer, not a reason
        // to run it again in the next form. The driver's error has nothing
        // to tell the two apart by.
        let pick = json!({ "script": PICK_FORM, "args": [forms] });
        let answer = match self.with_dialogs(|s| s.cmd("POST", "/execute/sync", Some(pick.clone()), timeout)) {
            // A page whose policy forbids `Function`: each form is tried
            // in turn, told apart by the driver's words.
            Err(e) if format!("{e:#}").contains(NO_FUNCTION) => self.evaluate_by_words(&forms, timeout),
            other => other,
        };
        answer.map(|v| match v {
            Value::Object(ref o) if o.contains_key(ELEMENT_KEY) => json!("<element>"),
            v => v,
        })
    }

    fn actions(&mut self, actions: Value) -> Result<()> {
        let _ = self.s.cmd(
            "POST",
            "/execute/sync",
            Some(json!({ "script": ARM_LEAVE, "args": [] })),
            Duration::from_secs(10),
        );
        let body = json!({ "actions": actions });
        self.with_dialogs(|s| s.cmd("POST", "/actions", Some(body.clone()), Duration::from_secs(30)))?;
        let _ = self.s.cmd("DELETE", "/actions", None, Duration::from_secs(10));
        Ok(())
    }

    fn actions_keep(&mut self, actions: Value) -> Result<()> {
        let body = json!({ "actions": actions });
        self.with_dialogs(|s| s.cmd("POST", "/actions", Some(body.clone()), Duration::from_secs(30)))?;
        Ok(())
    }

    fn set_files(&mut self, files: &[String], timeout: Duration) -> Result<()> {
        let body = json!({ "script": format!("return {};", super::PICKED), "args": [] });
        let v = self.s.cmd("POST", "/execute/sync", Some(body), timeout)?;
        let element = v[ELEMENT_KEY]
            .as_str()
            .ok_or_else(|| anyhow!("the file input is gone from the page; run `ax` again"))?
            .to_string();
        // WebDriver's way to choose files: their paths "typed" into the
        // input, one per line.
        let body = json!({ "text": files.join("\n") });
        self.s.cmd("POST", &format!("/element/{element}/value"), Some(body), timeout)?;
        Ok(())
    }

    fn set_viewport(&mut self, size: Option<(u32, u32)>, scale: Option<f64>) -> Result<()> {
        if scale.is_some_and(|s| s != 1.0) {
            bail!("--scale: classic WebDriver sizes the window and has no pixel-ratio override; drop --scale, or use --engine firefox or chrome");
        }
        let Some((width, height)) = size else {
            // Back to the size each sized window had (classic WebDriver has
            // no viewport override to clear), the last sized first: tabs
            // that share one window end at the size the first one read. A
            // window never sized is as it was, one whose size the server
            // would not say is maximized, and one closed since is skipped.
            // An entry goes once its size is back, so a failed `off` can be
            // asked again.
            let here = self.window.clone();
            let result = (|| -> Result<()> {
                while let Some(OwnSize { window, outer, page, .. }) = self.own_size.last().cloned() {
                    if window != self.window {
                        let to = json!({ "handle": window });
                        if self.s.cmd("POST", "/window", Some(to), Duration::from_secs(10)).is_err() {
                            self.own_size.pop();
                            continue;
                        }
                        self.window = window;
                    }
                    match outer {
                        Some((w, h)) => {
                            let rect = json!({ "width": w, "height": h });
                            self.s.cmd("POST", "/window/rect", Some(rect), Duration::from_secs(30))?;
                        }
                        None => {
                            self.s.cmd("POST", "/window/maximize", Some(json!({})), Duration::from_secs(30))?;
                        }
                    }
                    // The next command finds the page at its own size, too. A
                    // page that can't say its size is no reason to fail.
                    let _ = page_size(page, SIZE_SETTLED, || Ok(self.sizes()?.0));
                    self.own_size.pop();
                }
                Ok(())
            })();
            if self.window != here {
                let back = json!({ "handle": here });
                self.s.cmd("POST", "/window", Some(back), Duration::from_secs(10))?;
                self.window = here;
            }
            return result;
        };
        let bars = match self.own_size.iter().find(|own| own.window == self.window) {
            Some(own) => own.bars,
            None => {
                let (page, whole) = self.sizes()?;
                // A page that doesn't know its window's size: no bars, and a
                // second go adds them.
                let bars = ((whole.0 - page.0).max(0), (whole.1 - page.1).max(0));
                let rect = self.s.cmd("GET", "/window/rect", None, Duration::from_secs(10)).ok();
                let outer = rect.and_then(|r| Some((r["width"].as_i64()?, r["height"].as_i64()?)));
                self.own_size.push(OwnSize { window: self.window.clone(), outer, page, bars });
                bars
            }
        };
        let (iw, ih) = size_window((width.into(), height.into()), bars, SIZE_SETTLED, |ask| {
            if let Some((w, h)) = ask {
                let rect = json!({ "width": w, "height": h });
                self.s.cmd("POST", "/window/rect", Some(rect), Duration::from_secs(30))?;
            }
            Ok(self.sizes()?.0)
        })?;
        if (iw, ih) != (i64::from(width), i64::from(height)) {
            bail!("the browser's window gave a viewport of {iw}x{ih}, not {width}x{height} (a headed window has a smallest and a largest size)");
        }
        Ok(())
    }

    fn add_init_script(&mut self, _source: &str) -> Result<()> {
        bail!("classic WebDriver has no script that runs before a page's own; use --engine firefox or chrome (or --bidi with a server that has it)")
    }

    fn clear_init_scripts(&mut self) -> Result<usize> {
        Ok(0)
    }

    fn settle(&mut self, timeout: Duration, watch: Watch) {
        let watch = match watch {
            Watch::No => return,
            Watch::Brief => NAV_WATCH,
            Watch::Planned => super::NAV_PLANNED_WATCH,
        };
        // The page's own flag says whether the action started a navigation;
        // if it did, the new document is waited for until it has loaded.
        let started = Instant::now();
        let deadline = started + timeout;
        loop {
            match self.s.cmd(
                "POST",
                "/execute/sync",
                Some(json!({ "script": LEAVE_STATE, "args": [] })),
                Duration::from_secs(5),
            ) {
                Ok(v) => match (v[0].as_str().unwrap_or(""), v[1].as_str().unwrap_or("")) {
                    ("same", _) if started.elapsed() >= watch => break,
                    ("new", "complete") => break,
                    _ => {}
                },
                // A dialog the action opened: answered by the next command.
                Err(e) if format!("{e:#}").contains("unexpected alert open") => break,
                // The document is being replaced: asked again.
                Err(_) => {}
            }
            if Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        self.hook();
    }

    fn screenshot(&mut self, full_page: bool) -> Result<Vec<u8>> {
        if full_page {
            bail!("screenshot --full-page: classic WebDriver takes the viewport only; drop --full-page, or use --engine firefox or chrome");
        }
        let v = self.with_dialogs(|s| s.cmd("GET", "/screenshot", None, Duration::from_secs(30)))?;
        let data = v.as_str().ok_or_else(|| anyhow!("the driver sent no image"))?;
        use base64::Engine;
        base64::engine::general_purpose::STANDARD.decode(data).map_err(|e| anyhow!("the image is not base64 ({e})"))
    }

    fn pdf(&mut self, landscape: bool, background: bool) -> Result<Vec<u8>> {
        let body = json!({ "orientation": if landscape { "landscape" } else { "portrait" }, "background": background });
        let v = self
            .with_dialogs(|s| s.cmd("POST", "/print", Some(body.clone()), Duration::from_secs(60)))
            .context("the driver's print command (safaridriver has none)")?;
        let data = v.as_str().ok_or_else(|| anyhow!("the driver sent no PDF"))?;
        use base64::Engine;
        base64::engine::general_purpose::STANDARD.decode(data).map_err(|e| anyhow!("the PDF is not base64 ({e})"))
    }

    fn history(&mut self, delta: i64) -> Result<()> {
        let path = if delta < 0 { "/back" } else { "/forward" };
        for _ in 0..delta.unsigned_abs() {
            self.with_dialogs(|s| s.cmd("POST", path, Some(json!({})), Duration::from_secs(60)))?;
        }
        self.hook();
        Ok(())
    }

    fn reload(&mut self, timeout: Duration) -> Result<()> {
        self.with_dialogs(|s| s.cmd("POST", "/refresh", Some(json!({})), timeout))?;
        self.hook();
        Ok(())
    }

    fn tabs(&mut self) -> Result<Vec<String>> {
        let v = self.s.cmd("GET", "/window/handles", None, Duration::from_secs(10))?;
        Ok(v.as_array().map(|a| a.iter().filter_map(|h| h.as_str().map(str::to_string)).collect()).unwrap_or_default())
    }

    fn current_tab(&self) -> String {
        self.window.clone()
    }

    fn tab_new(&mut self) -> Result<String> {
        let v = self.s.cmd("POST", "/window/new", Some(json!({ "type": "tab" })), Duration::from_secs(30))?;
        v["handle"].as_str().map(str::to_string).ok_or_else(|| anyhow!("the driver made no tab"))
    }

    fn front(&mut self) {
        // Classic WebDriver has no command for it. Switching to the tab
        // again shows it where the driver acts on the tab in front
        // (Safari's); a Chromium driver takes the browser's own command.
        let _ = self.s.cmd("POST", "/window", Some(json!({ "handle": self.window })), Duration::from_secs(10));
        if matches!(self.s.describe()["name"].as_str(), Some("chrome" | "msedge" | "chrome-headless-shell")) {
            let body = json!({ "cmd": "Page.bringToFront", "params": {} });
            let _ = self.s.cmd("POST", "/goog/cdp/execute", Some(body), Duration::from_secs(10));
        }
    }

    fn tab_select(&mut self, id: &str) -> Result<()> {
        self.s.cmd("POST", "/window", Some(json!({ "handle": id })), Duration::from_secs(10))?;
        self.window = id.to_string();
        Ok(())
    }

    fn tab_close(&mut self, id: &str) -> Result<()> {
        let back = self.window.clone();
        if id != back {
            self.s.cmd("POST", "/window", Some(json!({ "handle": id })), Duration::from_secs(10))?;
        }
        self.s.cmd("DELETE", "/window", None, Duration::from_secs(10))?;
        if id != back {
            self.s.cmd("POST", "/window", Some(json!({ "handle": back })), Duration::from_secs(10))?;
        }
        Ok(())
    }

    fn cookies(&mut self) -> Result<Vec<Value>> {
        let v = self.s.cmd("GET", "/cookie", None, Duration::from_secs(10))?;
        Ok(v.as_array().cloned().unwrap_or_default())
    }

    fn set_cookie(&mut self, mut cookie: Value) -> Result<()> {
        if let Some(c) = cookie.as_object_mut() {
            c.remove("url");
        }
        self.s.cmd("POST", "/cookie", Some(json!({ "cookie": cookie })), Duration::from_secs(10))?;
        Ok(())
    }

    fn clear_cookies(&mut self) -> Result<()> {
        self.s.cmd("DELETE", "/cookie", None, Duration::from_secs(10))?;
        Ok(())
    }

    fn console(&mut self) -> Vec<Value> {
        let script =
            "const K = Symbol.for('navigera.console'); const out = window[K] || []; return out.splice(0, out.length);";
        self.s
            .cmd("POST", "/execute/sync", Some(json!({ "script": script, "args": [] })), Duration::from_secs(10))
            .ok()
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default()
    }

    fn dialogs(&mut self) -> Vec<Value> {
        let script =
            "const s = window[Symbol.for('navigera.dialogs')]; return s ? s.seen.splice(0, s.seen.length) : [];";
        let mut out = std::mem::take(&mut self.dialogs);
        if let Ok(Value::Array(seen)) =
            self.s.cmd("POST", "/execute/sync", Some(json!({ "script": script, "args": [] })), Duration::from_secs(10))
        {
            out.extend(seen);
        }
        out
    }

    fn set_dialog_policy(&mut self, accept: bool, prompt_text: Option<String>) {
        self.accept_dialogs = accept;
        self.prompt_text = prompt_text;
        self.hook();
    }

    fn endpoint(&self) -> String {
        self.s.endpoint()
    }

    fn close(&mut self) {
        self.s.end();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A window whose page hears of a new size `late` looks after it.
    struct Window {
        size: (i64, i64),
        bars: (i64, i64),
        least: (i64, i64),
        page: (i64, i64),
        late: u32,
        left: u32,
        sized: u32,
    }

    impl Window {
        fn new(size: (i64, i64), bars: (i64, i64), late: u32) -> Window {
            let page = (size.0 - bars.0, size.1 - bars.1);
            Window { size, bars, least: (0, 0), page, late, left: 0, sized: 0 }
        }

        fn ask(&mut self, to: Option<(i64, i64)>) -> Result<(i64, i64)> {
            if let Some((w, h)) = to {
                self.size = (w.max(self.least.0), h.max(self.least.1));
                (self.left, self.sized) = (self.late, self.sized + 1);
            }
            if self.left == 0 {
                self.page = (self.size.0 - self.bars.0, self.size.1 - self.bars.1);
            }
            self.left = self.left.saturating_sub(1);
            Ok(self.page)
        }
    }

    #[test]
    fn a_window_is_sized_once_however_late_its_page_hears_of_it() {
        for late in [0, 1, 3, 8] {
            let mut w = Window::new((1200, 939), (0, 139), late);
            let page = size_window((800, 600), (0, 139), Duration::from_millis(400), |to| w.ask(to)).unwrap();
            assert_eq!((page, w.size, w.sized), ((800, 600), (800, 739), 1), "{late} looks late");
        }
        // Nor when the machine stands still between two looks.
        let mut w = Window::new((1200, 939), (0, 139), 8);
        let slow = |to| {
            std::thread::sleep(Duration::from_millis(10));
            w.ask(to)
        };
        let page = size_window((800, 600), (0, 139), Duration::from_millis(40), slow).unwrap();
        assert_eq!((page, w.size, w.sized), ((800, 600), (800, 739), 1), "slow looks");
    }

    #[test]
    fn a_page_that_has_not_heard_of_its_window_yet_does_not_pass_for_sized() {
        // `off` gave the window its own size back, and the page still has the
        // 800x600 of before when that size is asked for again.
        let mut w = Window::new((1200, 939), (0, 139), 3);
        (w.page, w.left) = ((800, 600), 3);
        size_window((800, 600), (0, 139), Duration::from_millis(400), |to| w.ask(to)).unwrap();
        let page = page_size((0, 0), Duration::from_millis(40), || w.ask(None)).unwrap();
        assert_eq!((page, w.size), ((800, 600), (800, 739)));
        // And `off` itself waits for the page.
        let mut w = Window::new((800, 739), (0, 139), 3);
        let mut size = Some((1200, 939));
        let page = page_size((1200, 800), Duration::from_millis(400), || w.ask(size.take())).unwrap();
        assert_eq!((page, w.sized), ((1200, 800), 1));
    }

    #[test]
    fn a_window_of_unknown_bars_and_one_with_a_least_size() {
        // The page did not know its window's size: a second go adds the bars.
        let mut w = Window::new((1200, 939), (0, 139), 2);
        let page = size_window((800, 600), (0, 0), Duration::from_millis(40), |to| w.ask(to)).unwrap();
        assert_eq!((page, w.size), ((800, 600), (800, 739)));
        // No narrower than 500: what the page has is said.
        let mut w = Window::new((1200, 939), (0, 139), 2);
        w.least = (500, 0);
        let page = size_window((320, 600), (0, 139), Duration::from_millis(40), |to| w.ask(to)).unwrap();
        assert_eq!(page, (500, 600));
    }

    /// A driver for [`start_driver`]: a shell script that counts its starts
    /// in `n` and runs `body` with the port it was given in `$port`.
    #[cfg(unix)]
    fn fake_driver(dir: &std::path::Path, body: &str) -> String {
        let exe = dir.join("driver");
        let script = format!("#!/bin/sh\nport=${{1#--port=}}\necho x >> '{}'\n{body}\n", dir.join("n").display());
        crate::proc::write_script(&exe, &script);
        exe.display().to_string()
    }

    #[cfg(unix)]
    #[test]
    fn a_driver_that_keeps_exiting_is_tried_three_times_and_its_words_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        let exe = fake_driver(dir.path(), "echo 'Could not start: a session is already running' >&2\nexit 1");
        let e = start_driver(&exe, &[], Duration::from_secs(20)).err().expect("it never serves");
        let text = format!("{e:#}");
        assert!(text.contains("before it served WebDriver: Could not start: a session is already running"), "{text}");
        assert_eq!(std::fs::read_to_string(dir.path().join("n")).unwrap().lines().count(), 3);
    }

    #[cfg(unix)]
    #[test]
    fn a_driver_that_exits_once_is_started_again() {
        if std::process::Command::new("python3").arg("--version").output().is_err() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let serve = r#"[ "$(wc -l < "$(dirname "$0")/n")" -ge 2 ] || exit 1
exec python3 -c '
import http.server as h, socketserver
class H(h.BaseHTTPRequestHandler):
    def do_GET(s):
        b = b"{\"value\": {\"ready\": true}}"
        s.send_response(200); s.send_header("Content-Length", str(len(b))); s.end_headers(); s.wfile.write(b)
socketserver.TCPServer(("127.0.0.1", '"$port"'), H).serve_forever()'"#;
        let exe = fake_driver(dir.path(), serve);
        let (_child, url) = start_driver(&exe, &[], Duration::from_secs(20)).expect("served on the second start");
        assert!(url.starts_with("http://127.0.0.1:"), "{url}");
        assert_eq!(std::fs::read_to_string(dir.path().join("n")).unwrap().lines().count(), 2);
    }

    #[test]
    fn a_drivers_last_lines_are_ten_at_most_and_cut_on_a_character() {
        let mut t = Tail::default();
        for i in 0..12 {
            t.push(&format!("line {i}"));
        }
        t.push("");
        assert_eq!(t.lines.len(), 10);
        assert!(t.text().starts_with("line 2 / line 3"), "{}", t.text());
        let mut t = Tail::default();
        t.push(&"é".repeat(400));
        assert_eq!(t.lines[0].len(), 300);
    }

    #[test]
    fn a_servers_url_keeps_its_path_and_its_key_is_never_shown() {
        let h = Http::new("http://user:key@grid.example:4444/wd/hub/").unwrap();
        assert_eq!(h.host, "grid.example:4444");
        assert_eq!(h.base, "/wd/hub");
        assert!(h.auth.is_some());
        assert_eq!(mask("http://user:key@grid.example:4444/wd/hub"), "http://***@grid.example:4444/wd/hub");
        assert_eq!(mask("http://127.0.0.1:9515"), "http://127.0.0.1:9515");
        assert_eq!(
            mask("ws://user:key@grid.example:4444/session/1?token=abc"),
            "ws://***@grid.example:4444/session/1?***"
        );
        assert_eq!(mask("ws://grid.example/bidi?token=abc"), "ws://grid.example/bidi?***");
        let e = Http::new("https://user:key@grid.example/wd/hub").err().unwrap();
        assert!(!format!("{e}").contains("key@"), "{e}");
    }

    #[test]
    fn answers_are_read_by_length_and_by_chunks() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let mut buf = [0u8; 4096];
            let _ = s.read(&mut buf);
            s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 15\r\n\r\n{\"value\":\"one\"}").unwrap();
            let _ = s.read(&mut buf);
            let (a, b) = (r#"{"value":{"error":"no such w"#, r#"indow","message":""}}"#);
            let chunked = format!("{:x}\r\n{a}\r\n{:x}\r\n{b}\r\n0\r\n\r\n", a.len(), b.len());
            s.write_all(format!("HTTP/1.1 404 Not Found\r\nTransfer-Encoding: chunked\r\n\r\n{chunked}").as_bytes())
                .unwrap();
        });
        let mut h = Http::new(&format!("http://127.0.0.1:{port}")).unwrap();
        assert_eq!(h.request("GET", "/a", None, Duration::from_secs(5)).unwrap(), json!("one"));
        let e = h.request("GET", "/b", None, Duration::from_secs(5)).unwrap_err();
        assert!(format!("{e:#}").contains("no such window"), "{e:#}");
    }

    /// A server that closes a kept connection, before the next request or as
    /// it arrives, gets that request on a new one. One that takes a request on
    /// a new connection and ends without an answer gets it once.
    #[test]
    fn a_connection_the_server_closed_is_made_again_and_no_request_runs_twice() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let (closed, is_closed) = std::sync::mpsc::channel();
        let server = std::thread::spawn(move || {
            let mut asked = Vec::new();
            let mut buf = [0u8; 4096];
            let mut take = |s: &mut TcpStream, answer: &str| {
                let n = s.read(&mut buf).unwrap();
                asked.push(String::from_utf8_lossy(&buf[..n]).split(' ').nth(1).unwrap_or("").to_string());
                if !answer.is_empty() {
                    write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{answer}", answer.len()).unwrap();
                }
            };
            // Closed while nobody asks.
            let (mut s, _) = l.accept().unwrap();
            take(&mut s, r#"{"value":1}"#);
            drop(s);
            closed.send(()).unwrap();
            // Closed as the next request arrives, unread: a reset.
            let (mut s, _) = l.accept().unwrap();
            take(&mut s, r#"{"value":2}"#);
            assert!(s.peek(&mut [0]).unwrap() > 0);
            drop(s);
            let (mut s, _) = l.accept().unwrap();
            take(&mut s, r#"{"value":3}"#);
            drop(s);
            closed.send(()).unwrap();
            // Takes the request and ends.
            let (mut s, _) = l.accept().unwrap();
            take(&mut s, "");
            drop(s);
            l.set_nonblocking(true).unwrap();
            closed.send(()).unwrap();
            (asked, l)
        });
        let mut h = Http::new(&format!("http://127.0.0.1:{port}")).unwrap();
        let mut ask = |path: &str| h.request("GET", path, None, Duration::from_secs(5));
        assert_eq!(ask("/one").unwrap(), json!(1));
        is_closed.recv().unwrap();
        assert_eq!(ask("/two").unwrap(), json!(2));
        assert_eq!(ask("/three").unwrap(), json!(3));
        is_closed.recv().unwrap();
        let e = format!("{:#}", ask("/four").unwrap_err());
        assert!(e.contains("closed the connection and gave no answer"), "{e}");
        is_closed.recv().unwrap();
        let (asked, l) = server.join().unwrap();
        assert_eq!(asked, ["/one", "/two", "/three", "/four"]);
        assert!(l.accept().is_err(), "asked again");
    }

    /// safaridriver's refusal when Safari was slow to start is asked
    /// again once; any other refusal, and a second one, is the answer.
    #[test]
    fn a_session_safari_was_too_slow_for_is_asked_for_again_once() {
        let slow = r#"{"value":{"error":"session not created","message":"Could not create a session: The session timed out while connecting to a Safari instance."}}"#;
        let other = r#"{"value":{"error":"session not created","message":"Could not create a session: no"}}"#;
        let made = r#"{"value":{"sessionId":"s1","capabilities":{"browserName":"safari"}}}"#;
        // What the server answers, in order; how many requests it saw.
        let run = |answers: Vec<&'static str>| {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port = l.local_addr().unwrap().port();
            let server = std::thread::spawn(move || {
                // One whole request (head and body, however they arrive)
                // per answer, on the connection or on a new one.
                l.set_nonblocking(true).unwrap();
                let mut conn: Option<TcpStream> = None;
                let mut seen = 0;
                for a in answers {
                    // The first request takes a connect; one asked again follows at once.
                    let until = Instant::now() + Duration::from_millis(if seen == 0 { 5000 } else { 500 });
                    let mut req: Vec<u8> = Vec::new();
                    let whole = loop {
                        if Instant::now() > until {
                            break false;
                        }
                        if let Ok((s, _)) = l.accept() {
                            s.set_nonblocking(false).unwrap();
                            s.set_read_timeout(Some(Duration::from_millis(20))).unwrap();
                            conn = Some(s);
                            req.clear();
                        }
                        let Some(s) = conn.as_mut() else {
                            std::thread::sleep(Duration::from_millis(5));
                            continue;
                        };
                        let mut buf = [0u8; 4096];
                        match s.read(&mut buf) {
                            Ok(0) => conn = None,
                            Ok(n) => req.extend_from_slice(&buf[..n]),
                            Err(_) => {}
                        }
                        let text = String::from_utf8_lossy(&req);
                        if let Some((head, body)) = text.split_once("\r\n\r\n") {
                            let want = head
                                .lines()
                                .find_map(|l| l.strip_prefix("Content-Length: "))
                                .and_then(|n| n.trim().parse::<usize>().ok())
                                .unwrap_or(0);
                            if body.len() >= want {
                                break true;
                            }
                        }
                    };
                    if !whole {
                        break;
                    }
                    seen += 1;
                    let status = if a.contains("sessionId") { "200 OK" } else { "500 Internal Server Error" };
                    let s = conn.as_mut().unwrap();
                    s.write_all(format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\n\r\n{a}", a.len()).as_bytes())
                        .unwrap();
                }
                // A request nobody should send is counted too.
                if let Some(s) = conn.as_mut() {
                    let mut buf = [0u8; 16];
                    if matches!(s.read(&mut buf), Ok(n) if n > 0) {
                        seen += 1;
                    }
                }
                seen
            });
            let mut h = Http::new(&format!("http://127.0.0.1:{port}")).unwrap();
            let got = Session::open(&mut h, &mut json!({ "browserName": "safari" }), Duration::from_secs(5))
                .map(|(id, _)| id)
                .map_err(|e| format!("{e:#}"));
            drop(h);
            (got, server.join().unwrap())
        };
        assert_eq!(run(vec![slow, made]), (Ok("s1".to_string()), 2));
        let (got, seen) = run(vec![slow, slow, made]);
        assert!(got.as_ref().is_err_and(|e| e.contains(SAFARI_SLOW_START)), "{got:?}");
        assert_eq!(seen, 2);
        let (got, seen) = run(vec![other, made]);
        assert!(got.as_ref().is_err_and(|e| e.contains("Could not create a session: no")), "{got:?}");
        assert_eq!(seen, 1);
    }

    /// A server that sends its answer a byte at a time, each well inside
    /// the timeout, is given up on when the timeout has passed.
    #[test]
    fn an_answer_sent_a_byte_at_a_time_ends_at_the_request_timeout() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut req = [0u8; 1024];
            let _ = s.read(&mut req);
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1000000\r\n\r\n");
            while s.write_all(b"a").is_ok() {
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        let mut h = Http::new(&format!("http://127.0.0.1:{port}")).unwrap();
        let started = Instant::now();
        let e = h.request("GET", "/status", None, Duration::from_millis(400)).unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(3), "{:?}: {e:#}", started.elapsed());
        drop(h);
        server.join().unwrap();
    }

    #[test]
    fn an_answer_that_never_ends_its_head_or_overstates_a_chunk_is_an_error() {
        let read = |bytes: Vec<u8>| read_response(&mut std::io::Cursor::new(bytes)).map_err(|e| format!("{e:#}"));
        // A status line with no end, and headers with no end.
        let e = read(vec![b'A'; HEAD_MAX * 4]).unwrap_err();
        assert!(e.contains("headers are over 64 KB"), "{e}");
        let mut endless = b"HTTP/1.1 200 OK\r\n".to_vec();
        while endless.len() < HEAD_MAX * 2 {
            endless.extend_from_slice(b"X-Pad: 0123456789abcdef0123456789abcdef\r\n");
        }
        let e = read(endless).unwrap_err();
        assert!(e.contains("headers are over 64 KB"), "{e}");
        // A chunk size that would overflow the running total, and one over the limit.
        for size in ["ffffffffffffffff", "10000001"] {
            let e =
                read(format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n1\r\nx\r\n{size}\r\n").into_bytes())
                    .unwrap_err();
            assert!(e.contains("the answer is over 256 MB"), "{size}: {e}");
        }
        // A chunk size line with no end.
        let mut long = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec();
        long.extend(std::iter::repeat_n(b'1', HEAD_MAX * 2));
        let e = read(long).unwrap_err();
        assert!(e.contains("headers are over 64 KB"), "{e}");
        // Trailers after the last chunk are read past; the next answer starts clean.
        let two = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nok\r\n0\r\nX-Sum: 1\r\n\r\nHTTP/1.1 204 No Content\r\nContent-Length: 0\r\n\r\n";
        let mut r = std::io::Cursor::new(two.to_vec());
        assert_eq!(read_response(&mut r).unwrap(), (200, "ok".to_string(), true));
        assert_eq!(read_response(&mut r).unwrap(), (204, String::new(), true));
    }

    /// A size named and not sent is an error that cost no memory, by
    /// length and by chunk; bytes that are not UTF-8 are still an answer.
    #[test]
    fn a_body_shorter_than_its_size_is_an_error() {
        let read = |bytes: Vec<u8>| read_response(&mut std::io::Cursor::new(bytes)).map_err(|e| format!("{e:#}"));
        for head in ["Content-Length: 268435456\r\n\r\n", "Transfer-Encoding: chunked\r\n\r\nfffffff\r\n"] {
            let e = read(format!("HTTP/1.1 200 OK\r\n{head}short").into_bytes()).unwrap_err();
            assert!(e.contains("closed in the answer's body"), "{head}: {e}");
        }
        let mut body = Vec::new();
        let mut none = std::io::Cursor::new(Vec::new());
        assert!(body_part(&mut none, &mut body, 256 << 20).is_err());
        assert!(body.capacity() < 1 << 20, "{} bytes kept for a body that never came", body.capacity());
        let odd = read(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\na\xffb".to_vec()).unwrap();
        assert_eq!(odd, (200, "a\u{fffd}b".to_string(), true));
    }

    /// Values are counted where they are, not inside strings; an answer
    /// of more than may be read is refused before it is parsed.
    #[test]
    fn an_answer_of_too_many_values_is_refused_unparsed() {
        let list = format!("[{}0]", "0,".repeat(99));
        assert!(values_within(&list, 100));
        assert!(!values_within(&list, 99));
        let nested = "[".repeat(50) + &"]".repeat(50);
        assert!(values_within(&nested, 50));
        assert!(!values_within(&nested, 49));
        // Commas and brackets in a string are text, also after an escaped quote.
        let text = format!(r#"{{"value":"{}\\\"{}"}}"#, ",[{".repeat(40), ",".repeat(40));
        assert!(serde_json::from_str::<Value>(&text).is_ok(), "{text}");
        assert!(values_within(&text, 1));
        assert!(!values_within(&format!("[{text},{text}]"), 2));
        // Shorter than the bound: not counted at all.
        assert!(values_within(",,,", 3));
    }
}
