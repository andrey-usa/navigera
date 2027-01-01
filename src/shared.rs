//! One browser for many named sessions: each session works in a browser
//! context of its own on a browser that a small host process keeps.
//!
//! Every `-s <name>` used to launch a whole Chrome, and most of a Chrome's
//! memory is per browser, not per page: its browser, GPU, network, storage
//! and utility processes. One more browser context mostly adds its
//! renderer. So parallel agents, each on its own session, now cost one
//! browser plus a renderer each, as Playwright's one driver with a context
//! per test does. `start --own-browser` (or `NAVIGERA_SHARED_BROWSER=0`)
//! keeps a browser per session.
//!
//! How:
//! - The host (`navigera --session <socket> browser-host`, spawned detached
//!   by the first session that needs it) launches Chrome as a session would
//!   (same flags; the private pipe on Linux/macOS) and listens on a socket
//!   in the per-user session directory, `browser-<key>.sock` (on Windows the
//!   loopback-port-plus-token file sessions use).
//! - Each client gets a browser-level CDP session of its own
//!   (`Target.attachToBrowserTarget`), so its domain state (target
//!   discovery, download events) and its events are its own. The host
//!   forwards messages, renumbering command ids and routing by CDP session
//!   id; a client can only address the sessions it opened, and cannot close
//!   the browser. No DevTools port is opened: on Linux/macOS only this
//!   user's processes can reach the browser, as with a browser of one's own.
//! - A client with settings asks the host to hold the tabs that its pages
//!   open until they have them ([`crate::cdp::newtab`]). The browser holds
//!   every new tab then: the host lets the others' go at once and hands a
//!   client only its own.
//! - A client's browser contexts are disposed when its connection ends, a
//!   killed session server's included.
//! - A client that hangs holds up nobody: what it hasn't read waits in the
//!   host (see [`Socket`]), and it goes on where it was.
//! - The host closes the browser and exits once no client has been
//!   connected for the grace period (`NAVIGERA_SHARED_GRACE_S`, default
//!   30 s: the next agent's start is warm), or when the browser dies: every
//!   client's connection then ends, and each session's next command makes
//!   (or joins) a new one and carries on (see `Driver::recover`).
//! - Which browser: one per launch key (navigera's version, the executable,
//!   headless or not, natural mode, the launch flags including
//!   `NAVIGERA_EXTRA_FLAGS`, `NAVIGERA_DROP_FLAGS` and
//!   `NAVIGERA_NO_SANDBOX`, and what Chrome has from where it was started;
//!   sessions with a list, `--allow-domains`, share one of theirs, without
//!   WebRTC's UDP), per OS user (the session directory is the user's own). A
//!   file lock around find-or-launch makes two sessions starting at once
//!   share one browser, and keeps the host from closing the browser while a
//!   session is joining it.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{ExitCode, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(test)]
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use serde::Deserialize;
use serde_json::value::RawValue;

use crate::cdp::cbor;
use crate::cdp::client::{Codec, Frame, WS_MESSAGE_MAX};
use crate::cdp::newtab::{GO_ON, HOLD, HOLD_NEW_TABS};
use crate::cdp::CdpClient;
use crate::protocol::SessionConfig;
use crate::session::endpoint::{self, Listener, Stream};

/// How long the host keeps the browser after its last session left.
pub const DEFAULT_GRACE_S: u64 = 30;

/// How long a session waits for a host it started to listen.
const HOST_START: Duration = Duration::from_secs(60);

/// Does a session started with `config` go on the shared browser? Not
/// when it asked for its own (`--own-browser`, `NAVIGERA_SHARED_BROWSER=0`),
/// or works in a browser it does not launch (`--attach`, `--profile`), or
/// runs an engine that is its own CDP server (the host launches Chrome;
/// Lightpanda has one context per process), or asked for a DevTools port
/// on Linux/macOS (`--transport ws`, to open DevTools on it).
pub fn wanted(config: &SessionConfig) -> bool {
    if config.own_browser
        || crate::browser::is_cdp_server(&config.engine)
        || crate::wd::wanted(config)
        || config.attach.is_some()
        || config.profile.is_some()
        || config.electron.is_some()
    {
        return false;
    }
    if std::env::var("NAVIGERA_SHARED_BROWSER").is_ok_and(|v| matches!(v.trim(), "0" | "false" | "no" | "off")) {
        return false;
    }
    let transport = config.transport.clone().or_else(|| std::env::var("NAVIGERA_CDP_TRANSPORT").ok());
    if cfg!(unix) && transport.is_some_and(|t| t.trim() == "ws") {
        return false;
    }
    socket_fits()
}

/// Does the host's socket path fit a Unix socket address? Under a session
/// directory with a long path (a deep `$XDG_RUNTIME_DIR` or `$TMPDIR`) it
/// would not bind, and the session takes a browser of its own instead.
fn socket_fits() -> bool {
    if !cfg!(unix) {
        return true;
    }
    // The address holds the path and its NUL: 108 bytes on Linux, 104 on
    // macOS and the BSDs.
    let max = if cfg!(target_os = "linux") { 107 } else { 103 };
    match paths(&"0".repeat(16)) {
        Ok((socket, _, _)) if socket.as_os_str().len() > max => {
            eprintln!(
                "navigera: {} is too long for a socket address: this session has a browser of its own",
                socket.display()
            );
            false
        }
        _ => true,
    }
}

/// What a shared browser is launched as; sessions asking for the same
/// share one.
pub struct Spec {
    /// The resolved browser executable.
    pub exe: String,
    pub headless: bool,
    pub natural: bool,
    /// For sessions with a list ([`crate::domains`]).
    pub listed: bool,
}

impl Spec {
    /// The launch key: a hash of everything that makes two browsers differ.
    fn key(&self) -> String {
        let mut text = format!("{}\n{}\n{}\n{}\n", env!("CARGO_PKG_VERSION"), self.exe, self.headless, self.natural);
        // A host's browser speaks the form its first session asked for
        // (`NAVIGERA_CDP_CBOR`): sessions asking for the other get another.
        if cfg!(unix) && crate::browser::pipe_codec() == Codec::Json {
            text.push_str("json\n");
        }
        for flag in crate::browser::launch_flags(self.headless, self.listed) {
            text.push_str(&flag);
            text.push('\n');
        }
        text.push_str(&surroundings(self.headless, &|name| std::env::var(name).ok()));
        format!("{:016x}", fnv1a(text.as_bytes()))
    }
}

/// What Chrome has from where it was started, and a page, or who watches the
/// network, can tell: the proxies and the language (macOS and Windows have
/// those in their settings), the time zone, the network itself where Linux
/// gives a program one of its own (`ip netns exec`), and the screen for a
/// window.
fn surroundings(headless: bool, var: &dyn Fn(&str) -> Option<String>) -> String {
    let mut text = format!("zone {}\n", var("TZ").unwrap_or_default());
    if let Ok(network) = std::fs::read_link("/proc/self/ns/net") {
        text.push_str(&format!("network {}\n", network.display()));
    }
    if cfg!(all(unix, not(target_os = "macos"))) {
        text.push_str(&format!("{}language {}\n", crate::proxy::surroundings(var), language(var)));
        for screen in ["DISPLAY", "WAYLAND_DISPLAY"].iter().filter(|_| !headless) {
            text.push_str(&format!("{screen} {}\n", var(screen).unwrap_or_default()));
        }
    }
    text
}

/// The languages Chrome looks for, by the first of these that is set (as
/// glib reads them), without the one it has anyway: American English, as
/// which it takes `C`, too.
fn language(var: &dyn Fn(&str) -> Option<String>) -> String {
    let names = ["LANGUAGE", "LC_ALL", "LC_MESSAGES", "LANG"];
    let set = names.iter().find_map(|name| var(name).filter(|value| !value.is_empty())).unwrap_or_default();
    let known = set.split(':').map(|one| one.split(['.', '@']).next().unwrap_or_default());
    known.filter(|one| !matches!(*one, "" | "C" | "POSIX" | "en" | "en_US")).collect::<Vec<_>>().join(":")
}

/// FNV-1a: stable across builds and platforms, unlike std's hasher.
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x0000_0100_0000_01b3))
}

/// The host's socket, lock and log for a launch key.
fn paths(key: &str) -> Result<(PathBuf, PathBuf, PathBuf)> {
    let dir = crate::session::session_dir().context("session directory")?;
    Ok((
        dir.join(format!("browser-{key}.sock")),
        dir.join(format!("browser-{key}.lock")),
        dir.join(format!("browser-{key}.log")),
    ))
}

/// Held by a session while it joins the shared browser: the host does not
/// close the browser, and no second host starts, until it is dropped.
pub struct Lease {
    _lock: std::fs::File,
}

fn lock_file(path: &Path) -> Result<std::fs::File> {
    // The session directory is this user's alone (0700, checked), so
    // nothing else can have planted a link here.
    std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
        .with_context(|| format!("open {}", path.display()))
}

/// Connect to the shared browser `spec` describes, starting its host if
/// none runs. Returns the connection, the lease to drop once the session's
/// context exists, and the host's socket.
pub fn connect(spec: &Spec) -> Result<(Stream, Lease, PathBuf)> {
    let (socket, lock_path, log) = paths(&spec.key())?;
    let lock = lock_file(&lock_path)?;
    lock.lock().with_context(|| format!("lock {}", lock_path.display()))?;
    let lease = Lease { _lock: lock };
    match endpoint::connect(&socket) {
        Ok(stream) => return Ok((stream, lease, socket)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        // Left over from a host that crashed. If that host is there after
        // all, its sessions and this one no longer share a browser: the log
        // says why this one took it for gone.
        Err(e) => {
            eprintln!("navigera: starting a new shared browser: nobody answers at {} ({e})", socket.display());
            let _ = std::fs::remove_file(&socket);
        }
    }
    let mut child = spawn_host(spec, &socket, &log)?;
    let deadline = Instant::now() + HOST_START;
    let started = Instant::now();
    loop {
        if let Ok(stream) = endpoint::connect(&socket) {
            // Reaped when it exits, so a long-lived session server keeps
            // no zombie behind.
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            if started.elapsed() >= crate::timing::SLOW {
                eprintln!(
                    "navigera: the shared browser was there after {} ms; it says:\n{}",
                    started.elapsed().as_millis(),
                    crate::session::log_tail(&log, 5)
                );
            }
            return Ok((stream, lease, socket));
        }
        if let Ok(Some(status)) = child.try_wait() {
            bail!("the shared browser did not start ({status}):\n{}", crate::session::log_tail(&log, 20));
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            bail!("the shared browser did not start within {} s; see {}", HOST_START.as_secs(), log.display());
        }
        let step = if started.elapsed() < Duration::from_secs(3) { 5 } else { 50 };
        std::thread::sleep(Duration::from_millis(step));
    }
}

fn spawn_host(spec: &Spec, socket: &Path, log: &Path) -> Result<std::process::Child> {
    let exe = std::env::current_exe().context("locate the navigera binary")?;
    // Written anew below: why the host before this one closed is in there.
    crate::timing::log(&format!(
        "[browser] a new host for the shared browser; the log of the one before ends with:\n{}",
        crate::session::log_tail(log, 5)
    ));
    let log = crate::session::create_log(log).with_context(|| format!("create {}", log.display()))?;
    let mut cmd = std::process::Command::new(exe);
    // `--session` first: a program that embeds navigera (bitti) hands
    // such a command line to navigera's CLI.
    cmd.arg("--session").arg(socket).arg("--chromium").arg(&spec.exe);
    if !spec.headless {
        cmd.arg("--headed");
    }
    if spec.natural {
        cmd.arg("--natural");
    }
    cmd.arg("browser-host");
    if spec.listed {
        cmd.arg("--listed");
    }
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::from(log));
    crate::proc::spawn_detached(&mut cmd).context("spawn the shared browser's host")
}

/// A CDP client over a connection to the host (NUL-terminated JSON, as on
/// Chrome's pipe). Must run where `handle`'s runtime can register sockets.
pub fn client(stream: Stream, handle: &tokio::runtime::Handle) -> Result<CdpClient> {
    let _guard = handle.enter();
    stream.set_nonblocking(true).context("shared browser connection")?;
    #[cfg(unix)]
    let (reader, writer) = tokio::net::UnixStream::from_std(stream).context("shared browser connection")?.into_split();
    #[cfg(windows)]
    let (reader, writer) = tokio::net::TcpStream::from_std(stream).context("shared browser connection")?.into_split();
    // The host's form: CBOR where its browser speaks CBOR (the pipe), so
    // a large answer crosses the host as the browser wrote it.
    let codec = if cfg!(unix) { crate::browser::pipe_codec() } else { Codec::Json };
    Ok(CdpClient::connect_framed(reader, writer, codec))
}

/// Where a client's messages go.
enum Out {
    Socket(Socket),
    #[cfg(test)]
    Channel(mpsc::Sender<Vec<u8>>),
}

/// A client's socket, written by whichever thread routes the message, under
/// the router's lock. That is the fastest way while the client reads. One
/// that takes nothing for [`SLOW`] (its process is stopped, or gets no
/// processor) would hold up every other client: what it has not taken goes
/// to `late` then, and a thread writes it once the client reads again.
struct Socket {
    stream: Arc<Stream>,
    late: Arc<Mutex<Late>>,
}

/// What a client has not taken yet.
#[derive(Default)]
struct Late {
    bytes: Vec<u8>,
    /// A thread writes them. All that comes meanwhile lines up behind.
    writing: bool,
}

/// How long a write to a client may hold up the others.
const SLOW: Duration = Duration::from_millis(20);

/// How much may wait for a client that hangs, besides what its thread is
/// writing. One that lets more come loses its connection.
const LATE_MAX: usize = 64 * 1024 * 1024;

/// The write timeout of a client's socket. On Windows a write that it ends
/// may have sent anything, so [`write_now`] asks before it writes there.
const WRITE_TIMEOUT: Duration = if cfg!(unix) { SLOW } else { Duration::from_secs(5) };

impl Socket {
    fn new(stream: Stream) -> Socket {
        let _ = stream.set_write_timeout(Some(WRITE_TIMEOUT));
        Socket { stream: Arc::new(stream), late: Arc::default() }
    }

    /// Write `parts` one after another, or line them up. An error says that
    /// the client is gone, or hangs with [`LATE_MAX`] waiting.
    fn write(&self, parts: &[&[u8]]) -> io::Result<()> {
        let mut late = self.late.lock().unwrap();
        if late.writing {
            if late.bytes.len() > LATE_MAX {
                return Err(io::ErrorKind::TimedOut.into());
            }
            parts.iter().for_each(|part| late.bytes.extend_from_slice(part));
            return Ok(());
        }
        for (i, part) in parts.iter().enumerate() {
            let sent = write_now(&self.stream, part)?;
            if sent < part.len() {
                late.bytes.extend_from_slice(&part[sent..]);
                parts[i + 1..].iter().for_each(|part| late.bytes.extend_from_slice(part));
                late.writing = true;
                let (stream, late) = (Arc::clone(&self.stream), Arc::clone(&self.late));
                std::thread::spawn(move || write_late(&stream, &late));
                break;
            }
        }
        Ok(())
    }

    fn close(&self) {
        let _ = self.stream.shutdown(std::net::Shutdown::Both);
    }
}

/// Write until all is sent or the client has taken nothing for [`SLOW`], and
/// say how much it took.
#[cfg(unix)]
fn write_now(mut stream: &Stream, bytes: &[u8]) -> io::Result<usize> {
    let mut sent = 0;
    while sent < bytes.len() {
        match stream.write(&bytes[sent..]) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => sent += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => break,
            Err(e) => return Err(e),
        }
    }
    Ok(sent)
}

/// As above. A Windows socket with room takes a message of any size at once.
#[cfg(windows)]
fn write_now(mut stream: &Stream, bytes: &[u8]) -> io::Result<usize> {
    use std::os::windows::io::AsRawSocket;
    #[repr(C)]
    struct PollFd {
        socket: usize,
        events: i16,
        revents: i16,
    }
    const POLLWRNORM: i16 = 0x0010;
    #[link(name = "ws2_32")]
    extern "system" {
        fn WSAPoll(fds: *mut PollFd, count: u32, timeout_ms: i32) -> i32;
    }
    let mut fd = PollFd { socket: stream.as_raw_socket() as usize, events: POLLWRNORM, revents: 0 };
    // SAFETY: one initialized PollFd that outlives the call, of a socket that
    // `stream` keeps open.
    if unsafe { WSAPoll(&mut fd, 1, SLOW.as_millis() as i32) } == 0 {
        return Ok(0);
    }
    stream.write_all(bytes)?;
    Ok(bytes.len())
}

/// Write what waits for a client, for as long as it takes. The end of its
/// connection, or of its process, ends this too.
fn write_late(mut stream: &Stream, late: &Mutex<Late>) {
    let _ = stream.set_write_timeout(None);
    loop {
        let bytes = {
            let mut late = late.lock().unwrap();
            if late.bytes.is_empty() {
                let _ = stream.set_write_timeout(Some(WRITE_TIMEOUT));
                late.writing = false;
                return;
            }
            std::mem::take(&mut late.bytes)
        };
        if stream.write_all(&bytes).is_err() {
            let _ = stream.shutdown(std::net::Shutdown::Both);
            return;
        }
    }
}

/// A command the browser has yet to answer.
enum Pending {
    /// A client's: its own id, and what the answer tells the router.
    Client { client: u64, id: u64, kind: Kind },
    /// The browser-level session a new client gets.
    Root(u64),
    /// The host's own.
    Host,
}

#[derive(Clone, Copy)]
enum Kind {
    Plain,
    /// The answer names a CDP session the client opened.
    Attach,
    /// The answer names a browser context the client made.
    CreateContext,
}

struct Client {
    out: Out,
    /// The form it writes, and is written, messages in: its first byte
    /// says (an envelope's `0xd8` is CBOR).
    codec: Codec,
    /// Its browser-level CDP session, once the browser made it.
    root: Option<String>,
    /// What it sent before that.
    queued: Vec<String>,
    /// The browser contexts it made, disposed when it goes.
    contexts: HashSet<String>,
    /// It wants the tabs that its pages open held (see [`HOLD_NEW_TABS`]).
    holds: bool,
}

impl Client {
    /// A message the router wrote as JSON text, in the client's form.
    fn send(&self, text: String) {
        match self.codec {
            Codec::Json => {
                let mut bytes = text.into_bytes();
                bytes.push(0);
                self.write(&[&bytes]);
            }
            // Small (the router's own answers, refusals and the messages it
            // reads): parsed once more to write them in CBOR.
            Codec::Cbor => {
                if let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) {
                    self.write(&[&cbor::encode(&value)]);
                }
            }
        }
    }

    /// Say that its command `text` positively never ran: the session relaunches
    /// the browser and runs it.
    fn refuse_unsent(&self, text: &str) {
        if let Some(id) = serde_json::from_str::<Envelope>(text).ok().and_then(|message| message.id) {
            self.send(refusal(id, crate::cdp::NEVER_REACHED));
        }
    }

    /// A CBOR message from the browser, given as parts one after another:
    /// to a CBOR client as it is, without a copy; to a JSON one as text.
    fn send_cbor(&self, parts: &[&[u8]]) {
        match self.codec {
            Codec::Cbor => self.write(parts),
            Codec::Json => {
                if let Ok(value) = cbor::to_value(&parts.concat()) {
                    self.send(value.to_string());
                }
            }
        }
    }

    /// Write `parts` as one message. The router writes under its lock, so
    /// no other message comes between them; small ones go in one write.
    fn write(&self, parts: &[&[u8]]) {
        let (joined, one);
        let parts = if parts.len() > 1 && parts.iter().map(|p| p.len()).sum::<usize>() < 64 * 1024 {
            joined = parts.concat();
            one = [joined.as_slice()];
            &one[..]
        } else {
            parts
        };
        match &self.out {
            // A failed write ends the connection; its reader sees that and
            // the client goes.
            Out::Socket(socket) => {
                if socket.write(parts).is_err() {
                    socket.close();
                }
            }
            #[cfg(test)]
            Out::Channel(tx) => {
                let _ = tx.send(parts.concat());
            }
        }
    }

    /// End the connection.
    fn close(&self) {
        match &self.out {
            Out::Socket(socket) => socket.close(),
            #[cfg(test)]
            Out::Channel(_) => {}
        }
    }
}

/// The fields of a CDP message the router reads; the rest passes as is.
#[derive(Deserialize)]
struct Envelope<'a> {
    id: Option<u64>,
    #[serde(borrow)]
    method: Option<Cow<'a, str>>,
    #[serde(rename = "sessionId", borrow)]
    session_id: Option<Cow<'a, str>>,
    #[serde(borrow)]
    params: Option<&'a RawValue>,
    #[serde(borrow)]
    result: Option<&'a RawValue>,
    #[serde(borrow)]
    error: Option<&'a RawValue>,
}

#[derive(Deserialize)]
struct Fields<'a> {
    #[serde(rename = "sessionId", borrow)]
    session_id: Option<Cow<'a, str>>,
    #[serde(rename = "browserContextId", borrow)]
    context: Option<Cow<'a, str>>,
}

/// `Target.attachedToTarget`, and `Target.detachedFromTarget`, which names
/// the session only.
#[derive(Deserialize)]
struct Attached<'a> {
    #[serde(rename = "sessionId", borrow)]
    session_id: Cow<'a, str>,
    #[serde(rename = "waitingForDebugger", default)]
    waiting: bool,
    #[serde(rename = "targetInfo", borrow)]
    target: Option<Target<'a>>,
}

#[derive(Deserialize)]
struct Target<'a> {
    #[serde(rename = "type", borrow)]
    kind: Cow<'a, str>,
    #[serde(rename = "openerId", borrow)]
    opener_id: Option<Cow<'a, str>>,
    #[serde(rename = "browserContextId", borrow)]
    context: Option<Cow<'a, str>>,
}

fn fields(raw: Option<&RawValue>) -> Option<Fields<'_>> {
    serde_json::from_str(raw?.get()).ok()
}

/// A CDP message's envelope read without parsing the message: the id at
/// the front (`{"id":N,`), the method after it or at the front
/// (`"method":"M"`), and a top-level `sessionId` at the end
/// (`,"sessionId":"S"}`). Chrome and navigera's client both write the id
/// first and the session last, so the router can renumber and route the
/// answers and events it only passes on (nearly all of them: a large
/// snapshot is thousands) with string edits instead of a parse of the whole
/// message. A raw `,"sessionId":"` cannot occur inside a JSON string (its
/// quotes are escaped), and an object nested at the end would leave `}}`,
/// so a text that ends that way names the top-level session.
#[derive(Debug, PartialEq)]
struct Shape<'a> {
    /// The id and where its digits end.
    id: Option<(u64, usize)>,
    method: Option<&'a str>,
    /// The session and where `,"sessionId"` starts.
    session: Option<(&'a str, usize)>,
}

fn shape(text: &str) -> Shape<'_> {
    let plain = |v: &str| !v.is_empty() && !v.contains(['"', '\\']);
    let id = text.strip_prefix("{\"id\":").and_then(|rest| {
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        let end = 6 + digits;
        (digits > 0 && text.as_bytes().get(end) == Some(&b','))
            .then(|| rest[..digits].parse().ok().map(|n| (n, end)))?
    });
    let method_at = match id {
        Some((_, end)) => text[end..].strip_prefix(",\"method\":\"").map(|_| end + 11),
        None => text.strip_prefix("{\"method\":\"").map(|_| 11),
    };
    let method = method_at.and_then(|at| text[at..].split_once('"').map(|(m, _)| m)).filter(|m| plain(m));
    let session = text
        .strip_suffix("\"}")
        .and_then(|body| body.rfind(",\"sessionId\":\"").map(|at| (&body[at + 14..], at)))
        .filter(|(v, _)| plain(v));
    Shape { id, method, session }
}

/// `text` with its id (digits ending at `end`) replaced.
fn with_id(text: &str, end: usize, id: u64) -> String {
    format!("{{\"id\":{id}{}", &text[end..])
}

/// `text` without its trailing `,"sessionId":"…"` (starting at `at`).
fn without_session(text: &str, at: usize) -> String {
    let mut out = String::with_capacity(at + 1);
    out.push_str(&text[..at]);
    out.push('}');
    out
}

fn quoted(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into())
}

fn command(id: u64, method: &str, params: &str, session: Option<&str>) -> String {
    let mut text = format!("{{\"id\":{id},\"method\":{},\"params\":{params}", quoted(method));
    if let Some(session) = session {
        text.push_str(",\"sessionId\":");
        text.push_str(&quoted(session));
    }
    text.push('}');
    text
}

fn answer(id: u64, result: Option<&RawValue>, error: Option<&RawValue>, session: Option<&str>) -> String {
    let mut text = match (result, error) {
        (_, Some(error)) => format!("{{\"id\":{id},\"error\":{}", error.get()),
        (Some(result), None) => format!("{{\"id\":{id},\"result\":{}", result.get()),
        (None, None) => format!("{{\"id\":{id},\"result\":{{}}"),
    };
    if let Some(session) = session {
        text.push_str(",\"sessionId\":");
        text.push_str(&quoted(session));
    }
    text.push('}');
    text
}

/// The `"id"` of a frame routed to the browser (the router's global id).
fn routed_id(text: &str) -> Option<u64> {
    let at = text.find("\"id\":")? + 5;
    text[at..].trim_start().chars().take_while(|c| c.is_ascii_digit()).collect::<String>().parse().ok()
}

fn refusal(id: u64, message: &str) -> String {
    let code = if message == crate::cdp::NEVER_REACHED { crate::cdp::NEVER_REACHED_CODE } else { -32000 };
    format!("{{\"id\":{id},\"error\":{{\"code\":{code},\"message\":{}}}}}", quoted(message))
}

fn event(method: &str, params: Option<&RawValue>, session: Option<&str>) -> String {
    let mut text = format!("{{\"method\":{},\"params\":{}", quoted(method), params.map_or("{}", RawValue::get));
    if let Some(session) = session {
        text.push_str(",\"sessionId\":");
        text.push_str(&quoted(session));
    }
    text.push('}');
    text
}

/// The commands the router reads (answers itself, refuses, or learns a
/// session or a context from): every other is only passed on.
const SPECIAL: [&str; 10] = [
    CLOSE_IF_UNUSED,
    HOLD_NEW_TABS,
    "Browser.close",
    "Browser.crash",
    "Browser.crashGpuProcess",
    "Target.attachToTarget",
    "Target.attachToBrowserTarget",
    "Target.createBrowserContext",
    "Target.detachFromTarget",
    "Target.disposeBrowserContext",
];

/// The message `bytes` (CBOR) to `client`, with a new id first when one is
/// given and without the entries at `skip`; the other entries as written,
/// adjacent ones in one slice.
fn send_entries(client: &Client, bytes: &[u8], entries: &[cbor::Entry<'_>], skip: &[Option<usize>], id: Option<u64>) {
    let id = id.map(|id| cbor::entry("id", &id.into()));
    let mut kept: Vec<std::ops::Range<usize>> = Vec::with_capacity(entries.len());
    for (at, e) in entries.iter().enumerate() {
        if skip.contains(&Some(at)) {
            continue;
        }
        match kept.last_mut() {
            Some(last) if last.end == e.entry.start => last.end = e.entry.end,
            _ => kept.push(e.entry.clone()),
        }
    }
    let len = id.as_ref().map_or(0, Vec::len) + kept.iter().map(|r| r.len()).sum::<usize>();
    let Some(start) = cbor::map_start(len) else { return };
    let mut parts: Vec<&[u8]> = Vec::with_capacity(kept.len() + 3);
    parts.push(&start);
    if let Some(id) = &id {
        parts.push(id);
    }
    parts.extend(kept.iter().map(|r| &bytes[r.clone()]));
    parts.push(&[cbor::MAP_END]);
    client.send_cbor(&parts);
}

/// Why a client's command that a CBOR browser can't be sent is refused.
const UNREADABLE: &str = "the command is not JSON the browser can read";

/// The host's own method: close the browser as soon as no session uses it
/// (`sessions --clean`), not after the grace period.
pub(crate) const CLOSE_IF_UNUSED: &str = "Navigera.closeIfUnused";

/// Ask the host on `socket` to close its browser once it has no session.
pub fn close_if_unused(socket: &Path) {
    let Ok(mut stream) = endpoint::connect(socket) else { return };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.write_all(format!("{}\0", command(1, CLOSE_IF_UNUSED, "{}", None)).as_bytes());
    // The answer comes once the host made this connection a client; it
    // counts as gone once this returns and the stream drops.
    let mut answer = Vec::new();
    let _ = BufReader::new(&stream).read_until(0, &mut answer);
}

/// What the host tells a client that tries to close the browser.
pub const NOT_CLOSED: &str = "this browser is shared with other sessions: it closes on its own once no session uses it";

struct Router {
    /// Messages to the browser, in its form (see
    /// [`crate::browser::launch_host`]).
    to_chrome: tokio::sync::mpsc::UnboundedSender<Vec<u8>>,
    /// The browser's form: CBOR on the pipe, JSON over a WebSocket.
    chrome: Codec,
    /// Says as soon as the connection to the browser has ended: a request
    /// refused then never left the host, so it positively did not run.
    chrome_dead: Arc<AtomicBool>,
    /// Ids the host sends with: above what the launch used, and within
    /// the int32 Chrome takes.
    next_id: u64,
    clients: HashMap<u64, Client>,
    pending: HashMap<u64, Pending>,
    /// Which client each CDP session belongs to.
    owners: HashMap<String, u64>,
    /// Those opened on the host's own connection: tabs that the browser held
    /// as they opened (see [`HOLD_NEW_TABS`]).
    lent: HashSet<String>,
    /// Whether the browser was told to hold them.
    holding: bool,
    /// Since when no client has been connected.
    idle_since: Option<Instant>,
    /// `Navigera.closeIfUnused` came: close as soon as no client is left,
    /// without the grace period.
    close_now: bool,
}

impl Router {
    fn send_chrome(&mut self, pending: Pending, method: &str, params: &str, session: Option<&str>) {
        let id = self.next_id;
        self.next_id += 1;
        if let Err(why) = self.write_chrome(command(id, method, params, session)) {
            // The writer to the browser is gone: a client's request never
            // left the host, so it positively did not run. Say so - the
            // session relaunches the browser and runs it.
            if let Pending::Client { client, id, .. } = pending {
                if let Some(c) = self.clients.get(&client) {
                    c.send(refusal(id, why));
                }
            }
            return;
        }
        self.pending.insert(id, pending);
    }

    /// A message in JSON text, to the browser in its form. Refused with
    /// why: the writer to the browser is gone (then it positively never
    /// ran), or a client's command isn't JSON a CBOR browser can be sent.
    fn write_chrome(&self, text: String) -> Result<(), &'static str> {
        if self.chrome_dead.load(Ordering::SeqCst) {
            return Err(crate::cdp::NEVER_REACHED);
        }
        let bytes = match self.chrome {
            Codec::Json => text.into_bytes(),
            Codec::Cbor => cbor::encode(&serde_json::from_str(&text).map_err(|_| UNREADABLE)?),
        };
        self.to_chrome.send(bytes).map_err(|_| crate::cdp::NEVER_REACHED)
    }

    fn new_client(&mut self, id: u64, out: Out) {
        let codec = self.chrome;
        let contexts = HashSet::new();
        self.clients.insert(id, Client { out, codec, root: None, queued: Vec::new(), contexts, holds: false });
        self.idle_since = None;
        self.close_now = false;
        self.send_chrome(Pending::Root(id), "Target.attachToBrowserTarget", "{}", None);
    }

    /// A request whose frame to the browser positively never completed
    /// (failed or never-attempted write): it never ran, so say so - the
    /// session relaunches the browser and runs it. Anything answered or
    /// possibly written stays merely unanswered.
    fn never_reached(&mut self, global: u64) {
        if let Some(Pending::Client { client, id, .. }) = self.pending.remove(&global) {
            if let Some(c) = self.clients.get(&client) {
                c.send(refusal(id, crate::cdp::NEVER_REACHED));
            }
        }
    }

    fn on_client(&mut self, cid: u64, text: String) {
        let Some(client) = self.clients.get_mut(&cid) else { return };
        let Some(root) = client.root.clone() else {
            // A dead browser makes no session for it: what it asks would
            // wait until this process ends.
            if self.chrome_dead.load(Ordering::SeqCst) {
                client.refuse_unsent(&text);
            } else {
                client.queued.push(text);
            }
            return;
        };
        // A command the router only passes on: renumbered, and sent on the
        // client's own session when it names none.
        let sh = shape(&text);
        if let (Some((id, end)), Some(method)) = (sh.id, sh.method) {
            if !SPECIAL.contains(&method) {
                let addressed = match sh.session {
                    None => true,
                    Some((s, _)) => self.owners.get(s) == Some(&cid),
                };
                if !addressed {
                    client.send(refusal(id, crate::cdp::SESSION_GONE));
                    return;
                }
                let global = self.next_id;
                self.next_id += 1;
                let mut out = with_id(&text, end, global);
                if sh.session.is_none() {
                    out.pop();
                    out.push_str(",\"sessionId\":");
                    out.push_str(&quoted(&root));
                    out.push('}');
                }
                if let Err(why) = self.write_chrome(out) {
                    // The writer to the browser is gone: the request never
                    // left the host, so it positively did not run. Say so -
                    // the session relaunches the browser and runs it.
                    if let Some(client) = self.clients.get(&cid) {
                        client.send(refusal(id, why));
                    }
                } else {
                    self.pending.insert(global, Pending::Client { client: cid, id, kind: Kind::Plain });
                }
                return;
            }
        }
        let Ok(message) = serde_json::from_str::<Envelope>(&text) else { return };
        let (Some(id), Some(method)) = (message.id, message.method.as_deref()) else { return };
        let session = match message.session_id.as_deref() {
            None => root.as_str(),
            Some(s) if self.owners.get(s) == Some(&cid) => s,
            Some(_) => {
                client.send(refusal(id, crate::cdp::SESSION_GONE));
                return;
            }
        };
        if method == CLOSE_IF_UNUSED {
            // Closed as soon as this client is gone, if no other uses the
            // browser; with others, it keeps its grace period after them.
            let others = self.clients.len().saturating_sub(1);
            if others == 0 {
                self.close_now = true;
            }
            let result = RawValue::from_string(format!("{{\"others\":{others}}}")).ok();
            if let Some(client) = self.clients.get(&cid) {
                client.send(answer(id, result.as_deref(), None, None));
            }
            return;
        }
        if matches!(method, "Browser.close" | "Browser.crash" | "Browser.crashGpuProcess") {
            client.send(refusal(id, NOT_CLOSED));
            return;
        }
        let plain = Pending::Client { client: cid, id, kind: Kind::Plain };
        if method == HOLD_NEW_TABS {
            // Asked for once, on the host's own connection: were it each
            // client's, a tab would go on only when every one of them had
            // said so, and one that hangs would hold the others' tabs.
            //
            // And never taken back: Chrome lets a held tab go only at
            // [`GO_ON`], not when the hold ends. One that opens in that
            // moment would stay held for good, with the page that opened it.
            client.holds = true;
            if !std::mem::replace(&mut self.holding, true) {
                self.send_chrome(plain, "Target.setAutoAttach", HOLD, None);
            } else if let Some(client) = self.clients.get(&cid) {
                client.send(answer(id, None, None, None));
            }
            return;
        }
        if method == "Target.detachFromTarget" {
            let lent = fields(message.params).and_then(|f| f.session_id).filter(|s| self.lent.contains(s.as_ref()));
            if let Some(lent) = lent.filter(|s| self.owners.get(s.as_ref()) == Some(&cid)) {
                let params = format!("{{\"sessionId\":{}}}", quoted(&lent));
                self.send_chrome(plain, method, &params, None);
                return;
            }
        }
        let kind = match method {
            "Target.attachToTarget" | "Target.attachToBrowserTarget" => Kind::Attach,
            "Target.createBrowserContext" => Kind::CreateContext,
            "Target.disposeBrowserContext" => {
                if let Some(context) = fields(message.params).and_then(|f| f.context) {
                    client.contexts.remove(context.as_ref());
                }
                Kind::Plain
            }
            _ => Kind::Plain,
        };
        let params = message.params.map_or("{}", RawValue::get);
        let session = session.to_string();
        self.send_chrome(Pending::Client { client: cid, id, kind }, method, params, Some(&session));
    }

    /// The form client `cid` writes in, as its first byte said.
    fn client_codec(&mut self, cid: u64, codec: Codec) {
        if let Some(client) = self.clients.get_mut(&cid) {
            client.codec = codec;
        }
    }

    /// A client's CBOR message: a plain command to a CBOR browser goes as
    /// written, renumbered; anything else is routed in its JSON form.
    fn on_client_cbor(&mut self, cid: u64, bytes: &[u8]) {
        if self.chrome == Codec::Cbor && self.passed_on_cbor(cid, bytes) {
            return;
        }
        if let Ok(value) = cbor::to_value(bytes) {
            self.on_client(cid, value.to_string());
        }
    }

    /// [`Router::on_client`]'s pass-on path for a CBOR command to a CBOR
    /// browser: its top-level entries read in place, the others copied as
    /// written, the client's root session added when it names none. False
    /// for a message that path doesn't take.
    fn passed_on_cbor(&mut self, cid: u64, bytes: &[u8]) -> bool {
        let Some(client) = self.clients.get(&cid) else { return true };
        let Some(root) = client.root.as_deref() else { return false };
        let Some(entries) = cbor::entries(bytes) else { return false };
        let value = |key| entries.iter().find(|e| e.key == key).map(|e| &bytes[e.value.clone()]);
        let id = value("id").and_then(|v| cbor::from_slice::<u64>(v).ok());
        let method = value("method").and_then(cbor::str_of);
        let (Some(id), Some(method)) = (id, method) else { return false };
        if SPECIAL.contains(&method.as_ref()) {
            return false;
        }
        let session = match value("sessionId") {
            None => None,
            Some(v) => match cbor::str_of(v) {
                Some(s) => Some(s),
                None => return false,
            },
        };
        if session.as_deref().is_some_and(|s| self.owners.get(s) != Some(&cid)) {
            client.send(refusal(id, crate::cdp::SESSION_GONE));
            return true;
        }
        let global = self.next_id;
        self.next_id += 1;
        let mut body = cbor::entry("id", &global.into());
        for e in entries.iter().filter(|e| e.key != "id") {
            body.extend_from_slice(&bytes[e.entry.clone()]);
        }
        if session.is_none() {
            body.extend(cbor::entry("sessionId", &root.into()));
        }
        let Some(start) = cbor::map_start(body.len()) else { return false };
        let message = [&start[..], &body, &[cbor::MAP_END]].concat();
        if self.chrome_dead.load(Ordering::SeqCst) || self.to_chrome.send(message).is_err() {
            // The writer to the browser is gone: the request never left
            // the host, so it positively did not run.
            client.send(refusal(id, crate::cdp::NEVER_REACHED));
        } else {
            self.pending.insert(global, Pending::Client { client: cid, id, kind: Kind::Plain });
        }
        true
    }

    /// A message from a CBOR browser. A plain command's answer and an event
    /// on a client's session go on as the browser wrote them (to a CBOR
    /// client without a copy), renumbered and without the client's root
    /// session; anything else is routed in its JSON form.
    fn on_chrome_cbor(&mut self, bytes: &[u8]) {
        if let Some(entries) = cbor::entries(bytes) {
            let find = |key| entries.iter().position(|e| e.key == key);
            let value = |at: usize| &bytes[entries[at].value.clone()];
            let session = find("sessionId").and_then(|at| Some((at, cbor::str_of(value(at))?)));
            if let Some(at) = find("id") {
                let global = cbor::from_slice::<u64>(value(at)).ok();
                if let Some(global) =
                    global.filter(|g| matches!(self.pending.get(g), Some(Pending::Client { kind: Kind::Plain, .. })))
                {
                    let Some(Pending::Client { client: cid, id, .. }) = self.pending.remove(&global) else { return };
                    let Some(client) = self.clients.get(&cid) else { return };
                    let root = session.as_ref().filter(|(_, s)| client.root.as_deref() == Some(s.as_ref()));
                    send_entries(client, bytes, &entries, &[Some(at), root.map(|(at, _)| *at)], Some(id));
                    return;
                }
            } else if let (Some(method), Some((at, session))) = (find("method"), &session) {
                let method = cbor::str_of(value(method));
                if method
                    .is_some_and(|m| !matches!(m.as_ref(), "Target.attachedToTarget" | "Target.detachedFromTarget"))
                {
                    let Some(&cid) = self.owners.get(session.as_ref()) else { return };
                    if let Some(client) = self.clients.get(&cid) {
                        if client.root.as_deref() == Some(session.as_ref()) {
                            send_entries(client, bytes, &entries, &[Some(*at)], None);
                        } else {
                            client.send_cbor(&[bytes]);
                        }
                    }
                    return;
                }
            }
        }
        if let Ok(value) = cbor::to_value(bytes) {
            self.on_chrome(&value.to_string());
        }
    }

    fn on_chrome(&mut self, text: &str) {
        // An answer to a plain command, or an event the router does not
        // read: passed on with string edits.
        let sh = shape(text);
        if let Some((global, end)) = sh.id {
            if let Some(Pending::Client { kind: Kind::Plain, .. }) = self.pending.get(&global) {
                let Some(Pending::Client { client: cid, id, .. }) = self.pending.remove(&global) else { return };
                let Some(client) = self.clients.get(&cid) else { return };
                let out = match sh.session {
                    Some((s, at)) if client.root.as_deref() == Some(s) => with_id(&without_session(text, at), end, id),
                    _ => with_id(text, end, id),
                };
                client.send(out);
                return;
            }
        } else if let (Some(method), Some((session, at))) = (sh.method, sh.session) {
            if !matches!(method, "Target.attachedToTarget" | "Target.detachedFromTarget") {
                let Some(&cid) = self.owners.get(session) else { return };
                if let Some(client) = self.clients.get(&cid) {
                    let root = client.root.as_deref() == Some(session);
                    client.send(if root { without_session(text, at) } else { text.to_string() });
                }
                return;
            }
        }
        let Ok(message) = serde_json::from_str::<Envelope>(text) else { return };
        if let Some(id) = message.id {
            match self.pending.remove(&id) {
                Some(Pending::Client { client: cid, id, kind }) => {
                    let Some(client) = self.clients.get_mut(&cid) else { return };
                    if message.error.is_none() {
                        let named = fields(message.result);
                        match (kind, named) {
                            (Kind::Attach, Some(Fields { session_id: Some(s), .. })) => {
                                self.owners.insert(s.into_owned(), cid);
                            }
                            (Kind::CreateContext, Some(Fields { context: Some(c), .. })) => {
                                client.contexts.insert(c.into_owned());
                            }
                            _ => {}
                        }
                    }
                    let session = message.session_id.as_deref().filter(|s| client.root.as_deref() != Some(*s));
                    client.send(answer(id, message.result, message.error, session));
                }
                Some(Pending::Root(cid)) => {
                    let root = fields(message.result).and_then(|f| f.session_id).map(Cow::into_owned);
                    match (self.clients.get_mut(&cid), root) {
                        (Some(client), Some(root)) => {
                            self.owners.insert(root.clone(), cid);
                            client.root = Some(root);
                            for queued in std::mem::take(&mut client.queued) {
                                self.on_client(cid, queued);
                            }
                        }
                        // The client left before its session was made.
                        (None, Some(root)) => {
                            let params = format!("{{\"sessionId\":{}}}", quoted(&root));
                            self.send_chrome(Pending::Host, "Target.detachFromTarget", &params, None);
                        }
                        // The browser refused: the client's connection ends.
                        (Some(_), None) => {
                            eprintln!("navigera: the browser refused a session: {text}");
                            self.clients.remove(&cid);
                        }
                        (None, None) => {}
                    }
                }
                Some(Pending::Host) | None => {}
            }
            return;
        }
        let Some(method) = message.method.as_deref() else { return };
        let Some(session) = message.session_id.as_deref() else {
            self.on_own_event(method, message.params);
            return;
        };
        let Some(&cid) = self.owners.get(session) else { return };
        let child = fields(message.params).and_then(|f| f.session_id);
        // A session opened beneath a client's (auto-attach: frames,
        // workers) is that client's.
        if method == "Target.attachedToTarget" {
            if let Some(child) = &child {
                self.owners.insert(child.to_string(), cid);
            }
        }
        if let Some(client) = self.clients.get(&cid) {
            let session = Some(session).filter(|s| client.root.as_deref() != Some(*s));
            client.send(event(method, message.params, session));
        }
        if method == "Target.detachedFromTarget" {
            if let Some(child) = &child {
                self.owners.remove(child.as_ref());
            }
        }
    }

    /// An event on the host's own connection. It concerns a client when it is
    /// about a tab that one of its pages opened and the browser holds.
    fn on_own_event(&mut self, method: &str, params: Option<&RawValue>) {
        let Some(about) = params.and_then(|p| serde_json::from_str::<Attached>(p.get()).ok()) else { return };
        let session = about.session_id;
        if method == "Target.detachedFromTarget" && self.lent.remove(session.as_ref()) {
            let owner = self.owners.remove(session.as_ref());
            if let Some(client) = owner.and_then(|cid| self.clients.get(&cid)) {
                client.send(event(method, params, None));
            }
        }
        // The host attaches to no page itself: only a client's own session is
        // opened here, to the browser.
        let page = about.target.filter(|t| method == "Target.attachedToTarget" && t.kind == "page");
        let Some(page) = page else { return };
        let opened = page.opener_id.and(page.context).filter(|_| about.waiting);
        let whose = opened
            .and_then(|context| self.clients.iter().find(|(_, c)| c.holds && c.contexts.contains(context.as_ref())));
        if let Some((&cid, client)) = whose {
            client.send(event(method, params, None));
            self.owners.insert(session.to_string(), cid);
            self.lent.insert(session.into_owned());
            return;
        }
        // Nobody's to dress, or one that was there before the hold.
        if about.waiting {
            self.send_chrome(Pending::Host, GO_ON, "{}", Some(&session));
        }
        let params = format!("{{\"sessionId\":{}}}", quoted(&session));
        self.send_chrome(Pending::Host, "Target.detachFromTarget", &params, None);
    }

    /// The browser is gone: every client's connection ends. What one still
    /// waits with has never left the host, and it is told so first.
    fn end_clients(&mut self) {
        for (_, client) in self.clients.drain() {
            client.queued.iter().for_each(|text| client.refuse_unsent(text));
            client.close();
        }
    }

    fn gone(&mut self, cid: u64) {
        let Some(client) = self.clients.remove(&cid) else { return };
        // Its contexts (and their tabs) first, then its session.
        for context in &client.contexts {
            let params = format!("{{\"browserContextId\":{}}}", quoted(context));
            self.send_chrome(Pending::Host, "Target.disposeBrowserContext", &params, None);
        }
        if let Some(root) = &client.root {
            let params = format!("{{\"sessionId\":{}}}", quoted(root));
            self.send_chrome(Pending::Host, "Target.detachFromTarget", &params, None);
        }
        self.owners.retain(|_, owner| *owner != cid);
        self.lent.retain(|session| self.owners.contains_key(session));
        if self.clients.is_empty() {
            self.idle_since = Some(Instant::now());
        }
    }
}

/// The host: launch the browser, serve sessions until it has been unused
/// for the grace period or dies. `config.session` is the socket path;
/// `listed` as in [`Spec`].
pub fn serve_host(config: &SessionConfig, listed: bool) -> ExitCode {
    let Some(socket) = config.session.as_deref().map(PathBuf::from) else {
        eprintln!("navigera: browser-host needs --session <socket path>");
        return ExitCode::from(2);
    };
    crate::browser::set_natural(config.natural);
    let grace = std::env::var("NAVIGERA_SHARED_GRACE_S")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map_or(Duration::from_secs(DEFAULT_GRACE_S), Duration::from_secs);
    let (runtime, browser) = match crate::browser::launch_host(!config.headed, listed, config.chromium.as_deref()) {
        Ok(launched) => launched,
        Err(e) => {
            eprintln!("navigera: browser launch failed: {e:#}");
            return ExitCode::from(1);
        }
    };
    let browser = Arc::new(browser);
    let to_chrome = match browser.raw_writer() {
        Ok(writer) => writer,
        Err(e) => {
            eprintln!("navigera: {e:#}");
            browser.close();
            return ExitCode::from(1);
        }
    };
    let listener = match Listener::bind(&socket) {
        Ok(listener) => listener,
        Err(e) => {
            eprintln!("navigera: bind {}: {e}", socket.display());
            browser.close();
            return ExitCode::from(1);
        }
    };
    eprintln!(
        "navigera: shared browser on {} ({}); closes {} s after its last session",
        socket.display(),
        browser.ws_url(),
        grace.as_secs()
    );
    // For `sessions`: whose memory the shared browser is.
    let pid_file = socket.with_extension("pid");
    let pid_text = format!("{}\n", std::process::id());
    let _ = std::fs::write(&pid_file, &pid_text);
    // Whether a session can still reach this host.
    let reachable: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(crate::session::still_ours(&socket));

    // Death shows on the process long before the pipe reads end (the
    // browser's children hold its write end open), so watch both: a
    // command refused before its write positively never ran.
    let chrome_dead = Arc::new(AtomicBool::new(false));
    // This host's socket and pid files go exactly once, on the one path
    // every way out takes: at the death (so a session that relaunches or
    // starts finds no host here and starts a new one, instead of joining
    // this one, which refuses everything until it exits), at an idle exit,
    // or at the end. The flag is set before anything is removed, so nothing
    // here runs again later, when the paths can be a new host's. The pid
    // file goes first: once the socket is gone a new host can bind and
    // write its own, and this host touches neither path again. Each goes
    // only while it is still this host's: once the directory was removed
    // and made again, a new host's files can be at both paths.
    let on_death: Arc<dyn Fn() + Send + Sync> = {
        let chrome_dead = Arc::clone(&chrome_dead);
        let reachable = Arc::clone(&reachable);
        let (pid_file, socket) = (pid_file.clone(), socket.clone());
        Arc::new(move || {
            if !chrome_dead.swap(true, Ordering::SeqCst) {
                if std::fs::read_to_string(&pid_file).is_ok_and(|text| text == pid_text) {
                    let _ = std::fs::remove_file(&pid_file);
                }
                if reachable() {
                    let _ = std::fs::remove_file(&socket);
                }
            }
        })
    };
    browser.closed_watch().on_close({
        let on_death = Arc::clone(&on_death);
        move || on_death()
    });
    {
        let on_death = Arc::clone(&on_death);
        let browser = Arc::clone(&browser);
        std::thread::spawn(move || loop {
            if browser.is_closed() || browser.exit_status().is_some() {
                on_death();
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        });
    }
    let chrome = browser.closed_watch().codec();
    let router = Arc::new(Mutex::new(Router {
        to_chrome,
        chrome,
        chrome_dead: Arc::clone(&chrome_dead),
        // Chrome takes ids that fit an int32; the launch used a few low ones.
        next_id: 1 << 30,
        clients: HashMap::new(),
        pending: HashMap::new(),
        owners: HashMap::new(),
        lent: HashSet::new(),
        holding: false,
        idle_since: Some(Instant::now()),
        close_now: false,
    }));
    // The browser's messages are routed on the task that reads them: no
    // hop to another thread on the way to the client's socket.
    {
        let router = Arc::clone(&router);
        browser.take_raw(Box::new(move |frame| {
            let Ok(mut router) = router.lock() else { return };
            match frame {
                Frame::Json(text) => router.on_chrome(text),
                Frame::Cbor(bytes) => router.on_chrome_cbor(bytes),
            }
        }));
    }
    // A frame whose write to the browser failed never completed (NUL
    // framing), and what was still queued behind it was never written:
    // refuse those requests as never-reached, so the session relaunches
    // and runs them instead of reporting them in flight.
    browser.closed_watch().on_write_failed({
        let router = Arc::clone(&router);
        move |failed, unsent| {
            if let Ok(mut router) = router.lock() {
                for bytes in std::iter::once(failed).chain(unsent) {
                    let global = match chrome {
                        Codec::Cbor => cbor::id_of(&bytes),
                        Codec::Json => std::str::from_utf8(&bytes).ok().and_then(routed_id),
                    };
                    if let Some(global) = global {
                        router.never_reached(global);
                    }
                }
            }
        }
    });
    // The browser-level session the launch opened watches every target;
    // nothing reads that here.
    if let Ok(mut r) = router.lock() {
        r.send_chrome(Pending::Host, "Target.setDiscoverTargets", "{\"discover\":false}", None);
    }
    {
        let router = Arc::clone(&router);
        std::thread::spawn(move || {
            let mut next = 1u64;
            loop {
                let Ok(stream) = listener.accept() else { continue };
                serve_client(next, stream, &router);
                next += 1;
            }
        });
    }
    let lock_path = socket.with_extension("lock");
    let why = loop {
        std::thread::sleep(Duration::from_millis(250));
        // chrome_dead, not only is_closed: the browser's children hold the
        // pipe's write end open, so the reads can outlive the process
        // indefinitely. Staying up would keep refusing every session's
        // request as never-reached and rejoining sessions to a dead
        // browser; with the host gone, the session's recovery launches a
        // fresh one.
        if browser.is_closed() || chrome_dead.load(Ordering::SeqCst) {
            break format!("the browser exited ({})", browser.death_report());
        }
        let Ok(r) = router.lock() else { break "the router failed".to_string() };
        // No session can reach this host again: nothing to keep the browser
        // for, through the grace period or after it (the lock below is gone
        // with the directory, or is a new host's).
        if r.clients.is_empty() && !reachable() {
            break format!("{} was removed: no session can reach this host", socket.display());
        }
        let wait = if r.close_now { Duration::ZERO } else { grace };
        if !r.idle_since.is_some_and(|since| since.elapsed() >= wait) {
            continue;
        }
        // A session joining holds the lock from its connect until its
        // context exists: not now, then. Holding the router, no client can
        // arrive while this decides.
        let Ok(lock) = lock_file(&lock_path) else { continue };
        if lock.try_lock().is_err() {
            continue;
        }
        if r.clients.is_empty() {
            // Gone before the lock is let go: the next session to take it
            // starts a new host.
            on_death();
            break format!("no session for {} s", grace.as_secs());
        }
    };
    // Removed now unless a death or the idle exit already did (then a new
    // host may own these paths): either way, never again after this.
    on_death();
    if let Ok(mut r) = router.lock() {
        r.end_clients();
    }
    browser.close();
    drop(runtime);
    eprintln!("navigera: shared browser closed: {why}");
    ExitCode::SUCCESS
}

/// Take a client: its socket is written by whoever routes to it, and a
/// thread of its own reads it and routes what it sends.
fn serve_client(id: u64, stream: Stream, router: &Arc<Mutex<Router>>) {
    let Ok(read_half) = stream.try_clone() else { return };
    if let Ok(mut r) = router.lock() {
        r.new_client(id, Out::Socket(Socket::new(stream)));
    }
    let router = Arc::clone(router);
    std::thread::spawn(move || {
        let mut reader = BufReader::with_capacity(256 * 1024, read_half);
        let mut buf = Vec::with_capacity(4096);
        // A session writes CBOR where the host's browser does; a client
        // that only asks the host something (`close_if_unused`) writes JSON.
        let codec = match reader.fill_buf() {
            Ok([first, ..]) if *first == ENVELOPE_FIRST => Codec::Cbor,
            _ => Codec::Json,
        };
        if let Ok(mut r) = router.lock() {
            r.client_codec(id, codec);
        }
        loop {
            let read = match codec {
                Codec::Json => read_message(&mut reader, &mut buf, WS_MESSAGE_MAX),
                Codec::Cbor => read_enveloped(&mut reader, &mut buf, WS_MESSAGE_MAX),
            };
            match read {
                Ok(false) => break,
                Err(e) => {
                    if e.kind() == std::io::ErrorKind::InvalidData {
                        eprintln!("navigera: client {id}: {e}");
                    }
                    break;
                }
                Ok(true) if codec == Codec::Cbor => {
                    let Ok(mut r) = router.lock() else { return };
                    r.on_client_cbor(id, &buf);
                }
                Ok(true) => {
                    let Ok(text) = String::from_utf8(std::mem::take(&mut buf)) else { continue };
                    let Ok(mut r) = router.lock() else { return };
                    r.on_client(id, text);
                }
            }
        }
        if let Ok(mut r) = router.lock() {
            r.gone(id);
        }
    });
}

/// Read one NUL-terminated message into `buf` (without its NUL; the last
/// one may end with the stream instead). `Ok(false)` at the end of the
/// stream; a message over `max` bytes is an `InvalidData` error, read no
/// further than one byte past the bound, as a WebSocket bounds one.
fn read_message(reader: &mut impl BufRead, buf: &mut Vec<u8>, max: usize) -> std::io::Result<bool> {
    buf.clear();
    if std::io::Read::take(&mut *reader, max as u64 + 1).read_until(0, buf)? == 0 {
        return Ok(false);
    }
    if buf.last() == Some(&0) {
        buf.pop();
    } else if buf.len() > max {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("a message over the {} MiB the shared browser's host reads; the connection is closed", max >> 20),
        ));
    }
    Ok(true)
}

/// The first byte of a CBOR message (its envelope's).
const ENVELOPE_FIRST: u8 = 0xd8;

/// Read one CBOR message (an envelope, header included) into `buf`.
/// `Ok(false)` at the end of the stream between messages; one longer than
/// `max` bytes is an `InvalidData` error, read no further than its header.
fn read_enveloped(reader: &mut impl BufRead, buf: &mut Vec<u8>, max: usize) -> std::io::Result<bool> {
    use std::io::Read;
    buf.clear();
    if reader.fill_buf()?.is_empty() {
        return Ok(false);
    }
    let mut header = [0u8; 7];
    reader.read_exact(&mut header)?;
    let invalid = |why: String| std::io::Error::new(std::io::ErrorKind::InvalidData, why);
    let len = cbor::frame_len(&header).map_err(|e| invalid(e.to_string()))?.unwrap_or(0);
    if len > max {
        return Err(invalid(format!(
            "a message over the {} MiB the shared browser's host reads; the connection is closed",
            max >> 20
        )));
    }
    buf.reserve_exact(len);
    buf.extend_from_slice(&header);
    reader.take((len - header.len()) as u64).read_to_end(buf)?;
    if buf.len() < len {
        return Err(std::io::ErrorKind::UnexpectedEof.into());
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_keep_their_payload_and_take_the_new_envelope() {
        let raw: Box<RawValue> = RawValue::from_string("{\"a\":[1,2,{\"b\":\"\\u00e9\"}]}".into()).unwrap();
        assert_eq!(
            command(7, "Page.navigate", raw.get(), Some("S1")),
            "{\"id\":7,\"method\":\"Page.navigate\",\"params\":{\"a\":[1,2,{\"b\":\"\\u00e9\"}]},\"sessionId\":\"S1\"}"
        );
        assert_eq!(answer(3, Some(&raw), None, None), "{\"id\":3,\"result\":{\"a\":[1,2,{\"b\":\"\\u00e9\"}]}}");
        let err: Box<RawValue> = RawValue::from_string("{\"code\":-32000}".into()).unwrap();
        assert_eq!(
            answer(3, None, Some(&err), Some("S")),
            "{\"id\":3,\"error\":{\"code\":-32000},\"sessionId\":\"S\"}"
        );
        assert_eq!(event("Page.loadEventFired", None, None), "{\"method\":\"Page.loadEventFired\",\"params\":{}}");
        let refused: serde_json::Value = serde_json::from_str(&refusal(9, NOT_CLOSED)).unwrap();
        assert_eq!(refused["id"], 9);
        assert_eq!(refused["error"]["message"], NOT_CLOSED);
    }

    #[test]
    fn the_envelope_is_read_without_parsing_and_only_where_it_is_certain() {
        let sh = shape(r#"{"id":42,"result":{"nodes":[{"sessionId":"inner"}]},"sessionId":"S1"}"#);
        assert_eq!(sh.id, Some((42, 8)));
        assert_eq!(sh.session.map(|s| s.0), Some("S1"));
        // A nested sessionId at the end is not the message's.
        let sh = shape(r#"{"id":7,"result":{"sessionId":"inner"}}"#);
        assert_eq!((sh.id.map(|i| i.0), sh.session), (Some(7), None));
        // Quotes inside strings are escaped, so they can't fake the suffix.
        let sh = shape(r#"{"id":3,"result":{},"note":"a,\"sessionId\":\"x"}"#);
        assert!(sh.id.is_some());
        assert_eq!(sh.session, None);
        let sh = shape(r#"{"method":"Page.loadEventFired","params":{"t":1},"sessionId":"P"}"#);
        assert_eq!((sh.id, sh.method, sh.session.map(|s| s.0)), (None, Some("Page.loadEventFired"), Some("P")));
        let sh = shape(r#"{"id":9,"method":"Runtime.evaluate","params":{"expression":"1"}}"#);
        assert_eq!((sh.id.map(|i| i.0), sh.method, sh.session), (Some(9), Some("Runtime.evaluate"), None));
        // Not in the shape: the router parses it.
        assert_eq!(shape(r#"{"result":{},"id":1}"#), Shape { id: None, method: None, session: None });
        // The edits.
        let text = r#"{"id":42,"result":{"x":1},"sessionId":"S1"}"#;
        let sh = shape(text);
        let (end, at) = (sh.id.unwrap().1, sh.session.unwrap().1);
        assert_eq!(with_id(&without_session(text, at), end, 5), r#"{"id":5,"result":{"x":1}}"#);
        assert_eq!(with_id(text, end, 5), r#"{"id":5,"result":{"x":1},"sessionId":"S1"}"#);
    }

    /// The router's string edits give what a parse and rewrite gave:
    /// the client's own id back, its root session stripped, a command
    /// with no session sent on the root.
    #[test]
    fn passed_on_messages_come_out_as_before() {
        let (mut r, mut chrome) = router();
        let (a_out, a) = mpsc::channel();
        r.new_client(1, Out::Channel(a_out));
        let attach = json(chrome.try_recv().unwrap());
        r.on_chrome(&format!(r#"{{"id":{},"result":{{"sessionId":"RA"}}}}"#, attach["id"]));
        r.on_client(1, r#"{"id":11,"method":"Target.getTargets","params":{}}"#.into());
        let sent = json(chrome.try_recv().unwrap());
        assert_eq!((sent["method"].as_str(), sent["sessionId"].as_str()), (Some("Target.getTargets"), Some("RA")));
        r.on_chrome(&format!(r#"{{"id":{},"result":{{"targetInfos":[]}},"sessionId":"RA"}}"#, sent["id"]));
        assert_eq!(received(&a), vec![json(r#"{"id":11,"result":{"targetInfos":[]}}"#)]);
        // A tab session's command keeps its session both ways.
        r.owners.insert("PA".into(), 1);
        r.on_client(1, r#"{"id":12,"method":"Runtime.evaluate","params":{"expression":"1"},"sessionId":"PA"}"#.into());
        let sent = json(chrome.try_recv().unwrap());
        assert_eq!(sent["sessionId"], "PA");
        r.on_chrome(&format!(r#"{{"id":{},"result":{{"result":{{"value":1}}}},"sessionId":"PA"}}"#, sent["id"]));
        assert_eq!(received(&a), vec![json(r#"{"id":12,"result":{"result":{"value":1}},"sessionId":"PA"}"#)]);
    }

    #[test]
    fn the_launch_key_follows_what_makes_browsers_differ() {
        let spec = |exe: &str, headless, natural| Spec { exe: exe.into(), headless, natural, listed: false };
        let a = spec("/usr/bin/chrome", true, false).key();
        assert_eq!(a, spec("/usr/bin/chrome", true, false).key());
        assert_ne!(a, spec("/usr/bin/chrome", false, false).key());
        assert_ne!(a, spec("/usr/bin/chrome", true, true).key());
        assert_ne!(a, spec("/opt/chrome", true, false).key());
        assert_ne!(a, Spec { listed: true, ..spec("/usr/bin/chrome", true, false) }.key());
        assert_eq!(a.len(), 16);
    }

    #[test]
    #[cfg(all(unix, not(target_os = "macos")))]
    fn a_browser_is_shared_by_sessions_with_the_same_surroundings() {
        let of = |headless, set: &[(&str, &str)]| {
            surroundings(headless, &|name| set.iter().find(|(n, _)| *n == name).map(|(_, value)| value.to_string()))
        };
        let plain = of(true, &[]);
        for same in [
            &[("LANG", "en_US.UTF-8")][..],
            &[("LC_ALL", "C.UTF-8"), ("LANG", "de_DE.UTF-8")],
            &[("LANGUAGE", "en_US:en"), ("LANG", "de_DE.UTF-8")],
            &[("LANG", "C"), ("http_proxy", " "), ("DISPLAY", ":1")],
        ] {
            assert_eq!(of(true, same), plain, "{same:?}");
        }
        for other in [
            [("TZ", "Asia/Tokyo")],
            [("LANG", "de_DE.UTF-8")],
            [("LC_ALL", "en_GB.UTF-8")],
            [("LANGUAGE", "de:en")],
            [("https_proxy", "http://p.test:3128")],
            [("HTTP_PROXY", "http://p.test:3128")],
            [("all_proxy", "socks5://p.test:1080")],
            [("no_proxy", "shop.test")],
        ] {
            assert_ne!(of(true, &other), plain, "{other:?}");
        }
        assert_ne!(of(false, &[("DISPLAY", ":1")]), of(false, &[("DISPLAY", ":0")]));
        // Chrome leaves the login out, and so does the text.
        let (ann, ben) = ([("http_proxy", "http://ann:p@ss@p.test:1")], [("http_proxy", "http://p.test:1")]);
        assert_eq!(of(true, &ann), of(true, &ben));
        assert!(!of(true, &ann).contains("ss@"));
    }

    /// A client's message is bounded as the browser's are: one of exactly
    /// the bound is read, one byte more is refused after reading only that
    /// byte, and the last message may end with the stream.
    #[test]
    fn a_client_message_over_the_bound_is_refused() {
        let mut buf = Vec::new();
        let mut r = std::io::Cursor::new(b"abc\0defghijk\0tail".to_vec());
        assert!(read_message(&mut r, &mut buf, 8).unwrap());
        assert_eq!(buf, b"abc");
        assert!(read_message(&mut r, &mut buf, 8).unwrap());
        assert_eq!(buf, b"defghijk");
        assert!(read_message(&mut r, &mut buf, 8).unwrap());
        assert_eq!(buf, b"tail");
        assert!(!read_message(&mut r, &mut buf, 8).unwrap());

        let mut r = std::io::Cursor::new(b"123456789\0".to_vec());
        let e = read_message(&mut r, &mut buf, 8).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::InvalidData);
        assert!(e.to_string().contains("the shared browser's host reads"), "{e}");
        assert_eq!(r.position(), 9, "read one byte past the bound, no further");
    }

    /// A CBOR message is bounded as a JSON one: one over the bound is
    /// refused from its header, before anything is read for it.
    #[test]
    fn a_client_cbor_message_over_the_bound_is_refused() {
        let small = cbor::encode(&serde_json::json!({ "id": 1 }));
        let big = cbor::encode(&serde_json::json!({ "id": 2, "s": "x".repeat(64) }));
        let mut buf = Vec::new();
        let mut r = std::io::BufReader::new(std::io::Cursor::new([&small[..], &small].concat()));
        assert!(read_enveloped(&mut r, &mut buf, 64).unwrap());
        assert_eq!(buf, small);
        assert!(read_enveloped(&mut r, &mut buf, 64).unwrap());
        assert!(!read_enveloped(&mut r, &mut buf, 64).unwrap());

        let mut r = std::io::Cursor::new([&big[..], &small].concat());
        let e = read_enveloped(&mut r, &mut buf, 64).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::InvalidData);
        assert!(e.to_string().contains("the shared browser's host reads"), "{e}");
        assert_eq!(r.position(), 7, "read the header, no further");
        // Cut short, or not an envelope.
        let mut r = std::io::Cursor::new(small[..small.len() - 1].to_vec());
        assert_eq!(read_enveloped(&mut r, &mut buf, 64).unwrap_err().kind(), std::io::ErrorKind::UnexpectedEof);
        let mut r = std::io::Cursor::new(b"{\"id\":1}\0".to_vec());
        assert_eq!(read_enveloped(&mut r, &mut buf, 64).unwrap_err().kind(), std::io::ErrorKind::InvalidData);
    }

    fn router() -> (Router, tokio::sync::mpsc::UnboundedReceiver<Vec<u8>>) {
        router_in(Codec::Json)
    }

    fn router_in(chrome: Codec) -> (Router, tokio::sync::mpsc::UnboundedReceiver<Vec<u8>>) {
        let (to_chrome, from_router) = tokio::sync::mpsc::unbounded_channel();
        let router = Router {
            to_chrome,
            chrome,
            chrome_dead: Arc::new(AtomicBool::new(false)),
            next_id: 100,
            clients: HashMap::new(),
            pending: HashMap::new(),
            owners: HashMap::new(),
            lent: HashSet::new(),
            holding: false,
            idle_since: None,
            close_now: false,
        };
        (router, from_router)
    }

    fn json(text: impl AsRef<[u8]>) -> serde_json::Value {
        serde_json::from_slice(text.as_ref()).unwrap()
    }

    /// The router's two sides, each in a form: messages written here as
    /// JSON text, in Chrome's form on the browser's side.
    #[derive(Debug, Clone, Copy)]
    struct Wire {
        chrome: Codec,
        client: Codec,
    }

    impl Wire {
        fn client_says(&self, r: &mut Router, cid: u64, text: &str) {
            match self.client {
                Codec::Json => r.on_client(cid, text.into()),
                Codec::Cbor => r.on_client_cbor(cid, &cbor::encode(&json(text))),
            }
        }

        fn chrome_says(&self, r: &mut Router, text: &str) {
            match self.chrome {
                Codec::Json => r.on_chrome(text),
                Codec::Cbor => r.on_chrome_cbor(&cbor::chrome_form(&json(text))),
            }
        }

        fn chrome_got(&self, rx: &mut tokio::sync::mpsc::UnboundedReceiver<Vec<u8>>) -> serde_json::Value {
            let bytes = rx.try_recv().unwrap();
            match self.chrome {
                Codec::Json => json(bytes),
                Codec::Cbor => cbor::to_value(&bytes).unwrap(),
            }
        }

        /// One message to a client, its framing checked.
        fn decode(&self, mut bytes: Vec<u8>) -> serde_json::Value {
            match self.client {
                Codec::Json => {
                    assert_eq!(bytes.pop(), Some(0));
                    json(bytes)
                }
                Codec::Cbor => {
                    assert_eq!(cbor::frame_len(&bytes).unwrap(), Some(bytes.len()));
                    cbor::to_value(&bytes).unwrap()
                }
            }
        }

        fn received(&self, rx: &mpsc::Receiver<Vec<u8>>) -> Vec<serde_json::Value> {
            rx.try_iter().map(|b| self.decode(b)).collect()
        }
    }

    fn received(rx: &mpsc::Receiver<Vec<u8>>) -> Vec<serde_json::Value> {
        rx.try_iter()
            .map(|mut b| {
                assert_eq!(b.pop(), Some(0));
                json(std::str::from_utf8(&b).unwrap())
            })
            .collect()
    }

    /// The host's end of a connection, and the client's.
    fn sockets() -> (Socket, Stream) {
        #[cfg(unix)]
        let (host, client) = Stream::pair().unwrap();
        #[cfg(windows)]
        let (host, client) = {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let client = Stream::connect(listener.local_addr().unwrap()).unwrap();
            (listener.accept().unwrap().0, client)
        };
        client.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        (Socket::new(host), client)
    }

    /// One client reads nothing: the other's messages come all the same, and
    /// its own are all there, in their order, when it goes on.
    #[test]
    fn a_client_that_hangs_holds_up_nobody_and_goes_on_where_it_was() {
        let (mut r, _to_chrome) = router();
        let [(a, hangs), (b, reads)] = [sockets(), sockets()];
        let late = Arc::clone(&a.late);
        r.new_client(1, Out::Socket(a));
        r.new_client(2, Out::Socket(b));
        r.on_chrome(r#"{"id":100,"result":{"sessionId":"one"}}"#);
        r.on_chrome(r#"{"id":101,"result":{"sessionId":"two"}}"#);
        let event = |session: &str, n: usize| {
            let text = "x".repeat(1000);
            format!(r#"{{"method":"Log.entryAdded","params":{{"n":{n},"text":"{text}"}},"sessionId":"{session}"}}"#)
        };
        let next = |reader: &mut BufReader<Stream>| {
            let mut message = Vec::new();
            reader.read_until(0, &mut message).unwrap();
            message.pop();
            json(message)["params"]["n"].as_u64().unwrap() as usize
        };
        let (mut hangs, mut reads) = (BufReader::new(hangs), BufReader::new(reads));
        let started = Instant::now();
        // More than any system's sockets hold.
        for n in 0..8000 {
            r.on_chrome(&event("one", n));
        }
        r.on_chrome(&event("two", 7));
        assert_eq!(next(&mut reads), 7);
        assert!(started.elapsed() < Duration::from_secs(3), "{:?}", started.elapsed());
        assert!(late.lock().unwrap().writing);
        for n in 0..8000 {
            assert_eq!(next(&mut hangs), n);
        }
        // Nothing waits any more: it is written to at once again.
        while late.lock().unwrap().writing {
            assert!(started.elapsed() < Duration::from_secs(20));
            std::thread::yield_now();
        }
        r.on_chrome(&event("one", 8000));
        assert_eq!(next(&mut hangs), 8000);
        assert!(!late.lock().unwrap().writing);
    }

    /// What waits for a client has a bound: past it, its connection ends.
    #[test]
    fn a_client_that_hangs_for_good_loses_its_connection() {
        let (socket, mut hangs) = sockets();
        let part = vec![b'x'; 1024 * 1024];
        let taken = (0..200).take_while(|_| socket.write(&[&part]).is_ok()).count();
        // As much again when the thread took all that waited just before.
        let bound = LATE_MAX / part.len();
        assert!((bound..2 * bound + 20).contains(&taken), "{taken}");
        let late = Arc::downgrade(&socket.late);
        Client {
            out: Out::Socket(socket),
            codec: Codec::Json,
            root: None,
            queued: Vec::new(),
            contexts: HashSet::new(),
            holds: false,
        }
        .write(&[&part]);
        // It ends, after what was in the socket, and nothing is kept.
        std::io::copy(&mut hangs, &mut std::io::sink()).ok();
        let started = Instant::now();
        while late.strong_count() > 0 {
            assert!(started.elapsed() < Duration::from_secs(20));
            std::thread::yield_now();
        }
    }

    /// The tabs a client's pages open are held once it asks: the host asks
    /// the browser one time, on its own connection. Each client is handed its
    /// own, and only when it asked; any other tab goes on at once.
    #[test]
    fn a_held_tab_goes_to_the_client_it_belongs_to() {
        for chrome in [Codec::Json, Codec::Cbor] {
            for client in [Codec::Json, Codec::Cbor] {
                hands_held_tabs_over(Wire { chrome, client });
            }
        }
    }

    fn hands_held_tabs_over(w: Wire) {
        let (mut r, mut chrome) = router_in(w.chrome);
        let clients = [1, 2, 3].map(|cid| {
            let (out, got) = mpsc::channel();
            r.new_client(cid, Out::Channel(out));
            r.client_codec(cid, w.client);
            let root = w.chrome_got(&mut chrome);
            w.chrome_says(&mut r, &format!(r#"{{"id":{},"result":{{"sessionId":"R{cid}"}}}}"#, root["id"]));
            r.clients.get_mut(&cid).unwrap().contexts.insert(format!("C{cid}"));
            got
        });
        let attached = |session: &str, about: &str, waits: bool| {
            format!(
                r#"{{"method":"Target.attachedToTarget","params":{{"sessionId":"{session}","targetInfo":{{"targetId":"T{session}",{about}}},"waitingForDebugger":{waits}}}}}"#
            )
        };
        let sent = |chrome: &mut _| -> Vec<(String, serde_json::Value, serde_json::Value)> {
            let mut all = Vec::new();
            for m in std::iter::from_fn(|| {
                (!tokio::sync::mpsc::UnboundedReceiver::is_empty(chrome)).then(|| w.chrome_got(chrome))
            }) {
                all.push((
                    m["method"].as_str().unwrap().into(),
                    m["sessionId"].clone(),
                    m["params"]["sessionId"].clone(),
                ));
            }
            all
        };
        let (none, hold) = (serde_json::Value::Null, r#"{"id":7,"method":"Navigera.holdNewTabs","params":{}}"#);
        // The first asks the browser, on the host's connection, and hears
        // when it holds; the second is told at once.
        w.client_says(&mut r, 1, hold);
        let asked = w.chrome_got(&mut chrome);
        assert_eq!((&asked["method"], &asked["sessionId"]), (&"Target.setAutoAttach".into(), &none));
        assert_eq!(asked["params"], json(HOLD));
        assert!(w.received(&clients[0]).is_empty());
        w.chrome_says(&mut r, &format!(r#"{{"id":{},"result":{{}}}}"#, asked["id"]));
        w.client_says(&mut r, 2, hold);
        assert!(chrome.is_empty());
        for got in &clients[..2] {
            assert_eq!(w.received(got), [json(r#"{"id":7,"result":{}}"#)]);
        }
        // Its own tab, which one of its pages opened.
        let mine = attached("S1", r#""type":"page","browserContextId":"C1","openerId":"O""#, true);
        w.chrome_says(&mut r, &mine);
        assert_eq!(w.received(&clients[0]), [json(&mine)]);
        assert!(chrome.is_empty());
        // Not one that nobody asked to hold, that no page opened, or that
        // was there before the hold; nor a session of the browser's.
        for (session, about, waits) in [
            ("S3", r#""type":"page","browserContextId":"C3","openerId":"O""#, true),
            ("S4", r#""type":"page","browserContextId":"C1""#, true),
            ("S5", r#""type":"page","browserContextId":"C1","openerId":"O""#, false),
        ] {
            w.chrome_says(&mut r, &attached(session, about, waits));
            let mut left = vec![("Target.detachFromTarget".to_string(), none.clone(), session.into())];
            if waits {
                left.insert(0, (GO_ON.to_string(), session.into(), none.clone()));
            }
            assert_eq!(sent(&mut chrome), left, "{session}");
        }
        w.chrome_says(&mut r, &attached("R9", r#""type":"browser""#, false));
        assert!(chrome.is_empty());
        assert!(clients.iter().all(|got| w.received(got).is_empty()));
        // The session is that client's: only it can use it and give it up,
        // and it hears of its end.
        let go_on = |sid: &str| format!(r#"{{"id":8,"method":"{GO_ON}","params":{{}},"sessionId":"{sid}"}}"#);
        w.client_says(&mut r, 2, &go_on("S1"));
        assert!(chrome.is_empty());
        w.client_says(&mut r, 1, &go_on("S1"));
        let leave = r#"{"id":9,"method":"Target.detachFromTarget","params":{"sessionId":"S1"}}"#;
        w.client_says(&mut r, 2, leave);
        w.client_says(&mut r, 1, leave);
        let detach = "Target.detachFromTarget".to_string();
        assert_eq!(
            sent(&mut chrome),
            [
                (GO_ON.to_string(), "S1".into(), none.clone()),
                (detach.clone(), "R2".into(), "S1".into()),
                (detach.clone(), none.clone(), "S1".into()),
            ]
        );
        let gone = r#"{"method":"Target.detachedFromTarget","params":{"sessionId":"S1","targetId":"TS1"}}"#;
        w.chrome_says(&mut r, gone);
        assert_eq!(w.received(&clients[0]), [json(gone)]);
        assert!(r.lent.is_empty() && !r.owners.contains_key("S1"));
        // The hold outlives those that asked for it, and nobody has to ask
        // again. A tab that opens as they leave is let go.
        r.gone(1);
        r.gone(2);
        w.chrome_says(&mut r, &attached("S6", r#""type":"page","browserContextId":"C3","openerId":"O""#, true));
        w.client_says(&mut r, 3, hold);
        let after = sent(&mut chrome);
        assert!(!after.iter().any(|m| m.0 == "Target.setAutoAttach"), "{after:?}");
        assert!(after.contains(&(GO_ON.to_string(), "S6".into(), none.clone())), "{after:?}");
        assert_eq!(w.received(&clients[2]), [json(r#"{"id":7,"result":{}}"#)]);
    }

    /// A session can join as the browser dies. What it asks is refused as never
    /// run, before the death and after it, so that it starts a new browser: with
    /// no answer it waited until this host's process ended, which on Windows
    /// waits for the browser's.
    #[test]
    fn a_client_of_a_dead_browser_is_refused_at_once() {
        for chrome in [Codec::Json, Codec::Cbor] {
            for client in [Codec::Json, Codec::Cbor] {
                let w = Wire { chrome, client };
                let (mut r, mut to_chrome) = router_in(chrome);
                let (out, early) = mpsc::channel();
                r.new_client(1, Out::Channel(out));
                r.client_codec(1, client);
                // Its session is asked for, and never comes.
                assert_eq!(w.chrome_got(&mut to_chrome)["method"], "Target.attachToBrowserTarget");
                w.client_says(&mut r, 1, r#"{"id":1,"method":"Target.createBrowserContext","params":{}}"#);
                assert!(early.try_recv().is_err(), "{w:?}: waits for its session");
                r.chrome_dead.store(true, Ordering::SeqCst);
                let (out, late) = mpsc::channel();
                r.new_client(2, Out::Channel(out));
                r.client_codec(2, client);
                w.client_says(&mut r, 2, r#"{"id":7,"method":"Target.createBrowserContext","params":{}}"#);
                let refused = |got: Vec<serde_json::Value>, id: u64| {
                    assert_eq!(got.len(), 1, "{w:?}: {got:?}");
                    assert_eq!(
                        (&got[0]["id"], &got[0]["error"]["message"]),
                        (&id.into(), &crate::cdp::NEVER_REACHED.into())
                    );
                };
                refused(w.received(&late), 7);
                r.end_clients();
                refused(w.received(&early), 1);
                assert!(r.clients.is_empty() && to_chrome.try_recv().is_err(), "{w:?}");
            }
        }
    }

    /// Two clients: each gets its own root session, sees only its own
    /// answers and events, can't address the other's sessions or close the
    /// browser, and leaves with its contexts disposed.
    #[test]
    fn the_router_keeps_clients_apart() {
        for chrome in [Codec::Json, Codec::Cbor] {
            for client in [Codec::Json, Codec::Cbor] {
                keeps_clients_apart(Wire { chrome, client });
            }
        }
    }

    fn keeps_clients_apart(w: Wire) {
        let (mut r, mut chrome) = router_in(w.chrome);
        let (a_out, a) = mpsc::channel();
        let (b_out, b) = mpsc::channel();
        r.new_client(1, Out::Channel(a_out));
        r.new_client(2, Out::Channel(b_out));
        r.client_codec(1, w.client);
        r.client_codec(2, w.client);
        let attach_a = w.chrome_got(&mut chrome);
        let attach_b = w.chrome_got(&mut chrome);
        assert_eq!(attach_a["method"], "Target.attachToBrowserTarget");
        // A message sent before the root exists waits for it.
        w.client_says(&mut r, 1, r#"{"id":1,"method":"Target.createBrowserContext","params":{}}"#);
        assert!(chrome.try_recv().is_err());
        w.chrome_says(&mut r, &format!(r#"{{"id":{},"result":{{"sessionId":"RA"}}}}"#, attach_a["id"]));
        w.chrome_says(&mut r, &format!(r#"{{"id":{},"result":{{"sessionId":"RB"}}}}"#, attach_b["id"]));
        let create = w.chrome_got(&mut chrome);
        assert_eq!(create["sessionId"], "RA");
        assert_eq!(create["method"], "Target.createBrowserContext");
        w.chrome_says(
            &mut r,
            &format!(r#"{{"id":{},"result":{{"browserContextId":"CA"}},"sessionId":"RA"}}"#, create["id"]),
        );
        assert_eq!(w.received(&a), vec![json(r#"{"id":1,"result":{"browserContextId":"CA"}}"#)]);
        assert!(w.received(&b).is_empty());

        // A plain command on A's root session: renumbered both ways, the
        // root session left out of the answer; a CBOR answer reaches a
        // CBOR client as the browser wrote it (UTF-16 text and all).
        w.client_says(&mut r, 1, r#"{"id":3,"method":"Target.getTargets","params":{}}"#);
        let sent = w.chrome_got(&mut chrome);
        assert_eq!((sent["method"].as_str(), sent["sessionId"].as_str()), (Some("Target.getTargets"), Some("RA")));
        assert_ne!(sent["id"], 3);
        let result = serde_json::json!({ "targetInfos": [{ "title": "caf\u{e9}", "n": 1.5 }] });
        let answer = format!(r#"{{"id":{},"result":{result},"sessionId":"RA"}}"#, sent["id"]);
        w.chrome_says(&mut r, &answer);
        let got = a.try_recv().unwrap();
        let written = cbor::chrome_form(&result);
        assert_eq!(
            got.windows(written.len()).any(|at| at == written),
            (w.chrome, w.client) == (Codec::Cbor, Codec::Cbor),
            "{w:?}"
        );
        assert_eq!(w.decode(got), serde_json::json!({ "id": 3, "result": result }), "{w:?}");

        // A's tab session is A's: its events go to A only, with the id.
        w.client_says(&mut r, 1, r#"{"id":2,"method":"Target.attachToTarget","params":{"targetId":"T"}}"#);
        let attach = w.chrome_got(&mut chrome);
        w.chrome_says(&mut r, &format!(r#"{{"id":{},"result":{{"sessionId":"PA"}},"sessionId":"RA"}}"#, attach["id"]));
        w.chrome_says(&mut r, r#"{"method":"Page.loadEventFired","params":{"timestamp":1},"sessionId":"PA"}"#);
        w.chrome_says(&mut r, r#"{"method":"Target.targetCreated","params":{"targetInfo":{}},"sessionId":"RB"}"#);
        let got = w.received(&a);
        assert_eq!(got[1], json(r#"{"method":"Page.loadEventFired","params":{"timestamp":1},"sessionId":"PA"}"#));
        assert_eq!(w.received(&b), vec![json(r#"{"method":"Target.targetCreated","params":{"targetInfo":{}}}"#)]);

        // B may not use A's session, nor close the browser.
        w.client_says(&mut r, 2, r#"{"id":5,"method":"Runtime.evaluate","params":{},"sessionId":"PA"}"#);
        w.client_says(&mut r, 2, r#"{"id":6,"method":"Browser.close","params":{}}"#);
        assert!(chrome.try_recv().is_err());
        let refused = w.received(&b);
        assert_eq!(refused[0]["id"], 5);
        assert!(refused[0]["error"]["message"].as_str().unwrap().contains(crate::cdp::SESSION_GONE));
        assert_eq!(refused[1]["error"]["message"], NOT_CLOSED);
        // A command a CBOR browser can't be sent is refused, not sent: it
        // did not run, but no new browser would run it either.
        if (w.chrome, w.client) == (Codec::Cbor, Codec::Json) {
            r.on_client(2, r#"{"id":7,"method":"Runtime.evaluate","params":{x}}"#.into());
            assert!(chrome.try_recv().is_err());
            assert_eq!(w.received(&b)[0]["error"]["message"], UNREADABLE);
        }

        // Frames auto-attached under A's tab are A's too.
        w.chrome_says(&mut r, r#"{"method":"Target.attachedToTarget","params":{"sessionId":"FA"},"sessionId":"PA"}"#);
        assert_eq!(r.owners.get("FA"), Some(&1));

        // A leaves: its context is disposed, then its root detached.
        r.gone(1);
        let dispose = w.chrome_got(&mut chrome);
        assert_eq!(dispose["method"], "Target.disposeBrowserContext");
        assert_eq!(dispose["params"]["browserContextId"], "CA");
        assert!(dispose.get("sessionId").is_none());
        let detach = w.chrome_got(&mut chrome);
        assert_eq!(detach["params"]["sessionId"], "RA");
        assert!(!r.owners.values().any(|c| *c == 1));
        assert!(r.idle_since.is_none(), "B is still there");
        r.gone(2);
        assert!(r.idle_since.is_some());
    }
}
