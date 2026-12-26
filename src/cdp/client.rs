//! Minimal async CDP JSON-RPC client over a single websocket.
//!
//! One background task owns both halves of the socket: it forwards queued
//! outgoing messages and dispatches incoming ones — `{id, result|error}` to
//! the pending caller, everything else to the event broadcast. `send` is a
//! plain request/response with a timeout; `subscribe` + `wait_event` cover
//! the few events we need (page load).

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc, Mutex,
};
use std::time::Duration;

use anyhow::Result;
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use tokio::sync::{broadcast, mpsc, oneshot};

/// Said of a request still waiting for its answer when its tab's session
/// ended: it was written to a session that was live when it went out.
pub(crate) const ENDED_WHILE_PENDING: &str = "the tab's session ended while this ran";

type Responder = oneshot::Sender<Result<Reply, Refusal>>;

/// How messages are written on a byte stream: Chrome's pipe, or a shared
/// browser host's socket.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Codec {
    /// JSON text, each message ended by a NUL byte.
    Json,
    /// Chrome's CBOR (`--remote-debugging-pipe=cbor`, see `cdp::cbor`):
    /// each message in an envelope that gives its length. The browser
    /// writes a large answer about ten times faster than as JSON.
    Cbor,
}

/// A command's result as the browser wrote it (see
/// [`CdpClient::send_raw`]): the caller reads it straight into its own
/// types.
#[derive(Debug)]
pub enum RawResult {
    /// JSON text.
    Json(String),
    /// A CBOR message, and where in it the result lies.
    Cbor(Vec<u8>, std::ops::Range<usize>),
}

/// What a waiting command is answered with.
enum Reply {
    Value(Value),
    Raw(RawResult),
}

impl Reply {
    /// The result as a JSON value: what [`CdpClient::send`] returns.
    fn into_value(self) -> Result<Value> {
        match self {
            Reply::Value(value) => Ok(value),
            Reply::Raw(RawResult::Json(text)) => Ok(serde_json::from_str(&text)?),
            Reply::Raw(RawResult::Cbor(bytes, span)) => Ok(super::cbor::to_value(&bytes[span])?),
        }
    }

    /// The result as the browser wrote it: what [`CdpClient::send_raw`]
    /// returns. An answer the reader could not take apart without reading
    /// it was read as a value: written out again.
    fn into_raw(self) -> RawResult {
        match self {
            Reply::Value(value) => RawResult::Json(value.to_string()),
            Reply::Raw(raw) => raw,
        }
    }
}

/// What Chrome answers a command sent to a tab that is gone, and what a
/// command still waiting when its tab's session ends fails with.
pub const SESSION_GONE: &str = "Session with given id not found";

/// Whether an error says so. Moli has other words for it, and Chrome's code.
pub fn session_gone(error: &anyhow::Error) -> bool {
    let error = format!("{error:#}");
    error.contains(SESSION_GONE) || error.contains(r#""code":-32001"#)
}

/// Start of the error for a command the browser did not answer in time.
pub const NO_ANSWER: &str = "the browser did not answer";

/// The largest message read from a browser over a WebSocket, in one frame
/// or several. A page's tree on a large page is tens of megabytes
/// (Lightpanda's `LP.getSemanticTree` on a 60,051-element page: 30.6 MB in
/// one frame), and tungstenite's defaults (16 MiB a frame, 64 MiB a
/// message) closed the connection on it, which read as the browser gone.
/// A larger message still closes it, and the session log says why.
pub const WS_MESSAGE_MAX: usize = 256 << 20;

/// The WebSocket settings for every connection to a browser (CDP and
/// WebDriver BiDi): tungstenite's, with [`WS_MESSAGE_MAX`] for a frame
/// and for a message.
pub fn ws_config() -> tokio_tungstenite::tungstenite::protocol::WebSocketConfig {
    tokio_tungstenite::tungstenite::protocol::WebSocketConfig::default()
        .max_message_size(Some(WS_MESSAGE_MAX))
        .max_frame_size(Some(WS_MESSAGE_MAX))
}

/// Why a WebSocket read ended the connection, for the session log: a
/// message over [`WS_MESSAGE_MAX`] is named as such.
pub fn ws_read_failed(e: &tokio_tungstenite::tungstenite::Error) -> String {
    use tokio_tungstenite::tungstenite::error::{CapacityError, Error};
    match e {
        Error::Capacity(CapacityError::MessageTooLong { size, max_size }) => too_long(Some(*size), *max_size),
        e => format!("reading from the browser failed: {e}"),
    }
}

/// The session log's line for a browser message over `max` bytes: its
/// size where known (a NUL-framed one is cut off at the bound) and what
/// to read instead.
fn too_long(size: Option<usize>, max: usize) -> String {
    let size = match size {
        Some(size) => format!("of {} MiB, more than", size >> 20),
        None => "over".to_string(),
    };
    format!(
        "the browser sent a message {size} the {} MiB navigera reads; the connection is closed \
         (on a page that large, read a part of it: `ax --grep <words>`, `ax --max-depth <n>` or `text --selector <css>`)",
        max >> 20
    )
}

/// Start of the error for a connection to the browser that has ended.
pub const CLOSED: &str = "the connection to the browser closed";

/// A request the shared browser's host never handed to the browser (its
/// writer was already gone): the request positively did not run.
pub const NEVER_REACHED: &str = "the request never reached the browser";

/// The wire code the shared host gives that refusal: with the exact
/// message it classifies a refusal coming over the socket, where a Rust
/// type cannot cross. A browser or page cannot author it.
pub const NEVER_REACHED_CODE: i64 = -32099;

/// The hook a failed write hands its frame and the unsent queue to (the
/// shared-browser host's router classifies them as never-reached).
type WriteFailed = Arc<Mutex<Option<Box<dyn Fn(Vec<u8>, Vec<Vec<u8>>) + Send + 'static>>>>;

/// This request positively never reached the browser: it did not run, so
/// running it now is not a replay. Carried as a type, never matched by
/// text: a browser- or page-controlled message cannot impersonate it.
#[derive(Debug)]
pub struct NeverReached(pub String);

impl std::fmt::Display for NeverReached {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{NEVER_REACHED} ({})", self.0)
    }
}

impl std::error::Error for NeverReached {}

/// Why a request has no answer.
enum Refusal {
    /// The connection ended with the request maybe written: unknown
    /// whether the browser ran it. Never retried.
    Closed,
    /// The request positively never went out (see [`NeverReached`]).
    NeverReached,
    /// The browser (or the shared host) refused it, with its message.
    Other(String),
}

/// A command [`CdpClient::post_kept`] wrote, and the way to its answer.
pub struct Posted {
    method: String,
    /// None: nothing was written (the connection had closed).
    answer: Option<oneshot::Receiver<Result<Reply, Refusal>>>,
}

impl Posted {
    /// What the browser answered, waiting up to `timeout` for it. A
    /// harmless command's errors (see [`CdpClient::send_harmless`]): it
    /// leaves no effect unproven.
    pub async fn answer(self, timeout: Duration) -> Result<Value> {
        let method = self.method;
        let Some(rx) = self.answer else {
            return Err(NeverReached(method).into());
        };
        match tokio::time::timeout(timeout, rx).await {
            Err(_) => anyhow::bail!("{NO_ANSWER} within {} ms ({method})", timeout.as_millis()),
            Ok(Err(_)) | Ok(Ok(Err(Refusal::Closed))) => anyhow::bail!("{CLOSED} ({method})"),
            Ok(Ok(Err(Refusal::NeverReached))) => Err(NeverReached(method).into()),
            Ok(Ok(Err(Refusal::Other(e)))) => anyhow::bail!("the browser refused {method}: {e}"),
            Ok(Ok(Ok(reply))) => reply.into_value(),
        }
    }
}

/// A command waiting for its answer, the tab session it went to, and
/// whether its result is handed over as the browser wrote it (see
/// [`CdpClient::send_raw`]).
type Pending = HashMap<u64, (Option<String>, bool, Responder)>;

/// One incoming message as it came, in its connection's form.
#[derive(Clone, Copy, Debug)]
pub enum Frame<'a> {
    Json(&'a str),
    Cbor(&'a [u8]),
}

/// What every incoming message is handed to, as it came, once
/// [`CdpClient::take_raw`] diverted them (the shared-browser host routes
/// them right there, on the task that read them).
pub type RawHandler = Box<dyn FnMut(Frame<'_>) + Send>;
type RawTap = Arc<Mutex<Option<RawHandler>>>;

type Watch = Arc<Mutex<Watchers>>;

/// The queues of the readers that must not miss an event.
#[derive(Default)]
struct Watchers {
    /// Of every event (see [`CdpClient::watch`]).
    all: Option<mpsc::UnboundedSender<Value>>,
    /// Of what the recorded tabs send, by CDP session (see
    /// [`CdpClient::frames_of`]).
    frames: HashMap<String, mpsc::UnboundedSender<Value>>,
}

pub struct CdpClient {
    inner: Arc<Inner>,
}

struct Inner {
    next_id: AtomicU64,
    /// Shared with the pump task so responses dispatched from the read loop
    /// reach the `send` caller: every `send` inserts its responder here and the
    /// pump removes it in `dispatch`.
    pending: Arc<Mutex<Pending>>,
    /// Outgoing messages for the pump task, in the connection's form
    /// without framing. `shutdown` takes it, which makes the pump's
    /// `rx.recv()` return `None` and the task exits, closing the
    /// connection.
    writer: Arc<Mutex<Option<mpsc::UnboundedSender<Vec<u8>>>>>,
    /// The form messages take on this connection (a WebSocket's: JSON).
    codec: Codec,
    events: broadcast::Sender<Value>,
    /// Events broadcast so far: a subscriber that has handled this many has
    /// seen everything that arrived before the current point.
    events_sent: Arc<AtomicU64>,
    /// Set once the transport is gone (browser exited, pipe/socket closed):
    /// `send` then fails at once instead of waiting out its timeout.
    closed: Arc<AtomicBool>,
    /// Requests whose effect on the browser cannot be certified absent:
    /// answered, maybe-written, or timed out. A typed never-reached
    /// request does not count - it positively did not run.
    effects_uncertain: Arc<AtomicU64>,
    watch: Watch,
    raw: RawTap,
    on_close: OnClose,
    /// A raw (routed) frame whose write failed, plus everything queued
    /// behind it: a failed write's frame never completed (no NUL, or fewer
    /// bytes than its envelope says).
    write_failed: WriteFailed,
}

/// Hooks run by the first `close_all` after the transport goes: watchers
/// that must react as soon as it does, without polling `is_closed`.
type OnClose = Arc<Mutex<Vec<Box<dyn Fn() + Send + 'static>>>>;

/// Mark the connection closed: `send` fails at once instead of waiting
/// out its timeout, raw readers see the channel end, and close watchers
/// run. Requests still waiting are answered by [`drain_closed`] - by the
/// task that owns the writes, after it has classified the frame it was
/// writing, so a write failure's proof is not raced away.
fn close_all(closed: &AtomicBool, watch: &Watch, raw: &RawTap, on_close: &OnClose) {
    closed.store(true, Ordering::SeqCst);
    // The watcher ends once it has read what came before.
    *watch.lock().unwrap() = Watchers::default();
    for hook in std::mem::take(&mut *on_close.lock().unwrap()) {
        hook();
    }
    // A raw reader sees its channel end: the browser is gone.
    // The raw handler goes with the connection.
    raw.lock().unwrap().take();
}

/// Fail every request still waiting: written or not, it stays unknown
/// whether the browser ran it, so the answer is CLOSED, never retried.
fn drain_closed(pending: &Mutex<Pending>) {
    let mut pending = pending.lock().unwrap();
    for (_, (_, _, responder)) in pending.drain() {
        let _ = responder.send(Err(Refusal::Closed));
    }
}

/// The `"id"` of an outgoing message, for the writer task to say which
/// request a failed write concerned.
fn framed_id(bytes: &[u8], codec: Codec) -> Option<u64> {
    if codec == Codec::Cbor {
        return super::cbor::id_of(bytes);
    }
    let text = std::str::from_utf8(bytes).ok()?;
    let at = text.find("\"id\":")? + 5;
    text[at..].trim_start().chars().take_while(|c| c.is_ascii_digit()).collect::<String>().parse().ok()
}

impl Clone for CdpClient {
    fn clone(&self) -> Self {
        Self { inner: Arc::clone(&self.inner) }
    }
}

/// A failed WebSocket connect, once (tungstenite's IO errors repeat their
/// source), with what to do about a certificate this machine doesn't trust
/// or an endpoint that turned the key down.
fn connect_error(e: &tokio_tungstenite::tungstenite::Error) -> String {
    use tokio_tungstenite::tungstenite::Error;
    match e {
        Error::Io(io) => {
            let text = io.to_string();
            if text.contains("certificate") {
                format!(
                    "{text}: the endpoint's TLS certificate is not one this machine trusts. A private CA's certificate \
                     goes in the system's store, or on Linux in a PEM file named by $SSL_CERT_FILE"
                )
            } else {
                text
            }
        }
        Error::Http(response) if matches!(response.status().as_u16(), 401 | 403) => format!(
            "the endpoint refused the connection ({}): check the key in its URL, or whether that browser session has ended",
            response.status()
        ),
        Error::Http(response) => format!("the endpoint answered {} instead of opening a WebSocket", response.status()),
        other => other.to_string(),
    }
}

impl CdpClient {
    /// Connect to the browser-level debugger URL and start the pump task.
    pub async fn connect(ws_url: &str) -> Result<Self> {
        // Bound the connect so a stale/unreachable DevTools URL fails in 15s
        // instead of hanging the CLI forever.
        Self::connect_within(ws_url, Duration::from_secs(15)).await
    }

    /// [`CdpClient::connect`] with its own bound: attaching to a user's
    /// Chrome waits while Chrome asks them to allow the connection.
    pub async fn connect_within(ws_url: &str, bound: Duration) -> Result<Self> {
        // `wss://`: a browser in the cloud, over TLS, through the proxy the
        // environment names for https (curl's rules, `crate::proxy`).
        // Messages name the endpoint without its query, where such a
        // service takes its key, and the proxy without its credentials.
        let shown = crate::cdp::attach::shown(ws_url);
        let secure = ws_url.get(..4).is_some_and(|s| s.eq_ignore_ascii_case("wss:"));
        let tls = if secure { Some(tokio_tungstenite::Connector::Rustls(crate::tls::client_config()?)) } else { None };
        let connect = async {
            use tokio_tungstenite::tungstenite::client::IntoClientRequest;
            if secure {
                let request = ws_url
                    .into_client_request()
                    .map_err(|e| anyhow::anyhow!("connect to the browser at {shown}: {}", connect_error(&e)))?;
                let host = request.uri().host().unwrap_or("").to_string();
                if let Some(proxy) = crate::proxy::Proxy::for_secure(&host)? {
                    let authority = format!("{host}:{}", request.uri().port_u16().unwrap_or(443));
                    let stream = proxy.tunnel(&authority).await?;
                    return tokio_tungstenite::client_async_tls_with_config(request, stream, Some(ws_config()), tls)
                        .await
                        .map_err(|e| {
                            anyhow::anyhow!(
                                "connect to the browser at {shown} through the proxy {}: {}",
                                proxy.shown(),
                                connect_error(&e)
                            )
                        });
                }
            }
            tokio_tungstenite::connect_async_tls_with_config(ws_url, Some(ws_config()), false, tls)
                .await
                .map_err(|e| anyhow::anyhow!("connect to the browser at {shown}: {}", connect_error(&e)))
        };
        let (ws, _) = tokio::time::timeout(bound, connect).await.map_err(|_| {
            anyhow::anyhow!("could not connect to the browser at {shown} within {} s", bound.as_secs())
        })??;
        let (mut sink, mut stream) = ws.split();
        let (tx, mut rx) = mpsc::unbounded_channel::<Vec<u8>>();
        let (event_tx, _) = broadcast::channel::<Value>(512);
        let pending: Arc<Mutex<Pending>> = Arc::new(Mutex::new(HashMap::new()));
        let pending_pump = Arc::clone(&pending);
        let event_tx_pump = event_tx.clone();
        let events_sent = Arc::new(AtomicU64::new(0));
        let sent_pump = Arc::clone(&events_sent);
        let closed = Arc::new(AtomicBool::new(false));
        let closed_pump = Arc::clone(&closed);
        let watch: Watch = Arc::default();
        let raw: RawTap = Arc::default();
        let watch_pump = Arc::clone(&watch);
        let raw_pump = Arc::clone(&raw);
        let on_close: OnClose = Arc::default();
        let on_close_pump = Arc::clone(&on_close);
        let writer_slot = Arc::new(Mutex::new(Some(tx)));

        tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    outgoing = rx.recv() => {
                        match outgoing {
                            Some(bytes) => {
                                // JSON: this connection's codec.
                                let Ok(text) = String::from_utf8(bytes) else { continue };
                                let msg = tokio_tungstenite::tungstenite::Message::Text(text.into());
                                if sink.send(msg).await.is_err() {
                                    break;
                                }
                            }
                            None => break, // client dropped: shut down
                        }
                    }
                    incoming = stream.next() => {
                        match incoming {
                            Some(Ok(tokio_tungstenite::tungstenite::Message::Text(text))) => {
                                let route = Route {
                                    pending: &pending_pump,
                                    events: &event_tx_pump,
                                    sent: &sent_pump,
                                    watch: &watch_pump,
                                    raw: &raw_pump,
                                };
                                route.json(&text);
                            }
                            Some(Ok(tokio_tungstenite::tungstenite::Message::Close(_))) | None => break,
                            Some(Ok(_)) => {} // ping/pong/binary: ignore
                            Some(Err(e)) => {
                                eprintln!("[cdp] {}", ws_read_failed(&e));
                                break;
                            }
                        }
                    }
                }
            }
            // Connection lost: messages never attempted positively never
            // went out; everything else stays merely unanswered.
            close_all(&closed_pump, &watch_pump, &raw_pump, &on_close_pump);
            while let Ok(unsent) = rx.try_recv() {
                if let Some(id) = framed_id(&unsent, Codec::Json) {
                    if let Some((_, _, responder)) = pending_pump.lock().unwrap().remove(&id) {
                        let _ = responder.send(Err(Refusal::NeverReached));
                    }
                }
            }
            drain_closed(&pending_pump);
        });

        Ok(Self {
            inner: Arc::new(Inner {
                next_id: AtomicU64::new(1),
                pending,
                writer: writer_slot,
                codec: Codec::Json,
                events: event_tx,
                events_sent,
                closed,
                effects_uncertain: Arc::new(AtomicU64::new(0)),
                watch,
                raw,
                on_close,
                write_failed: Arc::new(Mutex::new(None)),
            }),
        })
    }

    /// Connect over `--remote-debugging-pipe` fds, in the form the browser
    /// was started with (`--remote-debugging-pipe=cbor`: [`Codec::Cbor`]):
    /// one writer task and one reader task.
    #[cfg(unix)]
    pub async fn connect_pipe(
        from_browser: std::os::fd::OwnedFd,
        to_browser: std::os::fd::OwnedFd,
        codec: Codec,
    ) -> Result<Self> {
        use anyhow::Context;
        let reader =
            tokio::net::unix::pipe::Receiver::from_owned_fd(from_browser).context("CDP pipe (browser -> us)")?;
        let writer = tokio::net::unix::pipe::Sender::from_owned_fd(to_browser).context("CDP pipe (us -> browser)")?;
        Ok(Self::connect_framed(reader, writer, codec))
    }

    /// Connect over a byte stream carrying messages as Chrome's pipe does,
    /// in `codec`'s form: the pipe itself, or a shared-browser host's
    /// socket (see `crate::shared`). A message is bounded as on a
    /// WebSocket ([`WS_MESSAGE_MAX`]).
    pub fn connect_framed<R, W>(reader: R, writer: W, codec: Codec) -> Self
    where
        R: tokio::io::AsyncRead + Unpin + Send + 'static,
        W: tokio::io::AsyncWrite + Unpin + Send + 'static,
    {
        Self::connect_framed_max(reader, writer, codec, WS_MESSAGE_MAX)
    }

    /// [`CdpClient::connect_framed`] in either form, with a message bound
    /// of `max` bytes: a longer message closes the connection, and the
    /// session log says why.
    fn connect_framed_max<R, W>(reader: R, mut writer: W, codec: Codec, max: usize) -> Self
    where
        R: tokio::io::AsyncRead + Unpin + Send + 'static,
        W: tokio::io::AsyncWrite + Unpin + Send + 'static,
    {
        use tokio::io::AsyncWriteExt;
        let (tx, mut rx) = mpsc::unbounded_channel::<Vec<u8>>();
        let (event_tx, _) = broadcast::channel::<Value>(512);
        let pending: Arc<Mutex<Pending>> = Arc::new(Mutex::new(HashMap::new()));
        let closed = Arc::new(AtomicBool::new(false));
        let watch: Watch = Arc::default();
        let raw: RawTap = Arc::default();
        let on_close: OnClose = Arc::default();
        let on_close_w = Arc::clone(&on_close);
        let watch_w = Arc::clone(&watch);
        let write_failed: WriteFailed = Arc::new(Mutex::new(None));

        let (closed_w, pending_w, raw_w) = (Arc::clone(&closed), Arc::clone(&pending), Arc::clone(&raw));
        let write_failed_w = Arc::clone(&write_failed);
        let writer_slot = Arc::new(Mutex::new(Some(tx)));
        let writer_end = Arc::clone(&writer_slot);

        tokio::spawn(async move {
            while let Some(mut bytes) = rx.recv().await {
                // JSON ends with a NUL; a CBOR message's envelope gives
                // its length.
                let terminated = codec == Codec::Json;
                if terminated {
                    bytes.push(0);
                }
                if writer.write_all(&bytes).await.is_err() {
                    // The other end is gone (EPIPE). A failed write_all kept
                    // back at least its last byte (the terminating NUL, or
                    // one the envelope counts), so this one frame can never
                    // be dispatched: it positively never ran. Answer it
                    // apart from everything still merely unanswered, which
                    // may have been written.
                    if terminated {
                        bytes.pop();
                    }
                    if let Some(id) = framed_id(&bytes, codec) {
                        if let Some((_, _, responder)) = pending_w.lock().unwrap().remove(&id) {
                            let _ = responder.send(Err(Refusal::NeverReached));
                        }
                    }
                    // Routed (raw) traffic has no pending entry here: hand
                    // the failed frame and the unsent queue to the router.
                    let mut unsent = Vec::new();
                    while let Ok(rest) = rx.try_recv() {
                        // Never attempted a write: never sent, either.
                        if let Some(id) = framed_id(&rest, codec) {
                            if let Some((_, _, responder)) = pending_w.lock().unwrap().remove(&id) {
                                let _ = responder.send(Err(Refusal::NeverReached));
                            }
                        }
                        unsent.push(rest);
                    }
                    if let Some(hook) = write_failed_w.lock().unwrap().take() {
                        hook(bytes, unsent);
                    }
                    close_all(&closed_w, &watch_w, &raw_w, &on_close_w);
                    break;
                }
            }
            // Written or not, what is still waiting cannot be told apart:
            // answered CLOSED, never retried.
            drain_closed(&pending_w);
            // Dropping the writer closes the stream: Chrome exits on its
            // pipe closing, a host lets this client's context go.
            let _ = writer.shutdown().await;
        });
        let pending_pump = Arc::clone(&pending);
        let event_tx_pump = event_tx.clone();
        let events_sent = Arc::new(AtomicU64::new(0));
        let sent_pump = Arc::clone(&events_sent);
        let closed_pump = Arc::clone(&closed);
        let watch_pump = Arc::clone(&watch);
        let raw_pump = Arc::clone(&raw);
        let on_close_pump = Arc::clone(&on_close);
        tokio::spawn(async move {
            let route = Route {
                pending: &pending_pump,
                events: &event_tx_pump,
                sent: &sent_pump,
                watch: &watch_pump,
                raw: &raw_pump,
            };
            let ended = match codec {
                Codec::Json => read_nul_framed(reader, max, &route).await,
                Codec::Cbor => read_enveloped(reader, max, &route).await,
            };
            if let Some(why) = ended {
                eprintln!("[cdp] {why}");
            }
            close_all(&closed_pump, &watch_pump, &raw_pump, &on_close_pump);
            // Ending the writer task ends the connection: it classifies
            // the frame it was writing, then answers the rest CLOSED.
            writer_end.lock().unwrap().take();
        });
        Self {
            inner: Arc::new(Inner {
                next_id: AtomicU64::new(1),
                pending,
                writer: writer_slot,
                codec,
                events: event_tx,
                events_sent,
                closed,
                effects_uncertain: Arc::new(AtomicU64::new(0)),
                watch,
                raw,
                on_close,
                write_failed,
            }),
        }
    }

    /// A sender that writes messages to the browser as they are, in the
    /// connection's form ([`CdpClient::codec`]), without framing.
    pub fn raw_writer(&self) -> Result<mpsc::UnboundedSender<Vec<u8>>> {
        self.inner.writer.lock().unwrap().clone().ok_or_else(|| anyhow::anyhow!("{CLOSED}"))
    }

    /// The form messages take on this connection.
    pub fn codec(&self) -> Codec {
        self.inner.codec
    }

    /// From now on every incoming message is handed, as it came, to
    /// `handler`, on the task that read it, instead of to `send` callers and
    /// subscribers. For the shared-browser host, which routes messages
    /// without reading them twice or passing them between threads.
    /// [`CdpClient::is_closed`] says when the connection has ended.
    pub fn take_raw(&self, handler: RawHandler) {
        *self.inner.raw.lock().unwrap() = Some(handler);
    }

    /// Send one CDP command and await its `{result}` (or `{error}`).
    pub async fn send(
        &self,
        method: &str,
        params: Value,
        session_id: Option<&str>,
        timeout: Duration,
    ) -> Result<Value> {
        self.send_counted(method, params, session_id, timeout, true, false).await?.into_value()
    }

    /// [`CdpClient::send`] for a large result the caller reads straight
    /// into its own types: handed over as the browser wrote it, never read
    /// into JSON values here. A 10,000-row table's DOM snapshot is 7 MB,
    /// ~50 ms to read as values (`snap::Snap::from_json` reads it in ~20).
    pub async fn send_raw(
        &self,
        method: &str,
        params: Value,
        session_id: Option<&str>,
        timeout: Duration,
    ) -> Result<RawResult> {
        Ok(self.send_counted(method, params, session_id, timeout, true, true).await?.into_raw())
    }

    /// [`CdpClient::send`] for a request a crash retry may leave out of
    /// account (see `effects_uncertain`): page instrumentation that is safe
    /// to run again and reaches nothing beyond the page, sent before an
    /// action's own requests. If the browser died meanwhile, its timing out
    /// or meeting a closing connection must not stop the action, which never
    /// reached the browser, from running once in the relaunched one.
    pub async fn send_harmless(
        &self,
        method: &str,
        params: Value,
        session_id: Option<&str>,
        timeout: Duration,
    ) -> Result<Value> {
        self.send_counted(method, params, session_id, timeout, false, false).await?.into_value()
    }

    /// [`CdpClient::send_harmless`] without waiting for the answer: the
    /// command is written now and its answer dropped when it arrives. For
    /// page instrumentation whose result nobody reads, written just before
    /// a command the page's renderer runs after it (two `Runtime` commands
    /// on one session run in the order they were written), so the caller
    /// saves a round trip. A closed connection: nothing is written, and the
    /// next command meets it.
    pub fn post_harmless(&self, method: &str, params: Value, session_id: Option<&str>) {
        // The answer is read by the reader task as any other and dropped
        // with the receiver; a connection that closes first answers it
        // CLOSED to no one.
        drop(self.post_kept(method, params, session_id));
    }

    /// [`CdpClient::post_harmless`], keeping the way to its answer: the
    /// command is written now, and [`Posted::answer`] waits for what the
    /// browser said, which is already in when a command written after it
    /// to the same renderer has been answered.
    pub fn post_kept(&self, method: &str, params: Value, session_id: Option<&str>) -> Posted {
        trace(method, &params);
        let unsent = Posted { method: method.to_string(), answer: None };
        if self.inner.closed.load(Ordering::SeqCst) {
            return unsent;
        }
        let id = self.inner.next_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        self.inner.pending.lock().unwrap().insert(id, (session_id.map(str::to_string), false, tx));
        let msg = self.command(id, method, params, session_id);
        let sent = self.inner.writer.lock().unwrap().as_ref().is_some_and(|w| w.send(msg).is_ok());
        if !sent {
            self.inner.pending.lock().unwrap().remove(&id);
            return unsent;
        }
        Posted { method: method.to_string(), answer: Some(rx) }
    }

    /// A command in this connection's form.
    fn command(&self, id: u64, method: &str, params: Value, session_id: Option<&str>) -> Vec<u8> {
        let mut msg = serde_json::json!({ "id": id, "method": method, "params": params });
        if let Some(session) = session_id {
            msg["sessionId"] = Value::String(session.to_string());
        }
        match self.inner.codec {
            Codec::Json => msg.to_string().into_bytes(),
            Codec::Cbor => super::cbor::encode(&msg),
        }
    }

    fn unproven(&self, counted: bool) {
        if counted {
            self.inner.effects_uncertain.fetch_add(1, Ordering::SeqCst);
        }
    }

    async fn send_counted(
        &self,
        method: &str,
        params: Value,
        session_id: Option<&str>,
        timeout: Duration,
        counted: bool,
        raw: bool,
    ) -> Result<Reply> {
        trace(method, &params);
        let id = self.inner.next_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        if self.inner.closed.load(Ordering::SeqCst) {
            // Known-closed transport, nothing written: this one request
            // positively never went out (unlike a drained pending request,
            // whose write may have landed).
            return Err(NeverReached(method.to_string()).into());
        }
        self.inner.pending.lock().unwrap().insert(id, (session_id.map(str::to_string), raw, tx));
        // The transport may have closed (and drained `pending`) between the
        // check and the insert.
        if self.inner.closed.load(Ordering::SeqCst) {
            self.inner.pending.lock().unwrap().remove(&id);
            return Err(NeverReached(method.to_string()).into());
        }

        let msg = self.command(id, method, params, session_id);
        if let Some(writer) = self.inner.writer.lock().unwrap().as_ref() {
            if writer.send(msg).is_err() {
                // The writer task is gone: the message never left.
                self.inner.pending.lock().unwrap().remove(&id);
                return Err(NeverReached(method.to_string()).into());
            }
        } else {
            self.inner.pending.lock().unwrap().remove(&id);
            return Err(NeverReached(method.to_string()).into());
        }

        // Every outcome but a typed never-reached leaves the request's
        // effect unproven: it answered, it may have been written, or its
        // answer never came.
        let response = match tokio::time::timeout(timeout, rx).await {
            Err(_) => {
                self.unproven(counted);
                anyhow::bail!("{NO_ANSWER} within {} ms ({method})", timeout.as_millis());
            }
            Ok(Err(_)) => {
                self.unproven(counted);
                anyhow::bail!("{CLOSED} ({method})");
            }
            Ok(Ok(response)) => response,
        };
        match response {
            Ok(value) => {
                self.unproven(counted);
                Ok(value)
            }
            Err(Refusal::NeverReached) => Err(NeverReached(method.to_string()).into()),
            Err(Refusal::Closed) => {
                self.unproven(counted);
                anyhow::bail!("{CLOSED} ({method})")
            }
            Err(Refusal::Other(e)) => {
                self.unproven(counted);
                anyhow::bail!("the browser refused {method}: {e}")
            }
        }
    }

    /// Requests whose effect on the browser cannot be certified absent
    /// (see `effects_uncertain`): an op that has none new across it could
    /// not have changed the browser.
    pub fn effects_uncertain(&self) -> u64 {
        self.inner.effects_uncertain.load(Ordering::SeqCst)
    }

    /// Has the connection ended (the browser, or a shared browser's host,
    /// gone)?
    pub fn is_closed(&self) -> bool {
        self.inner.closed.load(Ordering::SeqCst)
    }

    /// For a raw (routed) connection: run `f` once if a frame's write
    /// fails, with that frame and everything still queued behind it. A
    /// failed frame never completed (no terminating NUL, or bytes short of
    /// what its envelope says), and queued
    /// frames were never written: all of it positively never ran.
    pub fn on_write_failed(&self, f: impl Fn(Vec<u8>, Vec<Vec<u8>>) + Send + 'static) {
        *self.inner.write_failed.lock().unwrap() = Some(Box::new(f));
    }

    /// Run `f` as soon as the connection ends, on the task that notices:
    /// a watcher reacts at once instead of polling [`CdpClient::is_closed`].
    /// A connection already closed never runs it.
    pub fn on_close(&self, f: impl Fn() + Send + 'static) {
        self.inner.on_close.lock().unwrap().push(Box::new(f));
    }

    /// How many events have been broadcast to subscribers so far.
    pub fn events_sent(&self) -> u64 {
        self.inner.events_sent.load(Ordering::SeqCst)
    }

    /// How many commands have been given an id so far (written, or meant
    /// to be): with [`CdpClient::events_sent`], whether the connection has
    /// carried anything either way since a moment.
    pub fn commands_sent(&self) -> u64 {
        self.inner.next_id.load(Ordering::SeqCst) - 1
    }

    /// Every event from now on, for the one reader that must not miss any:
    /// a request that is paused, a dialog, a new tab wait for its answer.
    /// It may fall behind ([`CdpClient::subscribe`] then drops events).
    pub fn watch(&self) -> mpsc::UnboundedReceiver<Value> {
        let (tx, rx) = mpsc::unbounded_channel();
        let mut watch = self.inner.watch.lock().unwrap();
        // Of a connection that has ended, nothing comes any more.
        if !self.is_closed() {
            watch.all = Some(tx);
        }
        rx
    }

    /// The recording's events of `session_id` (`Page.screencastFrame` and
    /// `Page.screencastVisibilityChanged`) from now on, for the one reader
    /// that must not miss any: the browser sends no more frames until those
    /// before are acknowledged. No other reader gets them. They end with
    /// [`CdpClient::end_frames`].
    pub fn frames_of(&self, session_id: &str) -> mpsc::UnboundedReceiver<Value> {
        let (tx, rx) = mpsc::unbounded_channel();
        let mut watch = self.inner.watch.lock().unwrap();
        if !self.is_closed() {
            watch.frames.insert(session_id.to_string(), tx);
        }
        rx
    }

    /// No more frames of `session_id`: their reader gets those that have
    /// come, and the end.
    pub fn end_frames(&self, session_id: &str) {
        self.inner.watch.lock().unwrap().frames.remove(session_id);
    }

    /// Subscribe to CDP events (method-keyed messages without `id`).
    pub fn subscribe(&self) -> broadcast::Receiver<Value> {
        self.inner.events.subscribe()
    }

    /// Wait for the first event matching `pred`.
    pub async fn wait_event(&self, mut pred: impl FnMut(&Value) -> bool, timeout: Duration) -> Result<Value> {
        let mut rx = self.subscribe();
        tokio::time::timeout(timeout, async {
            loop {
                match rx.recv().await {
                    Ok(event) => {
                        if pred(&event) {
                            return Ok(event);
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(e) => anyhow::bail!("{CLOSED} (events: {e})"),
                }
            }
        })
        .await
        .map_err(|_| anyhow::anyhow!("{NO_ANSWER}: the event waited for did not come"))?
    }

    /// Stop the pump task; the websocket closes when the task drops it.
    /// After this, `send` fails fast.
    pub fn shutdown(&self) {
        self.inner.writer.lock().unwrap().take();
    }
}

/// `NAVIGERA_CDP_TRACE=<file>`: append every CDP command this process sends as one
/// JSON line `{"method", "params"}` with values reduced to their shape
/// (short strings kept so enum values can be checked, but none that was
/// typed or may be a secret). CI validates the
/// trace against the running browser's own `/json/protocol`
/// (`tools/cdp_check.py`), so a renamed method or parameter in a new Chrome
/// fails a test run instead of an agent's session.
fn trace(method: &str, params: &Value) {
    use std::io::Write as _;
    static FILE: std::sync::OnceLock<Option<Mutex<std::fs::File>>> = std::sync::OnceLock::new();
    let file = FILE.get_or_init(|| {
        let path = std::env::var_os("NAVIGERA_CDP_TRACE")?;
        std::fs::OpenOptions::new().create(true).append(true).open(path).ok().map(Mutex::new)
    });
    let Some(file) = file else { return };
    // One write() per line: several navigera processes append to the
    // same file in parallel, and O_APPEND keeps single writes whole.
    let mut line = serde_json::json!({ "method": method, "params": shape(params, 0) }).to_string();
    line.push('\n');
    if let Ok(mut f) = file.lock() {
        let _ = f.write_all(line.as_bytes());
    }
}

/// A value's shape for the trace: objects/arrays recursed (bounded), short
/// strings kept verbatim (enum candidates), everything else as a type tag.
fn shape(value: &Value, depth: usize) -> Value {
    let told = |key: &str, value: &Value| match (key, value) {
        ("password" | "text" | "unmodifiedText" | "key" | "code" | "value", Value::String(_)) => "<string>".into(),
        ("headers", Value::Object(_)) => "<object>".into(),
        _ => shape(value, depth + 1),
    };
    match value {
        Value::Object(map) if depth < 4 => {
            Value::Object(map.iter().map(|(key, value)| (key.clone(), told(key, value))).collect())
        }
        Value::Array(items) if depth < 4 => {
            Value::Array(items.first().map(|v| shape(v, depth + 1)).into_iter().collect())
        }
        Value::String(s) if s.len() <= 40 && !s.contains(char::is_whitespace) => crate::signin::shown(s).into(),
        Value::String(_) => Value::String("<string>".into()),
        Value::Number(_) => Value::String("<number>".into()),
        Value::Bool(_) => Value::String("<boolean>".into()),
        Value::Null => Value::Null,
        Value::Object(_) => Value::String("<object>".into()),
        Value::Array(_) => Value::String("<array>".into()),
    }
}

/// Where an incoming message goes: the command waiting for it, the event
/// subscribers, or the raw handler that took them all.
struct Route<'a> {
    pending: &'a Mutex<Pending>,
    events: &'a broadcast::Sender<Value>,
    sent: &'a AtomicU64,
    watch: &'a Watch,
    raw: &'a RawTap,
}

/// The size of the reads from a byte stream; a message longer than this is
/// read into a buffer of its own.
const READ_CHUNK: usize = 256 * 1024;

/// Read NUL-terminated JSON messages until the stream ends; Some(why) when
/// it is a message over `max` bytes that ends it.
async fn read_nul_framed(
    mut reader: impl tokio::io::AsyncRead + Unpin,
    max: usize,
    route: &Route<'_>,
) -> Option<String> {
    use tokio::io::AsyncReadExt;
    // The start of a message that an earlier read ended inside.
    let mut partial: Vec<u8> = Vec::new();
    let mut chunk = vec![0u8; READ_CHUNK];
    loop {
        let mut data = match reader.read(&mut chunk).await {
            Ok(0) | Err(_) => return None,
            Ok(n) => &chunk[..n],
        };
        // A message that lies whole in this read is handed on from it; only
        // one that spans reads is copied, once. A capture's answer is
        // megabytes: its end is searched for a vector at a time, not a byte.
        while let Some(pos) = memchr::memchr(0, data) {
            if partial.len() + pos > max {
                return Some(too_long(None, max));
            }
            let message = if partial.is_empty() {
                &data[..pos]
            } else {
                partial.extend_from_slice(&data[..pos]);
                &partial[..]
            };
            route.frame(message, Codec::Json);
            partial.clear();
            data = &data[pos + 1..];
        }
        if partial.len() + data.len() > max {
            return Some(too_long(None, max));
        }
        partial.extend_from_slice(data);
    }
}

/// Read CBOR messages, each in an envelope that gives its length, until
/// the stream ends; Some(why) when a message over `max` bytes or one that
/// isn't in an envelope ends it. A message that lies whole in a read is
/// handed on from it; a longer one is read straight into a buffer of its
/// exact size, which a raw result then keeps: a capture's megabytes are
/// written to memory once.
async fn read_enveloped(
    mut reader: impl tokio::io::AsyncRead + Unpin,
    max: usize,
    route: &Route<'_>,
) -> Option<String> {
    use tokio::io::AsyncReadExt;
    let mut chunk = vec![0u8; READ_CHUNK];
    // What has been read and not yet handed on: chunk[start..end].
    let (mut start, mut end) = (0, 0);
    loop {
        while let Some(len) = match super::cbor::frame_len(&chunk[start..end]) {
            Ok(len) => len,
            Err(e) => return Some(e.to_string()),
        } {
            if len > max {
                return Some(too_long(Some(len), max));
            }
            if end - start >= len {
                route.frame(&chunk[start..start + len], Codec::Cbor);
                start += len;
                continue;
            }
            if len <= chunk.len() {
                break;
            }
            let mut own = Vec::with_capacity(len);
            own.extend_from_slice(&chunk[start..end]);
            (start, end) = (0, 0);
            while own.len() < len {
                // At most the rest of this message: what follows it is the
                // next one's.
                let rest = (len - own.len()) as u64;
                match (&mut reader).take(rest).read_buf(&mut own).await {
                    Ok(0) | Err(_) => return None,
                    Ok(_) => {}
                }
            }
            route.owned_cbor(own);
        }
        // What is left of a message moves to the front, for the rest of it.
        chunk.copy_within(start..end, 0);
        (start, end) = (0, end - start);
        match reader.read(&mut chunk[end..]).await {
            Ok(0) | Err(_) => return None,
            Ok(n) => end += n,
        }
    }
}

impl Route<'_> {
    /// A message read from a byte stream, in `codec`'s form.
    fn frame(&self, message: &[u8], codec: Codec) {
        match codec {
            Codec::Json => {
                if let Ok(text) = std::str::from_utf8(message) {
                    self.json(text);
                }
            }
            Codec::Cbor => {
                if !self.to_raw(Frame::Cbor(message)) {
                    self.cbor(Cow::Borrowed(message));
                }
            }
        }
    }

    /// A CBOR message in a buffer of its own, which a raw result keeps.
    fn owned_cbor(&self, message: Vec<u8>) {
        if !self.to_raw(Frame::Cbor(&message)) {
            self.cbor(Cow::Owned(message));
        }
    }

    /// Hand the message to the raw handler, if one took them all.
    fn to_raw(&self, frame: Frame<'_>) -> bool {
        match self.raw.lock().unwrap().as_mut() {
            Some(handler) => {
                handler(frame);
                true
            }
            None => false,
        }
    }

    /// Whether some waiting command wants its result as the browser wrote
    /// it.
    fn raw_wanted(&self) -> bool {
        self.pending.lock().unwrap().values().any(|(_, raw, _)| *raw)
    }

    /// The waiting command `id`, if it asked for its result as written.
    fn raw_waiter(&self, id: u64) -> Option<Responder> {
        let mut pending = self.pending.lock().unwrap();
        if !matches!(pending.get(&id), Some((_, true, _))) {
            return None;
        }
        pending.remove(&id).map(|(_, _, responder)| responder)
    }

    /// A JSON message.
    fn json(&self, text: &str) {
        if self.to_raw(Frame::Json(text)) {
            return;
        }
        if self.raw_wanted() {
            if let Some((id, result)) = text_result(text) {
                if let Some(responder) = self.raw_waiter(id) {
                    let _ = responder.send(Ok(Reply::Raw(RawResult::Json(result.to_string()))));
                    return;
                }
            }
        }
        let parsed = serde_json::from_str::<Value>(text)
            .or_else(|e| lone_surrogates_replaced(text).map_or(Err(e), |fixed| serde_json::from_str(&fixed)));
        match parsed {
            Ok(value) => self.value(value),
            Err(e) => {
                self.unreadable(leading_id(text), &format!("not JSON navigera can read ({e}, {} bytes)", text.len()))
            }
        }
    }

    /// A CBOR message: one in a buffer of its own goes to a raw result
    /// without a copy.
    fn cbor(&self, message: Cow<'_, [u8]>) {
        use super::cbor;
        if self.raw_wanted() {
            if let (Some(id), Some(span)) = (cbor::id_of(&message), cbor::span_of(&message, "result")) {
                if let Some(responder) = self.raw_waiter(id) {
                    let _ = responder.send(Ok(Reply::Raw(RawResult::Cbor(message.into_owned(), span))));
                    return;
                }
            }
        }
        match cbor::to_value(&message) {
            Ok(value) => self.value(value),
            Err(e) => self.unreadable(cbor::id_of(&message), &format!("{e} ({} bytes)", message.len())),
        }
    }

    /// An answer that can't be read still ends its command now: left
    /// waiting, it would fail only at its timeout, saying nothing.
    fn unreadable(&self, id: Option<u64>, why: &str) {
        if let Some(id) = id {
            if let Some((_, _, responder)) = self.pending.lock().unwrap().remove(&id) {
                let _ = responder.send(Err(Refusal::Other(format!("the browser's answer is {why}"))));
            }
        }
    }

    /// A message read as a value: an answer to its command, or an event.
    fn value(&self, mut value: Value) {
        let pending = self.pending;
        if let Some(id) = value.get("id").and_then(Value::as_u64) {
            let responder = pending.lock().unwrap().remove(&id);
            if let Some((_, _, responder)) = responder {
                if let Some(error) = value.get("error") {
                    let refusal = if error.get("code").and_then(Value::as_i64) == Some(NEVER_REACHED_CODE)
                        && error.get("message").and_then(Value::as_str) == Some(NEVER_REACHED)
                    {
                        Refusal::NeverReached
                    } else {
                        Refusal::Other(error.to_string())
                    };
                    let _ = responder.send(Err(refusal));
                } else {
                    // Moved out, not copied: a snapshot's result is megabytes.
                    let result = value.get_mut("result").map(Value::take).unwrap_or(Value::Null);
                    let _ = responder.send(Ok(Reply::Value(result)));
                }
            }
            return;
        }
        if let Some(method) = value.get("method").and_then(Value::as_str) {
            // The tab closed (or was detached): Chrome never answers what was
            // still waiting on it, so it fails now rather than at its timeout.
            if method == "Target.detachedFromTarget" {
                if let Some(gone) = value.pointer("/params/sessionId").and_then(Value::as_str) {
                    let mut pending = pending.lock().unwrap();
                    let ids: Vec<u64> =
                        pending.iter().filter(|(_, (s, _, _))| s.as_deref() == Some(gone)).map(|(id, _)| *id).collect();
                    for id in ids {
                        if let Some((_, _, responder)) = pending.remove(&id) {
                            let _ =
                                responder.send(Err(Refusal::Other(format!("{SESSION_GONE}: {ENDED_WHILE_PENDING}"))));
                        }
                    }
                }
            }
            let watch = self.watch.lock().unwrap();
            if matches!(method, "Page.screencastFrame" | "Page.screencastVisibilityChanged") {
                let session = value.get("sessionId").and_then(Value::as_str);
                if let Some(reader) = session.and_then(|session| watch.frames.get(session)) {
                    let _ = reader.send(value);
                    return;
                }
            }
            self.sent.fetch_add(1, Ordering::SeqCst);
            match &watch.all {
                None => drop(self.events.send(value)),
                Some(watcher) => {
                    if self.events.receiver_count() > 0 {
                        let _ = self.events.send(value.clone());
                    }
                    let _ = watcher.send(value);
                }
            }
        }
    }
}

/// The id and result text of an answer, when it is laid out as Chrome
/// writes one; None for anything else (an error answer included), which
/// is then read as a JSON value as usual.
fn text_result(text: &str) -> Option<(u64, &str)> {
    match result_span(text) {
        Some((id, span)) => Some((id, &text[span])),
        None => {
            #[derive(serde::Deserialize)]
            struct Answer<'a> {
                id: Option<u64>,
                #[serde(borrow)]
                result: Option<&'a serde_json::value::RawValue>,
            }
            let answer: Answer = serde_json::from_str(text).ok()?;
            Some((answer.id?, answer.result?.get()))
        }
    }
}

/// The id of an answer laid out as Chrome writes one,
/// `{"id":<n>,"result":{…}…}`, and where its result is, found without
/// reading the result as JSON: a capture is megabytes, and reading it here
/// only to find its end cost half as much as the caller's own read of it.
/// None for any other layout (an error, an event, another writer's key
/// order), which is then read as JSON.
#[cfg(test)]
pub(crate) fn result_span_for_tests(text: &str) -> Option<std::ops::Range<usize>> {
    result_span(text).map(|(_, span)| span)
}

fn result_span(text: &str) -> Option<(u64, std::ops::Range<usize>)> {
    let after_id = text.strip_prefix("{\"id\":")?;
    let digits = after_id.bytes().take_while(u8::is_ascii_digit).count();
    let id = after_id[..digits].parse().ok()?;
    let result = after_id[digits..].strip_prefix(",\"result\":")?;
    let start = text.len() - result.len();
    Some((id, start..start + object_len(result.as_bytes())?))
}

/// The length of the JSON object `text` starts with, by matching its
/// braces outside strings. Not a validation: the caller reads the result as
/// JSON. None when `text` doesn't start with an object that closes.
fn object_len(text: &[u8]) -> Option<usize> {
    if text.first() != Some(&b'{') {
        return None;
    }
    let mut depth = 0usize;
    let mut at = 0;
    loop {
        at += memchr::memchr3(b'{', b'}', b'"', text.get(at..)?)?;
        match text[at] {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(at + 1);
                }
            }
            // A string: on to its closing quote, past escaped characters.
            _ => loop {
                at += 1;
                at += memchr::memchr2(b'"', b'\\', text.get(at..)?)?;
                if text[at] == b'"' {
                    break;
                }
                at += 1;
            },
        }
        at += 1;
    }
}

/// The id of an answer as Chrome writes one, `{"id":<n>,…`, read without
/// parsing the rest.
fn leading_id(text: &str) -> Option<u64> {
    let after = text.strip_prefix("{\"id\":")?;
    after[..after.bytes().take_while(u8::is_ascii_digit).count()].parse().ok()
}

/// `text` with every escaped UTF-16 surrogate that has no partner written
/// as `�`, or None when it has none. A JavaScript string may hold a
/// lone surrogate and Chrome sends it as `\ud800`, which JSON read as UTF-8
/// cannot take: the whole message was refused, and a command whose answer
/// held one waited for its timeout. U+FFFD is what `TextEncoder` writes
/// for one too. Only called on a message that failed to parse.
pub(crate) fn lone_surrogates_replaced(text: &str) -> Option<String> {
    let b = text.as_bytes();
    let unit = |at: usize| -> Option<u16> {
        let hex = b.get(at..at + 4)?;
        if !hex.iter().all(u8::is_ascii_hexdigit) {
            return None;
        }
        u16::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok()
    };
    let (mut out, mut copied, mut at) = (String::new(), None, 0);
    while let Some(i) = b.get(at..).and_then(|rest| memchr::memchr(b'\\', rest)).map(|i| at + i) {
        // Every other escape is two bytes; `\\u` is a backslash, then `u`.
        at = i + 2;
        if b.get(i + 1) != Some(&b'u') {
            continue;
        }
        let lone = match unit(i + 2) {
            Some(0xD800..=0xDBFF) => {
                let paired = b.get(i + 6..i + 8) == Some(b"\\u") && matches!(unit(i + 8), Some(0xDC00..=0xDFFF));
                if paired {
                    at = i + 12;
                    continue;
                }
                true
            }
            Some(0xDC00..=0xDFFF) => true,
            _ => false,
        };
        at = i + 6;
        if lone {
            out.push_str(&text[copied.unwrap_or(0)..i]);
            out.push_str("\\ufffd");
            copied = Some(i + 6);
        }
    }
    let copied = copied?;
    out.push_str(&text[copied..]);
    Some(out)
}

#[cfg(test)]
mod lone_surrogate_tests {
    use super::*;

    #[test]
    fn lone_surrogates_become_the_replacement_character_and_pairs_stay() {
        let read = |t: &str| serde_json::from_str::<Value>(&lone_surrogates_replaced(t).unwrap()).unwrap();
        assert!(serde_json::from_str::<Value>(r#"{"id":1,"result":"a\ud800b"}"#).is_err(), "serde_json refuses them");
        assert_eq!(read(r#"{"id":1,"result":"a\ud800b"}"#)["result"], "a\u{fffd}b");
        assert_eq!(read(r#"{"r":"\udc00"}"#)["r"], "\u{fffd}");
        assert_eq!(read(r#"{"r":"\ud800𐀀"}"#)["r"], "\u{fffd}\u{10000}");
        assert_eq!(read(r#"{"r":"😀\ud800","s":"\\ud800"}"#), serde_json::json!({"r": "😀\u{fffd}", "s": "\\ud800"}));
        assert_eq!(read(r#"{"r":"é\ud800"}"#)["r"], "é\u{fffd}");
        assert_eq!(lone_surrogates_replaced(r#"{"r":"😀 \\ud800 é"}"#), None);
        assert_eq!(lone_surrogates_replaced(r#"{"r":"\ud8"#), None);
        assert_eq!(lone_surrogates_replaced(r#"{"r":"\"#), None);
    }

    #[test]
    fn the_id_of_an_answer_is_read_without_the_rest() {
        assert_eq!(leading_id(r#"{"id":42,"result":{"x":"\ud800"}}"#), Some(42));
        assert_eq!(leading_id(r#"{"method":"x"}"#), None);
        assert_eq!(leading_id(r#"{"id":}"#), None);
    }
}

/// The never-reached classification, with a scripted peer on the
/// other end of a socket pair so each delivery case is deterministic.
/// The invariant under test: a request is only ever marked NEVER_REACHED
/// (recoverable) when the peer provably could not dispatch it; anything
/// it may have dispatched stays CLOSED (never retried), so a mutation
/// runs at most once.
// Unix sockets stand in for the browser's pipe.
#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::AtomicUsize;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, UnixStream};

    const T: Duration = Duration::from_secs(5);

    #[test]
    fn the_trace_has_no_password() {
        let sent = json!({
            "requestId": "job-1", "url": "http://ada:pw@site.test/", "text": "pw", "key": "p", "code": "KeyP",
            "authChallengeResponse": { "response": "ProvideCredentials", "username": "ada", "password": "pw" },
            "headers": { "X-Key": "pw" }, "arguments": [{ "value": "pw" }, { "value": 1 }], "urls": ["http://ada:p/w@h/"],
            "cookies": [{ "name": "sid", "value": "pw", "url": "http://site.test/" }],
        });
        let kept = json!({
            "requestId": "job-1", "url": "http://***@site.test/", "text": "<string>", "key": "<string>", "code": "<string>",
            "authChallengeResponse": { "response": "ProvideCredentials", "username": "ada", "password": "<string>" },
            "headers": "<object>", "arguments": [{ "value": "<string>" }], "urls": ["http://***@h/"],
            "cookies": [{ "name": "sid", "value": "<string>", "url": "http://site.test/" }],
        });
        assert_eq!(shape(&sent, 0), kept);
    }

    /// Read one NUL-terminated frame; the count of bytes read.
    async fn read_frame(read: &mut (impl AsyncReadExt + Unpin), buf: &mut Vec<u8>) -> Vec<u8> {
        let mut chunk = [0u8; 8192];
        loop {
            let n = read.read(&mut chunk).await.unwrap();
            assert!(n > 0, "peer: connection ended mid-frame");
            buf.extend_from_slice(&chunk[..n]);
            if let Some(at) = buf.iter().position(|b| *b == 0) {
                return buf.drain(..=at).collect();
            }
        }
    }

    fn framed_pair() -> (CdpClient, UnixStream) {
        let (a, b) = UnixStream::pair().unwrap();
        let (r, w) = a.into_split();
        (CdpClient::connect_framed(r, w, Codec::Json), b)
    }

    /// The one that watches gets every event, however far it is behind;
    /// other readers lose the oldest. It ends with the connection, after
    /// what came before.
    #[tokio::test]
    async fn a_watcher_that_falls_behind_misses_nothing() {
        const EVENTS: usize = 5000;
        let (client, mut peer) = framed_pair();
        let (mut watch, mut other) = (client.watch(), client.subscribe());
        for n in 0..EVENTS {
            let event = format!("{{\"method\":\"Network.dataReceived\",\"params\":{{\"n\":{n}}}}}\0");
            peer.write_all(event.as_bytes()).await.unwrap();
        }
        drop(peer);
        for n in 0..EVENTS {
            let event = tokio::time::timeout(T, watch.recv()).await.unwrap().unwrap();
            assert_eq!(event["params"]["n"], n);
        }
        assert_eq!(tokio::time::timeout(T, watch.recv()).await.unwrap(), None);
        assert_eq!(client.events_sent(), EVENTS as u64);
        assert!(matches!(other.recv().await, Err(broadcast::error::RecvError::Lagged(_))));
        // Nothing is kept for one that would come now.
        assert_eq!(tokio::time::timeout(T, client.watch().recv()).await.unwrap(), None);
    }

    /// A NUL-framed message is bounded as on a WebSocket: one of exactly
    /// the bound arrives, across reads; one byte more closes the
    /// connection, whether its NUL never comes or comes after the bound,
    /// and a command still waiting is answered CLOSED, not left to time out.
    #[tokio::test]
    async fn a_framed_message_over_the_bound_closes_the_connection() {
        const MAX: usize = 1 << 20;
        for nul_after_bound in [false, true] {
            let (a, mut peer) = UnixStream::pair().unwrap();
            let (r, w) = a.into_split();
            let client = CdpClient::connect_framed_max(r, w, Codec::Json, MAX);
            let mut events = client.subscribe();
            let c = client.clone();
            let waiting =
                tokio::spawn(async move { c.send("Runtime.evaluate", json!({ "expression": "1" }), None, T).await });
            let mut buf = Vec::new();
            read_frame(&mut peer, &mut buf).await;
            let (head, tail) = (r#"{"method":"Page.loadEventFired","params":{"v":""#, r#""}}"#);
            let at_bound = format!("{head}{}{tail}", "x".repeat(MAX - head.len() - tail.len()));
            assert_eq!(at_bound.len(), MAX);
            for piece in at_bound.as_bytes().chunks(MAX / 3) {
                peer.write_all(piece).await.unwrap();
            }
            peer.write_all(&[0]).await.unwrap();
            let got = tokio::time::timeout(T, events.recv()).await.unwrap().unwrap();
            assert_eq!(got["params"]["v"].as_str().map(str::len), Some(MAX - head.len() - tail.len()));
            // One byte over: unterminated, or its NUL after the bound
            // (MAX bytes read first, then the last byte and the NUL).
            let over = vec![b'y'; MAX];
            peer.write_all(&over).await.unwrap();
            if nul_after_bound {
                tokio::time::sleep(Duration::from_millis(100)).await;
                peer.write_all(b"y\0").await.unwrap();
            } else {
                peer.write_all(b"y").await.unwrap();
            }
            let err = tokio::time::timeout(T, waiting).await.unwrap().unwrap().unwrap_err();
            assert!(format!("{err:#}").contains(CLOSED), "nul_after_bound={nul_after_bound}: {err:#}");
            assert!(client.is_closed());
            // The client let its end go: the peer reads the end of the stream.
            let mut rest = [0u8; 64];
            let n = tokio::time::timeout(T, peer.read(&mut rest)).await.unwrap().unwrap();
            assert_eq!(n, 0, "nul_after_bound={nul_after_bound}");
        }
    }

    /// A CBOR message's envelope says its length up front: one of exactly
    /// the bound arrives, across reads and in a buffer of its own; one
    /// whose envelope says a byte more closes the connection before it is
    /// read, and so does a message that isn't in an envelope.
    #[tokio::test]
    async fn an_enveloped_message_over_the_bound_closes_the_connection() {
        const MAX: usize = 1 << 20;
        for over in [true, false] {
            let (a, mut peer) = UnixStream::pair().unwrap();
            let (r, w) = a.into_split();
            let client = CdpClient::connect_framed_max(r, w, Codec::Cbor, MAX);
            let mut events = client.subscribe();
            let c = client.clone();
            let waiting =
                tokio::spawn(async move { c.send("Runtime.evaluate", json!({ "expression": "1" }), None, T).await });
            let short = super::super::cbor::encode(&json!({ "method": "Page.loadEventFired", "params": { "v": "" } }));
            let fill = MAX - short.len() - 4; // a 5-byte string head instead of 1
            let at_bound = super::super::cbor::encode(
                &json!({ "method": "Page.loadEventFired", "params": { "v": "x".repeat(fill) } }),
            );
            assert_eq!(at_bound.len(), MAX);
            for piece in at_bound.chunks(MAX / 3) {
                peer.write_all(piece).await.unwrap();
            }
            let got = tokio::time::timeout(T, events.recv()).await.unwrap().unwrap();
            assert_eq!(got["params"]["v"].as_str().map(str::len), Some(fill));
            if over {
                let mut head = super::super::cbor::encode(&json!({}))[..3].to_vec();
                head.extend(((MAX - 6) as u32).to_be_bytes());
                peer.write_all(&head).await.unwrap();
            } else {
                peer.write_all(b"{\"id\":1}\0").await.unwrap();
            }
            let err = tokio::time::timeout(T, waiting).await.unwrap().unwrap().unwrap_err();
            assert!(format!("{err:#}").contains(CLOSED), "over={over}: {err:#}");
            assert!(client.is_closed());
        }
    }

    #[test]
    fn a_framed_message_over_the_bound_is_named_in_the_log() {
        let said = too_long(None, WS_MESSAGE_MAX);
        assert!(said.starts_with("the browser sent a message over the 256 MiB navigera reads"), "{said}");
        assert!(said.contains("ax --grep"), "{said}");
    }

    /// A command's frame in `codec`'s form, framing included.
    fn framed(codec: Codec, v: &Value) -> Vec<u8> {
        match codec {
            Codec::Json => {
                let mut bytes = v.to_string().into_bytes();
                bytes.push(0);
                bytes
            }
            Codec::Cbor => super::super::cbor::encode(v),
        }
    }

    /// The first `n` messages a client wrote in `codec`'s form, as values.
    async fn read_messages(peer: &mut UnixStream, codec: Codec, n: usize) -> Vec<Value> {
        let (mut buf, mut out) = (Vec::new(), Vec::new());
        while out.len() < n {
            let mut chunk = [0u8; 8192];
            let got = peer.read(&mut chunk).await.unwrap();
            assert!(got > 0, "peer: connection ended");
            buf.extend_from_slice(&chunk[..got]);
            loop {
                let len = match codec {
                    Codec::Json => buf.iter().position(|b| *b == 0).map(|at| at + 1),
                    Codec::Cbor => super::super::cbor::frame_len(&buf).unwrap().filter(|len| *len <= buf.len()),
                };
                let Some(len) = len else { break };
                let frame: Vec<u8> = buf.drain(..len).collect();
                out.push(match codec {
                    Codec::Json => serde_json::from_slice(&frame[..len - 1]).unwrap(),
                    Codec::Cbor => super::super::cbor::to_value(&frame).unwrap(),
                });
            }
        }
        out
    }

    /// A capture's answer is handed over as the browser wrote it, escapes
    /// and all, in either form; one longer than a read (in a buffer of its
    /// own) too. An event and another command's answer around it, and a
    /// capture's error, arrive as before.
    #[tokio::test]
    async fn a_raw_result_command_gets_its_answer_as_written() {
        const CAPTURE: &str = "DOMSnapshot.captureSnapshot";
        for (codec, size) in [(Codec::Json, 10), (Codec::Cbor, 10), (Codec::Cbor, 3 * READ_CHUNK)] {
            let (a, mut peer) = UnixStream::pair().unwrap();
            let (r, w) = a.into_split();
            let client = CdpClient::connect_framed_max(r, w, codec, WS_MESSAGE_MAX);
            assert_eq!(client.codec(), codec);
            let mut events = client.subscribe();
            let result = json!({"strings": ["a\"b\u{e9}", "x".repeat(size)], "documents": []});
            // Chrome's JSON writes non-ASCII as \u escapes, serde_json
            // doesn't: what is handed over is the text as written, not one
            // read and written again.
            let written = result.to_string().replace('\u{e9}', "\\u00e9");
            let (sent, sent_text) = (result.clone(), written.clone());
            tokio::spawn(async move {
                let (mut captures, mut eval) = (Vec::new(), 0);
                for v in read_messages(&mut peer, codec, 3).await {
                    let id = v["id"].as_u64().unwrap();
                    if v["method"] == CAPTURE {
                        // The one to fail asks for a style (a real parameter: CI
                        // checks every traced call against the browser's protocol).
                        captures.push((id, v["params"]["computedStyles"] != json!([])));
                    } else {
                        eval = id;
                    }
                }
                captures.sort_by_key(|c| c.1);
                let ids = [captures[0].0, eval, captures[1].0];
                let answers = [
                    json!({"method": "Page.loadEventFired", "params": {"timestamp": 1}}),
                    json!({"id": ids[1], "result": {"result": {"type": "number", "value": 2}}}),
                    json!({"id": ids[0], "result": sent, "sessionId": "S"}),
                    json!({"id": ids[2], "error": {"code": -32000, "message": "no"}}),
                ];
                // One stream: messages split across writes at odd places.
                let mut bytes = Vec::new();
                for (i, a) in answers.iter().enumerate() {
                    if (codec, i) == (Codec::Json, 2) {
                        bytes.extend(format!(r#"{{"id":{},"result":{sent_text},"sessionId":"S"}}"#, ids[0]).bytes());
                        bytes.push(0);
                    } else {
                        bytes.extend(framed(codec, a));
                    }
                }
                for piece in bytes.chunks(7919) {
                    peer.write_all(piece).await.unwrap();
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
            });
            let capture = client.send_raw(CAPTURE, json!({ "computedStyles": [] }), None, T);
            let eval = client.send("Runtime.evaluate", json!({ "expression": "2" }), None, T);
            let failed = client.send_raw(CAPTURE, json!({ "computedStyles": ["display"] }), None, T);
            let (capture, eval, failed) = tokio::join!(capture, eval, failed);
            let got = match (codec, capture.unwrap()) {
                (Codec::Json, RawResult::Json(text)) => {
                    assert_eq!(text, written);
                    serde_json::from_str::<Value>(&text).unwrap()
                }
                (Codec::Cbor, RawResult::Cbor(bytes, span)) => {
                    assert_eq!(bytes[span.clone()], super::super::cbor::encode(&result)[..]);
                    super::super::cbor::to_value(&bytes[span]).unwrap()
                }
                (codec, other) => panic!("{codec:?}: {other:?}"),
            };
            assert_eq!(got, result, "{codec:?} {size}");
            assert_eq!(eval.unwrap()["result"]["value"], 2);
            assert!(format!("{:#}", failed.unwrap_err()).contains("refused"));
            assert_eq!(events.recv().await.unwrap()["method"], "Page.loadEventFired");
        }
    }

    /// The result found by matching braces is the one a JSON read finds,
    /// whatever its strings hold (braces, quotes, escapes); a layout that
    /// isn't Chrome's, or a result that never closes, is left to the read.
    #[test]
    fn a_result_found_by_its_braces_is_the_json_result() {
        fn read(text: &str) -> Option<(u64, String)> {
            #[derive(serde::Deserialize)]
            struct Answer<'a> {
                id: u64,
                #[serde(borrow)]
                result: &'a serde_json::value::RawValue,
            }
            let a: Answer = serde_json::from_str(text).ok()?;
            Some((a.id, a.result.get().to_string()))
        }
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = move |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        const PIECES: [&str; 10] = ["{", "}", "\"", "\\", "\\\"", "a", "é", "\n", "}\"}", ""];
        fn value(next: &mut dyn FnMut(u64) -> u64, depth: u32) -> Value {
            match next(if depth > 3 { 3 } else { 5 }) {
                0 => json!(next(1000)),
                1 => Value::String((0..next(6)).map(|_| PIECES[next(10) as usize]).collect()),
                2 => Value::Null,
                3 => Value::Array((0..next(4)).map(|_| value(next, depth + 1)).collect()),
                _ => Value::Object(
                    (0..next(4))
                        .map(|_| ((0..next(3)).map(|_| PIECES[next(10) as usize]).collect(), value(next, depth + 1)))
                        .collect(),
                ),
            }
        }
        for _ in 0..2000 {
            let result = json!({ "strings": value(&mut next, 0), "documents": value(&mut next, 0) });
            let id = next(1 << 40);
            for text in [
                format!("{{\"id\":{id},\"result\":{result}}}"),
                format!("{{\"id\":{id},\"result\":{result},\"sessionId\":\"9A0F\"}}"),
            ] {
                let (got, span) = result_span(&text).expect("Chrome's layout");
                assert_eq!(Some((got, text[span].to_string())), read(&text), "{text}");
            }
        }
        for other in [
            "{\"id\":7,\"error\":{\"code\":-32000,\"message\":\"}\"}}",
            "{\"method\":\"Page.loadEventFired\",\"params\":{}}",
            "{\"result\":{},\"id\":7}",
            "{\"id\":7,\"result\":{\"a\":\"}",
            "{\"id\":7,\"result\":{\"a\":\"\\",
            "{\"id\":,\"result\":{}}",
        ] {
            assert_eq!(result_span(other), None, "{other}");
        }
    }

    /// A request with no answer leaves its effect unproven, so a crash
    /// retry won't rerun the op; one sent as harmless doesn't count.
    #[tokio::test]
    async fn a_harmless_request_leaves_no_unproven_effect() {
        let (client, mut peer) = framed_pair();
        tokio::spawn(async move {
            let mut chunk = [0u8; 8192];
            while peer.read(&mut chunk).await.is_ok_and(|n| n > 0) {}
        });
        let short = Duration::from_millis(50);
        let arm = json!({ "expression": "0" });
        assert!(client.send_harmless("Runtime.evaluate", arm.clone(), None, short).await.is_err());
        assert_eq!(client.effects_uncertain(), 0);
        assert!(client.send("Runtime.evaluate", arm, None, short).await.is_err());
        assert_eq!(client.effects_uncertain(), 1);
    }

    /// The peer is already gone: the write fails before a byte lands.
    #[tokio::test]
    async fn write_to_a_gone_peer_never_reached_it() {
        let (client, peer) = framed_pair();
        drop(peer);
        let err = client.send("Page.navigate", json!({ "url": "about:blank" }), None, T).await.unwrap_err();
        assert!(format!("{err:#}").contains(NEVER_REACHED), "{err:#}");
    }

    /// The peer takes a payload prefix and goes: the frame's NUL never
    /// lands, so it can never be dispatched even though bytes did.
    #[tokio::test]
    async fn a_partial_payload_without_its_terminator_never_reached() {
        let (client, mut peer) = framed_pair();
        let dispatches = Arc::new(AtomicUsize::new(0));
        let d = Arc::clone(&dispatches);
        let peer_task = tokio::spawn(async move {
            let mut got = vec![0u8; 100];
            let n = peer.read(&mut got).await.unwrap();
            assert!(n > 0 && !got[..n].contains(&0), "peer saw a terminator");
            drop(peer); // gone before the rest of the frame
            d
        });
        let big = "A".repeat(4 << 20);
        let err = client.send("Runtime.evaluate", json!({ "expression": big }), None, T).await.unwrap_err();
        let dispatches = peer_task.await.unwrap();
        assert!(format!("{err:#}").contains(NEVER_REACHED), "{err:#}");
        assert_eq!(dispatches.load(Ordering::SeqCst), 0, "no dispatch, so no replay risk");
    }

    /// A full frame lands and the peer dispatches it, then dies without
    /// answering: the request may have run, so it stays CLOSED and is
    /// never retried - the mutation happens at most once.
    #[tokio::test]
    async fn an_answered_never_frame_stays_closed_and_is_not_retried() {
        let (client, mut peer) = framed_pair();
        let dispatches = Arc::new(AtomicUsize::new(0));
        let d = Arc::clone(&dispatches);
        tokio::spawn(async move {
            let mut buf = Vec::new();
            let frame = read_frame(&mut peer, &mut buf).await;
            let text = std::str::from_utf8(&frame).unwrap();
            assert!(text.contains("Runtime.evaluate"));
            d.fetch_add(1, Ordering::SeqCst); // dispatched
            drop(peer); // response lost
        });
        let err = client.send("Runtime.evaluate", json!({ "expression": "1" }), None, T).await.unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains(CLOSED) && !msg.contains(NEVER_REACHED), "{msg}");
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(dispatches.load(Ordering::SeqCst), 1, "dispatched once, never replayed");
    }

    /// The frame being written fails and what was queued behind it was
    /// never attempted: the router is handed both, all positively unsent.
    #[tokio::test]
    async fn the_failed_frame_and_the_unsent_queue_are_handed_over() {
        let (client, mut peer) = framed_pair();
        let handed = Arc::new(Mutex::new(None));
        let h = Arc::clone(&handed);
        client.on_write_failed(move |failed, unsent| {
            *h.lock().unwrap() = Some((failed, unsent));
        });
        let writer = client.raw_writer().unwrap();
        let big = format!(
            "{{\"id\":7,\"method\":\"Runtime.evaluate\",\"params\":{{\"expression\":\"{}\"}}}}",
            "A".repeat(4 << 20)
        );
        writer.send(big.clone().into_bytes()).unwrap();
        writer.send(b"{\"id\":8,\"method\":\"Runtime.evaluate\",\"params\":{\"expression\":\"1\"}}".to_vec()).unwrap();
        let mut got = vec![0u8; 100];
        let n = peer.read(&mut got).await.unwrap();
        assert!(n > 0);
        drop(peer);
        for _ in 0..100 {
            if handed.lock().unwrap().is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let (failed, unsent) = handed.lock().unwrap().take().expect("write failure reported");
        assert_eq!(failed, big.as_bytes(), "the frame mid-write");
        assert_eq!(
            unsent,
            [b"{\"id\":8,\"method\":\"Runtime.evaluate\",\"params\":{\"expression\":\"1\"}}"],
            "never attempted"
        );
        assert!(client.is_closed());
    }

    /// In CBOR a failed write is told apart the same way (the envelope's
    /// length is never met), and the commands it concerned are named by
    /// the id read from their bytes: the one mid-write and the one queued
    /// behind it never reached the browser.
    #[tokio::test]
    async fn a_failed_cbor_write_never_reached_the_browser() {
        let (a, mut peer) = UnixStream::pair().unwrap();
        let (r, w) = a.into_split();
        let client = CdpClient::connect_framed_max(r, w, Codec::Cbor, WS_MESSAGE_MAX);
        let big = client.send("Runtime.evaluate", json!({ "expression": "A".repeat(4 << 20) }), None, T);
        let small = client.send("Runtime.evaluate", json!({ "expression": "1" }), None, T);
        let reader = async {
            let mut got = vec![0u8; 100];
            assert!(peer.read(&mut got).await.unwrap() > 0);
            drop(peer);
        };
        let (big, small, ()) = tokio::join!(big, small, reader);
        for err in [big.unwrap_err(), small.unwrap_err()] {
            assert!(err.downcast_ref::<NeverReached>().is_some(), "{err:#}");
        }
    }

    /// A frame the peer never even read - but whose write succeeded -
    /// stays CLOSED: dispatch cannot be disproven, so no retry, and the
    /// mutation still runs at most once.
    #[tokio::test]
    async fn a_written_but_unread_frame_stays_closed() {
        let (client, mut peer) = framed_pair();
        let dispatches = Arc::new(AtomicUsize::new(0));
        let d = Arc::clone(&dispatches);
        tokio::spawn(async move {
            let mut buf = Vec::new();
            let frame = read_frame(&mut peer, &mut buf).await;
            let id: u64 = serde_json::from_str::<Value>(std::str::from_utf8(&frame[..frame.len() - 1]).unwrap())
                .unwrap()["id"]
                .as_u64()
                .unwrap();
            d.fetch_add(1, Ordering::SeqCst);
            let answer = format!("{{\"id\":{id},\"result\":{{}}}}");
            let mut w = answer.into_bytes();
            w.push(0);
            peer.write_all(&w).await.unwrap();
            // Never read the second frame; die with it unread.
            tokio::time::sleep(Duration::from_millis(300)).await;
            drop(peer);
        });
        let ok = client.send("Runtime.evaluate", json!({ "expression": "1" }), None, T).await.unwrap();
        assert_eq!(ok, json!({}));
        tokio::time::sleep(Duration::from_millis(50)).await;
        let err = client.send("Runtime.evaluate", json!({ "expression": "2" }), None, T).await.unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains(CLOSED) && !msg.contains(NEVER_REACHED), "{msg}");
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert_eq!(dispatches.load(Ordering::SeqCst), 1, "second mutation never dispatched, never retried");
    }

    /// A browser's answer of more than tungstenite's default 16 MiB frame
    /// (Lightpanda sends a large page's tree as one) is read whole, not
    /// the end of the connection.
    #[tokio::test]
    async fn a_websocket_answer_larger_than_sixteen_mib_in_one_frame_is_read() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            use futures_util::{SinkExt, StreamExt};
            use tokio_tungstenite::tungstenite::Message;
            if let Some(Ok(Message::Text(text))) = ws.next().await {
                let id = serde_json::from_str::<Value>(&text).unwrap()["id"].clone();
                let big = "x".repeat(20 << 20);
                let answer = json!({ "id": id, "result": { "value": big } }).to_string();
                // One frame: tungstenite's writer sends a message whole.
                ws.send(Message::Text(answer.into())).await.unwrap();
            }
            let _ = ws.next().await;
        });
        let client = CdpClient::connect_within(&format!("ws://{addr}"), T).await.unwrap();
        // A Chrome method with its required parameter: CI checks every traced
        // command against the browser's protocol, fake servers included.
        let got =
            client.send("Runtime.evaluate", json!({ "expression": "1" }), None, Duration::from_secs(30)).await.unwrap();
        assert_eq!(got["value"].as_str().map(str::len), Some(20 << 20));
        assert!(!client.is_closed());
    }

    #[test]
    fn a_message_over_the_bound_is_named_in_the_log() {
        use tokio_tungstenite::tungstenite::error::{CapacityError, Error};
        let e = Error::Capacity(CapacityError::MessageTooLong { size: 300 << 20, max_size: WS_MESSAGE_MAX });
        let said = ws_read_failed(&e);
        assert!(said.contains("300 MiB") && said.contains("256 MiB") && said.contains("ax --grep"), "{said}");
    }

    /// Over a websocket the same rule holds: a write that may have
    /// landed stays CLOSED; a send on a known-closed connection never
    /// went out.
    #[tokio::test]
    async fn websocket_write_loss_stays_closed_and_pre_send_never_reached() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let dispatches = Arc::new(AtomicUsize::new(0));
        let d = Arc::clone(&dispatches);
        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            use futures_util::StreamExt;
            use tokio_tungstenite::tungstenite::Message;
            if let Some(Ok(Message::Text(_))) = ws.next().await {
                d.fetch_add(1, Ordering::SeqCst); // dispatched, answer withheld
            }
            drop(ws); // connection lost with the request maybe executed
        });
        let client = CdpClient::connect_within(&format!("ws://{addr}"), T).await.unwrap();
        let err = client.send("Runtime.evaluate", json!({ "expression": "1" }), None, T).await.unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains(CLOSED) && !msg.contains(NEVER_REACHED), "{msg}");
        for _ in 0..100 {
            if client.is_closed() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let err = client.send("Runtime.evaluate", json!({ "expression": "1" }), None, T).await.unwrap_err();
        assert!(format!("{err:#}").contains(NEVER_REACHED), "{err:#}");
        assert_eq!(dispatches.load(Ordering::SeqCst), 1, "dispatched once, never replayed");
    }
}
