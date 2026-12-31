//! Chrome process launch and DevTools endpoint discovery.
//!
//! We launch Chrome headless with `--remote-debugging-port=0` (Chrome picks a
//! free port and prints the chosen URL) and discover that URL by reading
//! Chrome's stderr line `DevTools listening on ws://…` — the same approach
//! chromiumoxide and zendriver-rs use.
//!
//! That stderr line is emitted by Chrome as soon as the browser-level DevTools
//! WebSocket is accepting connections, so it is fast and race-free. It replaces
//! the previous two-step discovery — read the `DevToolsActivePort` file, then
//! poll the HTTP `/json/version` endpoint — whose HTTP server the browser is
//! not always ready to serve (it timed out on newer Chrome builds in CI), and
//! whose failure message was drowned out by Chrome's own DBus noise on stderr.
//!
//! Chrome's stderr is captured on a piped handle drained by a background
//! thread, so child-process DBus noise never reaches `navigera`'s stderr
//! (where the protocol lives and where launch errors are reported). That is what
//! makes a failed launch stop being "silent": the only thing on our stderr is
//! `navigera`'s own message, with a captured stderr tail attached.
//!
//! If a browser/engine doesn't announce the URL on stderr, we fall back to the
//! classic port-file + HTTP poll below.

use std::io::{BufRead, Read, Write};
use std::net::TcpStream;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Context, Result};

use super::profile::Profile;
use crate::owned::Owned;

/// How long a browser has to announce its DevTools URL after spawn.
const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(20);

/// The stderr line Chrome prints once the browser DevTools WebSocket is live.
const DEVTOOLS_LISTENING: &str = "DevTools listening on ws://";
/// Node's inspector line (`--inspect`), in an Electron app's main process.
const NODE_LISTENING: &str = "Debugger listening on";

/// Bytes of captured stderr retained for launch-failure messages.
const STDERR_TAIL_BYTES: usize = 2000;

/// Maximum stderr bytes retained in memory while capturing during discovery.
const STDERR_BUF_CAP: usize = 64 * 1024;

pub struct LaunchedChrome {
    pub child: Owned,
    pub profile_dir: Profile,
    pub ws_url: String,
}

/// How an Electron app that quit during launch ended, as a parenthesis for
/// the error: a clean exit at once is what a single-instance app does when
/// another copy holds its lock (it hands its arguments over and quits).
pub fn electron_exit_note(status: Option<std::process::ExitStatus>) -> String {
    match status {
        Some(s) if s.success() => format!(
            " ({s}: a single-instance app exits like this when a copy of it is already running: close that copy, \
             or quit the session that started it)"
        ),
        Some(s) => format!(" ({s})"),
        None => String::new(),
    }
}

/// What a headless Chrome says about its pointing device: none, so
/// `(hover: none)` and `(pointer: none)` and an app that gates its mouse
/// handlers on hover (Actual's `isTouchDevice()`) stays inert. This tells it
/// there is a mouse (hover: hover, pointer: fine), as a headed Chrome on a
/// desktop and Playwright's headless launch do (chromium.ts, the
/// `--blink-settings` it adds with `--headless`). `set device` with a
/// touch device still turns touch emulation on, which reports a coarse
/// pointer.
pub const HEADLESS_MOUSE: &str =
    "--blink-settings=primaryHoverType=2,availableHoverTypes=2,primaryPointerType=4,availablePointerTypes=4";

/// Without a locale, as in many containers, Chrome on Linux can't open a
/// file whose name isn't ASCII, and an upload of one is lost without a word.
/// This gives it a locale that changes neither its language nor its formats.
pub fn any_file_name() -> Option<(&'static str, &'static str)> {
    // The first one set counts.
    let locale = ["LC_ALL", "LC_CTYPE", "LANG"].into_iter().find_map(|var| {
        let locale = std::env::var(var).ok().filter(|locale| !locale.is_empty())?;
        Some((var, locale))
    });
    let (var, locale) = locale.unwrap_or(("LANG", "C".to_string()));
    let none = cfg!(target_os = "linux") && matches!(locale.as_str(), "C" | "POSIX");
    none.then_some((if var == "LC_ALL" { var } else { "LC_CTYPE" }, "C.UTF-8"))
}

/// Launch `exe` headless (or headed) with a fresh profile; return the child,
/// the profile dir (deleted on drop), and the browser-level WS debugger URL.
pub fn launch_chrome(
    exe: &str,
    headless: bool,
    chrome_flags: &[String],
    debugging_port: Option<u16>,
    steps: &mut crate::timing::Steps,
) -> Result<LaunchedChrome> {
    let profile_dir = super::profile::temp_profile()?;

    let mut cmd = Command::new(exe);
    cmd.envs(any_file_name());
    if headless {
        cmd.arg("--headless=new").arg(HEADLESS_MOUSE);
    }
    // `=0` lets Chrome pick a free port; we read it back from its stderr line. A
    // fixed port is only used by engines whose launcher needs it up front (e.g.
    // the lightpanda shim), in which case we still learn the URL from the stderr
    // line when the engine supports it.
    if let Some(port) = debugging_port {
        cmd.arg(format!("--remote-debugging-port={port}"));
    } else {
        cmd.arg("--remote-debugging-port=0");
    }
    cmd.arg(format!("--user-data-dir={}", profile_dir.path().display()))
        // No start URL: with `--no-startup-window` (see BrowserSession) Chrome
        // opens no initial tab, so the only renderer started is the session's own
        // page instead of an extra, never-used about:blank tab.
        .args(chrome_flags)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        // Pipe stderr: scanned for the DevTools URL, captured for diagnostics, and
        // kept off our inherited stderr so Chrome child-process noise can't mask the
        // `navigera` error reporting that lives on our stderr.
        .stderr(Stdio::piped());

    let mut child = Owned::spawn_tied(&mut cmd).context("spawn chrome")?;
    steps.ended("its process");
    profile_dir.record_browser(child.id());
    let stderr = child.take_stderr().context("chrome was spawned without a stderr pipe")?;
    let capture = Capture::start(stderr);

    let deadline = Instant::now() + DISCOVERY_TIMEOUT;

    // Phase 1: scan Chrome's stderr for `DevTools listening on ws://…`. Fast and
    // reliable on Chromium/Chrome/Edge (>= M109).
    let ws_url = loop {
        // Block on the capture thread's announcement (wakes the moment the
        // line arrives) instead of sleep-polling, which cost up to 20 ms of
        // every launch.
        if let Some(url) = capture.wait_url(Duration::from_millis(20)) {
            break Some(url);
        }
        match child.exited() {
            // Real failure: Chrome exited non-zero during launch.
            Some(status) if !status.success() => {
                thread::sleep(Duration::from_millis(20));
                return Err(anyhow!(
                    "chrome exited during launch (status {status}); captured stderr:\n{}",
                    capture.tail()
                ));
            }
            // The launcher stub exited cleanly (e.g. the Edge stub) while the
            // real browser runs on as a grandchild. Stop scanning stderr and
            // fall through to the port-file/HTTP fallback.
            Some(_) => break None,
            None => {}
        }
        if Instant::now() >= deadline {
            break None;
        }
    };

    let ws_url = match ws_url {
        Some(url) => url,
        None => {
            // Phase 2 (fallback): engines/browsers that don't print the stderr
            // line — recover the URL from the DevToolsActivePort file plus an
            // HTTP `/json/version` poll. Both tolerate a launcher-stub exit.
            let remaining = deadline.saturating_duration_since(Instant::now());
            let port = read_devtools_port(&profile_dir, &mut child)?;
            poll_ws_url(port, remaining, &mut child)?
        }
    };

    // Keep draining the stderr pipe for the lifetime of the browser so Chrome
    // never blocks on a full pipe buffer; the thread ends itself on Chrome exit.
    capture.detach();
    steps.ended("its address");

    Ok(LaunchedChrome { child, profile_dir, ws_url })
}

/// An Electron app navigera launched (`start --electron`): the app's own
/// process, its DevTools URL and its stderr tail.
pub struct LaunchedElectron {
    pub child: Owned,
    pub ws_url: String,
    /// The main process's Node inspector (`--inspect=0`), when the app
    /// allows it (a packaged app may turn the switch off).
    pub node_ws: Option<String>,
    pub stderr: StderrTail,
}

/// Launch an Electron app with a DevTools port of its own choosing and read
/// the port back from its stderr. Only the debugging switch is added: an
/// app is not a browser, and Chrome's launch flags (a temporary profile,
/// headless mode, no first-run pages) would change how it starts. `exe` is
/// the Electron binary (with the app's directory or main script among
/// `args`) or a packaged app's own executable. Where the sandbox cannot
/// start (root), `--no-sandbox` is added, as for Chrome.
pub fn launch_electron(exe: &str, args: &[String], no_sandbox: bool) -> Result<LaunchedElectron> {
    let mut cmd = Command::new(exe);
    // The main process's inspector too, for `eval --main`.
    cmd.arg("--inspect=0").arg("--remote-debugging-port=0");
    if no_sandbox {
        cmd.arg("--no-sandbox");
    }
    cmd.args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
    let mut child = Owned::spawn_tied(&mut cmd).with_context(|| format!("spawn the Electron app {exe}"))?;
    let stderr = child.take_stderr().context("the app was spawned without a stderr pipe")?;
    let capture = Capture::start(stderr);
    let deadline = Instant::now() + DISCOVERY_TIMEOUT;
    let ws_url = loop {
        if let Some(url) = capture.wait_url(Duration::from_millis(20)) {
            break url;
        }
        if let Some(status) = child.exited() {
            thread::sleep(Duration::from_millis(20));
            return Err(anyhow!(
                "the Electron app exited during launch before it opened a DevTools port{}; its stderr:\n{}",
                electron_exit_note(Some(status)),
                capture.tail()
            ));
        }
        if Instant::now() >= deadline {
            return Err(anyhow!(
                "the Electron app printed no DevTools URL within {} s (an app that removes --remote-debugging-port from its command line can't be driven); its stderr:\n{}",
                DISCOVERY_TIMEOUT.as_secs(),
                capture.tail()
            ));
        }
    };
    // Node prints its inspector before Chromium starts its DevTools server;
    // give a slow line a moment.
    let mut node_ws = capture.find_ws_after(NODE_LISTENING);
    let waited = Instant::now();
    while node_ws.is_none() && waited.elapsed() < Duration::from_millis(500) {
        thread::sleep(Duration::from_millis(20));
        node_ws = capture.find_ws_after(NODE_LISTENING);
    }
    // Kept capturing for the app's lifetime: a crash later is explained by
    // its last lines.
    let stderr = capture.tail_handle();
    Ok(LaunchedElectron { child, ws_url, node_ws, stderr })
}

/// A browser launched with `--remote-debugging-pipe`: CDP runs over two
/// anonymous pipes (Chrome reads commands on fd 3, writes replies on fd 4;
/// messages are NUL-terminated JSON, or with `=cbor` Chrome's CBOR, see
/// `cdp::cbor`).
///
/// Compared with `--remote-debugging-port`: no DevTools HTTP/WebSocket server
/// to start and no handshake, and — more important for agents on shared
/// machines — no TCP port any other local process could attach to.
#[cfg(unix)]
pub struct LaunchedPipe {
    pub child: Owned,
    pub profile_dir: Profile,
    /// Our end of Chrome's fd 4 (replies and events).
    pub from_browser: std::os::fd::OwnedFd,
    /// Our end of Chrome's fd 3 (commands).
    pub to_browser: std::os::fd::OwnedFd,
    /// Chrome's stderr, drained for its lifetime; the bounded tail explains
    /// a browser that dies at launch or mid-session.
    pub stderr: StderrTail,
}

/// Bounded tail of a browser's stderr, kept for error messages.
#[derive(Clone)]
pub struct StderrTail(Arc<Mutex<Vec<u8>>>, Arc<AtomicBool>);

impl StderrTail {
    /// A tail of `text` whose stream has already ended.
    #[cfg(test)]
    fn of(text: &str) -> Self {
        StderrTail(Arc::new(Mutex::new(text.as_bytes().to_vec())), Arc::new(AtomicBool::new(true)))
    }

    /// Whether the stream has ended: the browser and every helper that
    /// shared its stderr are gone, and every line they wrote is in the tail.
    pub fn closed(&self) -> bool {
        self.1.load(Ordering::Acquire)
    }

    /// The tail of a browser that has just exited: its last lines may still
    /// be on their way.
    pub fn last_words(&self) -> String {
        let started = Instant::now();
        while !self.closed() && started.elapsed() < Duration::from_millis(300) {
            thread::sleep(Duration::from_millis(5));
        }
        self.tail()
    }

    /// The last lines of stderr, minus known harmless noise (DBus, fonts).
    pub fn tail(&self) -> String {
        let b = self.0.lock().map(|b| b.clone()).unwrap_or_default();
        let text = String::from_utf8_lossy(&b);
        let lines: Vec<&str> =
            text.lines().filter(|l| !l.is_empty() && !l.contains("dbus") && !l.contains("Fontconfig")).collect();
        let joined = lines[lines.len().saturating_sub(6)..].join("\n");
        let start = joined.len().saturating_sub(800);
        joined[joined.ceil_char_boundary(start)..].to_string()
    }

    /// The first fatal error Chrome logged (`[pid:tid:time:FATAL:file.cc:N]
    /// message`): the reason it died, which the stack dump that follows a
    /// crash pushes out of `tail`.
    pub fn first_fatal(&self) -> Option<String> {
        let b = self.0.lock().ok()?;
        let text = String::from_utf8_lossy(&b);
        let line = text.lines().find(|l| l.contains(":FATAL:"))?;
        Some(line.chars().take(400).collect())
    }
}

/// Start a browser that listens on a port. What it prints is read for as
/// long as it runs.
pub fn spawn_server(mut cmd: Command) -> std::io::Result<(Owned, StderrTail)> {
    let (output, to_us) = std::io::pipe()?;
    cmd.stdin(Stdio::null()).stdout(to_us.try_clone()?).stderr(to_us);
    let child = Owned::spawn_tied(&mut cmd)?;
    // `cmd` ends here and with it our copies of the pipe's other end: its
    // end is the browser's.
    Ok((child, Capture::start(output).tail_handle()))
}

#[cfg(unix)]
pub fn launch_chrome_pipe(
    exe: &str,
    headless: bool,
    chrome_flags: &[String],
    codec: super::client::Codec,
) -> Result<LaunchedPipe> {
    use std::os::fd::{AsRawFd, OwnedFd};
    use std::os::unix::process::CommandExt;

    extern "C" {
        fn dup2(old: i32, new: i32) -> i32;
        // Variadic, as in C: on Apple arm64 a variadic argument is passed
        // on the stack, where fcntl reads it, not in a register.
        fn fcntl(fd: i32, cmd: i32, ...) -> i32;
    }
    // Linux and macOS value; the temporaries close at exec, only the
    // dup2'd 3 and 4 (which never carry O_CLOEXEC) reach Chrome.
    const F_DUPFD_CLOEXEC: i32 = if cfg!(target_os = "linux") { 1030 } else { 67 };

    let profile_dir = super::profile::temp_profile()?;
    // Chrome reads commands from fd 3 and writes to fd 4.
    let (cmd_read, cmd_write) = std::io::pipe().context("pipe for CDP commands")?;
    let (reply_read, reply_write) = std::io::pipe().context("pipe for CDP replies")?;
    let child_in = cmd_read.as_raw_fd();
    let child_out = reply_write.as_raw_fd();

    let mut cmd = Command::new(exe);
    cmd.envs(any_file_name());
    if headless {
        cmd.arg("--headless=new").arg(HEADLESS_MOUSE);
    }
    let pipe = match codec {
        super::client::Codec::Json => "--remote-debugging-pipe",
        super::client::Codec::Cbor => "--remote-debugging-pipe=cbor",
    };
    cmd.arg(pipe)
        .arg(format!("--user-data-dir={}", profile_dir.path().display()))
        .args(chrome_flags)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        // Drained by a thread (and copied to $NAVIGERA_CHROME_LOG): the tail goes
        // into the error when the browser dies.
        .stderr(Stdio::piped());
    // SAFETY: only async-signal-safe calls (fcntl/dup2) between fork and exec.
    // Move both ends above fd 10 first so dup2 onto 3/4 can't clobber one
    // with the other; dup2'd fds don't inherit O_CLOEXEC, so 3 and 4 survive
    // exec while every other pipe end (CLOEXEC from std::io::pipe) closes.
    unsafe {
        cmd.pre_exec(move || {
            let a = fcntl(child_in, F_DUPFD_CLOEXEC, 10);
            let b = fcntl(child_out, F_DUPFD_CLOEXEC, 10);
            if a < 0 || b < 0 || dup2(a, 3) < 0 || dup2(b, 4) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = Owned::spawn(&mut cmd).with_context(|| format!("spawn {exe} --remote-debugging-pipe"))?;
    profile_dir.record_browser(child.id());
    // The child's ends live on in Chrome; close ours so EOF propagates.
    drop(cmd_read);
    drop(reply_write);
    let stderr = child
        .take_stderr()
        .map(|e| Capture::start(e).tail_handle())
        .unwrap_or_else(|| StderrTail(Arc::default(), Arc::new(AtomicBool::new(true))));
    Ok(LaunchedPipe {
        child,
        profile_dir,
        from_browser: OwnedFd::from(reply_read),
        to_browser: OwnedFd::from(cmd_write),
        stderr,
    })
}

/// `NAVIGERA_CHROME_LOG=<file>`: append the browser's own stderr there (crash
/// reasons, sandbox errors) for diagnosing a browser that died mid-session.
fn chrome_log() -> Option<std::fs::File> {
    let path = std::env::var_os("NAVIGERA_CHROME_LOG")?;
    std::fs::OpenOptions::new().create(true).append(true).open(path).ok()
}

/// The captured stderr line carrying the browser DevTools WebSocket URL, if any.
fn extract_devtools_url(line: &str) -> Option<String> {
    let start = line.find(DEVTOOLS_LISTENING)?;
    let rest = &line[start + DEVTOOLS_LISTENING.len()..];
    rest.split_whitespace().next().map(|url| format!("ws://{url}"))
}

/// Background drain of a child's stderr: records the DevTools URL the moment
/// Chrome prints it, and retains a bounded tail of stderr for diagnostics while
/// discovery is in progress.
struct Capture {
    url: std::sync::mpsc::Receiver<String>,
    buf: Arc<Mutex<Vec<u8>>>,
    capturing: Arc<AtomicBool>,
    closed: Arc<AtomicBool>,
}

impl Capture {
    fn start(output: impl Read + Send + 'static) -> Self {
        let (url_tx, url) = std::sync::mpsc::channel();
        let buf = Arc::new(Mutex::new(Vec::new()));
        let capturing = Arc::new(AtomicBool::new(true));
        let closed = Arc::new(AtomicBool::new(false));
        let buf_clone = Arc::clone(&buf);
        let capturing_clone = Arc::clone(&capturing);
        let closed_clone = Arc::clone(&closed);

        thread::spawn(move || {
            let mut output = std::io::BufReader::new(output);
            let mut bytes = Vec::new();
            let mut announced = false;
            let mut log = chrome_log();
            // Not `lines()`, which ends at the first byte that isn't UTF-8:
            // a browser must never write to a pipe nobody reads.
            while output.read_until(b'\n', &mut bytes).is_ok_and(|n| n > 0) {
                let line = String::from_utf8_lossy(&bytes).trim_end().to_string();
                bytes.clear();
                if let Some(f) = log.as_mut() {
                    let _ = writeln!(f, "{line}");
                }
                if !announced {
                    if let Some(u) = extract_devtools_url(&line) {
                        announced = true;
                        let _ = url_tx.send(u);
                    }
                }
                if capturing_clone.load(Ordering::Relaxed) {
                    let mut b = match buf_clone.lock() {
                        Ok(g) => g,
                        Err(_) => break,
                    };
                    b.extend_from_slice(line.as_bytes());
                    b.push(b'\n');
                    if b.len() > STDERR_BUF_CAP {
                        // Keep only the most recent half to bound memory.
                        let drain = b.len() - STDERR_BUF_CAP / 2;
                        b.drain(..drain);
                    }
                }
            }
            closed_clone.store(true, Ordering::Release);
        });

        Self { url, buf, capturing, closed }
    }

    /// The tail as a browser keeps it, with the end-of-stream flag.
    fn tail_handle(&self) -> StderrTail {
        StderrTail(Arc::clone(&self.buf), Arc::clone(&self.closed))
    }

    /// Wait up to `timeout` for Chrome to announce its DevTools URL.
    fn wait_url(&self, timeout: Duration) -> Option<String> {
        match self.url.recv_timeout(timeout) {
            Ok(url) => Some(url),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => None,
            // stderr closed without the line: don't spin while the caller
            // checks the child's exit status.
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                thread::sleep(timeout);
                None
            }
        }
    }

    /// The first `ws://` URL captured after `marker` (Node's `Debugger
    /// listening on ws://…` in an Electron app's main process).
    fn find_ws_after(&self, marker: &str) -> Option<String> {
        let b = self.buf.lock().ok()?;
        let text = String::from_utf8_lossy(&b);
        let at = text.find(marker)? + marker.len();
        let rest = &text[at..];
        let start = rest.find("ws://")?;
        rest[start..].split_whitespace().next().map(str::to_string)
    }

    /// Last `STDERR_TAIL_BYTES` chars of captured stderr (best-effort).
    fn tail(&self) -> String {
        let b = self.buf.lock().expect("capture lock poisoned");
        let start = b.len().saturating_sub(STDERR_TAIL_BYTES);
        String::from_utf8_lossy(&b[start..]).into_owned()
    }

    /// Detach the drain thread: keep reading Chrome's stderr for the browser's
    /// lifetime so the pipe never back-pressures Chrome. Stop retaining stderr
    /// so the captured tail is bounded to the discovery window.
    fn detach(self) {
        self.capturing.store(false, Ordering::Relaxed);
    }
}

/// Read the DevTools port Chrome chose (from the DevToolsActivePort file).
///
/// Tolerates a launcher stub (e.g. Edge's) exiting `0`: the real browser keeps
/// running as a grandchild and still writes this file, so an early stub exit is
/// not treated as a launch failure here.
fn read_devtools_port(profile_dir: &Profile, child: &mut Owned) -> Result<u16> {
    let port_file = profile_dir.path().join("DevToolsActivePort");
    let start = Instant::now();
    loop {
        if let Ok(content) = std::fs::read_to_string(&port_file) {
            if let Some(line) = content.lines().next() {
                if let Ok(port) = line.trim().parse::<u16>() {
                    return Ok(port);
                }
            }
        }
        match child.exited() {
            Some(status) if !status.success() => {
                anyhow::bail!("chrome exited during launch (status {status})");
            }
            _ => {}
        }
        if start.elapsed() > DISCOVERY_TIMEOUT {
            anyhow::bail!("timed out waiting for DevToolsActivePort file");
        }
        thread::sleep(Duration::from_millis(25));
    }
}

/// Poll the DevTools HTTP server (`/json/version`) for the browser-level
/// WebSocket URL, without a launcher child to watch (for servers like
/// `lightpanda serve` that we spawn and manage directly).
pub fn poll_ws_url_standalone(port: u16, timeout: Duration) -> Result<String> {
    let start = Instant::now();
    let mut logged = false;
    // These servers listen 5-20 ms after their start: look often at first,
    // then every 25 ms.
    let mut pause = Duration::from_millis(1);
    loop {
        if !logged && start.elapsed() > Duration::from_secs(5) {
            eprintln!("[transport] still waiting for /json/version on 127.0.0.1:{port} ...");
            logged = true;
        }
        match http_get_body("127.0.0.1", port, "/json/version") {
            Ok(body) => {
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(&body) {
                    if let Some(url) = v.get("webSocketDebuggerUrl").and_then(|u| u.as_str()) {
                        return Ok(url.to_string());
                    }
                }
            }
            Err(e) => {
                if start.elapsed() > timeout {
                    anyhow::bail!("lightpanda serve did not expose /json/version on 127.0.0.1:{port}: {e:#}");
                }
            }
        }
        if start.elapsed() > timeout {
            anyhow::bail!("timed out waiting for /json/version on 127.0.0.1:{port}");
        }
        thread::sleep(pause);
        pause = (pause * 2).min(Duration::from_millis(25));
    }
}

/// Poll the DevTools HTTP server (`/json/version`) for the browser-level
/// WebSocket URL. Tolerates a launcher-stub exit like [`read_devtools_port`].
fn poll_ws_url(port: u16, timeout: Duration, child: &mut Owned) -> Result<String> {
    let start = Instant::now();
    let mut attempts = 0u64;
    loop {
        attempts += 1;
        match child.exited() {
            Some(status) if !status.success() => {
                anyhow::bail!("chrome exited during launch (status {status}) after {attempts} polls");
            }
            _ => {}
        }
        match http_get_body("127.0.0.1", port, "/json/version") {
            Ok(body) => {
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(&body) {
                    if let Some(url) = v.get("webSocketDebuggerUrl").and_then(|u| u.as_str()) {
                        return Ok(url.to_string());
                    }
                }
            }
            Err(e) => {
                if attempts.is_multiple_of(40) {
                    eprintln!("[browser] /json/version poll {attempts}: {e:#}");
                }
            }
        }
        if start.elapsed() > timeout {
            anyhow::bail!("timed out waiting for chrome DevTools on port {port} after {attempts} polls");
        }
        thread::sleep(Duration::from_millis(25));
    }
}

/// Minimal blocking HTTP GET; returns the response body.
///
/// Stops as soon as the body is complete (Content-Length or a chunked
/// terminator) instead of reading to EOF: keep-alive servers such as
/// `lightpanda serve` answer `/json/version` but never close the socket, so
/// a read-to-EOF client sat in `read` until its 5 s timeout (EAGAIN) on
/// every poll and never saw the URL.
///
/// Bounded: an `--attach` endpoint can be any server, so an answer larger
/// than [`HTTP_BODY_LIMIT`] or still arriving after [`HTTP_ANSWER_TIME`] is
/// an error, not memory filled or a start that never ends.
pub(crate) fn http_get_body(host: &str, port: u16, path: &str) -> Result<String> {
    http_get_body_within(host, port, path, HTTP_BODY_LIMIT, HTTP_ANSWER_TIME)
}

/// The most a DevTools HTTP answer may be: ten times Chrome's largest, its
/// `/json/protocol` (1.6 MB in Chrome 153).
const HTTP_BODY_LIMIT: usize = 16 << 20;

/// How long a whole DevTools HTTP answer may take (each read: 5 s).
const HTTP_ANSWER_TIME: Duration = Duration::from_secs(30);

fn http_get_body_within(host: &str, port: u16, path: &str, limit: usize, within: Duration) -> Result<String> {
    let deadline = Instant::now() + within;
    let stream = TcpStream::connect((host, port))?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    let mut stream = crate::steady::Steady(stream);
    // NB: Chrome's DevTools HTTP server rejects HTTP/1.0 outright.
    // With the port: Chrome builds the WebSocket URL it returns from it.
    write!(stream, "GET {path} HTTP/1.1\r\nHost: {host}:{port}\r\nConnection: close\r\n\r\n")?;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let mut scan = BodyScan::new();
    loop {
        if let Some(body) = scan.feed(&buf) {
            return Ok(String::from_utf8_lossy(&body).into_owned());
        }
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.len() > limit {
            anyhow::bail!(
                "the answer to {path} from {host}:{port} is over {} MB: not a DevTools endpoint",
                limit >> 20
            );
        }
        if Instant::now() >= deadline {
            anyhow::bail!("the answer to {path} from {host}:{port} did not end within {} s", within.as_secs());
        }
    }
    // EOF: whatever follows the headers is the body.
    let resp = String::from_utf8_lossy(&buf);
    let body = resp
        .split_once("\r\n\r\n")
        .map(|(_, b)| b)
        .or_else(|| resp.split_once("\n\n").map(|(_, b)| b))
        .ok_or_else(|| anyhow::anyhow!("malformed http response"))?;
    Ok(body.to_string())
}

/// How the body of a response is framed, once the headers are in.
enum Framing {
    Length(usize),
    Chunked,
    Unknown,
}

/// Finds the end of a response body as the bytes arrive. Each call to
/// [`BodyScan::feed`] takes the whole buffer so far but looks only at what is
/// new: the header end is searched for from where the last search stopped
/// (less three bytes, for a terminator split across reads), the headers are
/// parsed once, and chunks already decoded are not decoded again. A body of
/// n bytes read 4 KB at a time costs O(n), not O(n^2).
struct BodyScan {
    /// Where the next search for the header end starts.
    searched: usize,
    /// Index of the `\r\n\r\n` once found, and how the body is framed.
    header_end: Option<(usize, Framing)>,
    /// Chunked: the decoded body so far, and where the next chunk-size line
    /// starts, counted from the start of the body.
    decoded: Vec<u8>,
    at: usize,
}

impl BodyScan {
    fn new() -> Self {
        BodyScan { searched: 0, header_end: None, decoded: Vec::new(), at: 0 }
    }

    fn feed(&mut self, buf: &[u8]) -> Option<Vec<u8>> {
        if self.header_end.is_none() {
            let end = buf[self.searched..].windows(4).position(|w| w == b"\r\n\r\n");
            let Some(end) = end.map(|p| p + self.searched) else {
                self.searched = buf.len().saturating_sub(3);
                return None;
            };
            let head = String::from_utf8_lossy(&buf[..end]).to_ascii_lowercase();
            let header =
                |name: &str| head.lines().find_map(|line| line.strip_prefix(name)).map(|v| v.trim().to_string());
            let framing = if let Some(len) = header("content-length:").and_then(|v| v.parse::<usize>().ok()) {
                Framing::Length(len)
            } else if header("transfer-encoding:").is_some_and(|v| v.contains("chunked")) {
                Framing::Chunked
            } else {
                Framing::Unknown
            };
            self.header_end = Some((end, framing));
        }
        let (end, framing) = self.header_end.as_ref()?;
        let body = &buf[end + 4..];
        match framing {
            Framing::Length(len) => (body.len() >= *len).then(|| body[..*len].to_vec()),
            Framing::Unknown => None,
            Framing::Chunked => loop {
                let line_end = self.at + body.get(self.at..)?.windows(2).position(|w| w == b"\r\n")?;
                let size_hex = String::from_utf8_lossy(&body[self.at..line_end]);
                let size = usize::from_str_radix(size_hex.split(';').next()?.trim(), 16).ok()?;
                let data = line_end + 2;
                if size == 0 {
                    return Some(std::mem::take(&mut self.decoded));
                }
                self.decoded.extend_from_slice(body.get(data..data + size)?);
                self.at = data + size + 2;
            },
        }
    }
}

#[cfg(test)]
mod tests {
    /// The response body once `buf` holds all of it (by Content-Length or
    /// chunked encoding), in one look.
    fn complete_body(buf: &[u8]) -> Option<Vec<u8>> {
        BodyScan::new().feed(buf)
    }

    /// A browser that writes to a pipe nobody reads is stuck or killed: one
    /// line that isn't UTF-8 must not end the reading.
    #[cfg(unix)]
    #[test]
    fn what_a_browser_prints_is_read_to_the_end() {
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", r"printf 'caf\351\n'; echo last words >&2"]);
        let (_child, output) = spawn_server(cmd).unwrap();
        assert_eq!(output.last_words(), "caf\u{fffd}\nlast words");
        assert!(output.closed());
    }

    #[test]
    fn a_crash_keeps_its_fatal_line_past_the_stack_dump() {
        let mut log = String::from("[1:1:1011/030707.3:FATAL:zygote_host_impl_linux.cc:130] No usable sandbox! ...\n");
        log.push_str("Received signal 6\n");
        for i in 0..30 {
            log.push_str(&format!(" r{i}: 0000000000000006 r13: 0000235000148000\n"));
        }
        log.push_str("[end of stack trace]\n");
        let stderr = StderrTail::of(&log);
        assert!(!stderr.tail().contains("No usable sandbox"));
        assert!(stderr.first_fatal().is_some_and(|f| f.contains("No usable sandbox")));
        assert_eq!(StderrTail::of("").first_fatal(), None);
    }

    use super::*;

    #[test]
    fn extracts_devtools_url_from_chrome_stderr() {
        let line = "DevTools listening on ws://127.0.0.1:65408/devtools/browser/abc-123";
        assert_eq!(extract_devtools_url(line), Some("ws://127.0.0.1:65408/devtools/browser/abc-123".to_string()));
    }

    #[test]
    fn http_body_completes_without_eof() {
        let resp = b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello";
        assert_eq!(complete_body(resp).as_deref(), Some(&b"hello"[..]));
        assert_eq!(complete_body(&resp[..resp.len() - 1]), None, "needs all 5 bytes");
        let chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n2\r\nde\r\n0\r\n\r\n";
        assert_eq!(complete_body(chunked).as_deref(), Some(&b"abcde"[..]));
        assert_eq!(complete_body(b"HTTP/1.1 200 OK\r\n\r\nbody"), None, "unframed: read to EOF");
    }

    /// The scan is fed the buffer as it grows, as `http_get_body` does, and
    /// gives what a single look at the whole buffer gives, whatever the read
    /// size (terminators split across reads included).
    #[test]
    fn a_scan_fed_piecemeal_matches_one_look() {
        let body: Vec<u8> = (0..300_000u32).map(|i| b'a' + (i % 26) as u8).collect();
        let mut length = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len()).into_bytes();
        length.extend_from_slice(&body);
        let mut chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec();
        for part in body.chunks(7000) {
            chunked.extend_from_slice(format!("{:x}\r\n", part.len()).as_bytes());
            chunked.extend_from_slice(part);
            chunked.extend_from_slice(b"\r\n");
        }
        chunked.extend_from_slice(b"0\r\n\r\n");
        for (name, resp) in [("length", &length), ("chunked", &chunked)] {
            for step in [1usize, 3, 4, 5, 4096] {
                // One byte at a time is slow on a big body: use the head and the end.
                let resp: Vec<u8> = if step < 4 { resp[..200].to_vec() } else { resp.to_vec() };
                let mut scan = BodyScan::new();
                let mut got = None;
                let mut buf = Vec::new();
                for piece in resp.chunks(step) {
                    buf.extend_from_slice(piece);
                    // As `http_get_body` does: the first answer is the answer.
                    got = scan.feed(&buf);
                    if got.is_some() {
                        break;
                    }
                }
                let once = complete_body(&resp);
                assert!(got == once, "{name}, read {step} at a time");
                if step >= 4 {
                    assert!(got.as_deref() == Some(&body[..]), "{name}, read {step} at a time");
                }
            }
        }
    }

    /// A 1 MB body from a server, read 4 KB at a time, arrives whole, in
    /// either framing.
    #[test]
    fn http_get_reads_a_megabyte_body() {
        let body: String = (0..1_000_000u32).map(|i| (b'a' + (i % 26) as u8) as char).collect();
        for chunked in [false, true] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let sent = body.clone();
            let server = std::thread::spawn(move || {
                let (mut sock, _) = listener.accept().unwrap();
                let mut req = [0u8; 1024];
                let _ = sock.read(&mut req);
                if chunked {
                    write!(sock, "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n").unwrap();
                    for part in sent.as_bytes().chunks(4000) {
                        write!(sock, "{:x}\r\n", part.len()).unwrap();
                        sock.write_all(part).unwrap();
                        write!(sock, "\r\n").unwrap();
                    }
                    write!(sock, "0\r\n\r\n").unwrap();
                } else {
                    write!(sock, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", sent.len()).unwrap();
                    sock.write_all(sent.as_bytes()).unwrap();
                }
                std::thread::sleep(Duration::from_millis(300)); // keep-alive: no close
            });
            let started = Instant::now();
            let got = http_get_body("127.0.0.1", port, "/big").unwrap();
            assert!(got == body, "{} bytes back, chunked {chunked}", got.len());
            assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
            server.join().unwrap();
        }
    }

    /// A server that never stops sending, and one that sends a byte at a
    /// time for ever, each end in an error that says which; neither fills
    /// memory or holds the start.
    #[test]
    fn http_get_gives_up_on_an_answer_without_end() {
        for trickle in [false, true] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let server = std::thread::spawn(move || {
                let (mut sock, _) = listener.accept().unwrap();
                let mut req = [0u8; 1024];
                let _ = sock.read(&mut req);
                let _ = write!(sock, "HTTP/1.1 200 OK\r\nContent-Length: 4000000000\r\n\r\n");
                let part = [b'a'; 8192];
                loop {
                    let sent = if trickle { sock.write_all(b"a") } else { sock.write_all(&part) };
                    if sent.is_err() {
                        break;
                    }
                    if trickle {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                }
            });
            let started = Instant::now();
            let err = http_get_body_within("127.0.0.1", port, "/json/version", 1 << 20, Duration::from_millis(500))
                .unwrap_err()
                .to_string();
            assert!(err.contains(if trickle { "did not end within" } else { "is over 1 MB" }), "{err}");
            assert!(started.elapsed() < Duration::from_secs(4), "{:?}", started.elapsed());
            server.join().unwrap();
        }
    }

    /// A keep-alive server that answers but never closes (lightpanda's
    /// `/json/version`) must not stall the poll until the read timeout.
    #[test]
    fn http_get_returns_before_keep_alive_server_closes() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            let mut req = [0u8; 1024];
            let _ = sock.read(&mut req);
            let body = r#"{"webSocketDebuggerUrl":"ws://127.0.0.1:1/x"}"#;
            write!(sock, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
            std::thread::sleep(Duration::from_secs(3)); // hold the socket open
        });
        let started = Instant::now();
        let body = http_get_body("127.0.0.1", port, "/json/version").unwrap();
        assert!(body.contains("webSocketDebuggerUrl"), "{body}");
        assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());
        server.join().unwrap();
    }

    #[test]
    fn ignores_non_devtools_stderr() {
        assert_eq!(extract_devtools_url("[0123/456789.123456:ERROR:chrome.cpp] noise"), None);
    }
}
