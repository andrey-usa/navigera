//! Background CDP event watcher: JavaScript dialogs, pages opened by pages
//! (popups / `target=_blank`), and per-tab navigation state.
//!
//! Why a background task: a page that calls `alert()`/`confirm()` blocks
//! its renderer until the dialog is answered, so the CDP command that
//! triggered it (a click, an eval) never returns. The watcher answers the
//! dialog the moment Chrome announces it, per the session's policy, and
//! logs it so the next response can tell the agent what happened.
//!
//! Lightpanda answers a dialog the moment the page opens it, with whatever
//! response was armed beforehand (`LP.handleJavaScriptDialog`); the CDP
//! event only reports it. There the watcher arms the session's policy ahead
//! of time and re-arms it after each dialog, and reports what the page
//! actually got.
//!
//! Navigation state lets ops wait for a navigation that an earlier action
//! started (a link click, a JS redirect) instead of reading the old page:
//! Chrome reports `Page.frameStartedLoading` for a link click *before* the
//! click's own `Input.dispatchMouseEvent` response, and a JS-scheduled
//! navigation ~15 ms after it. Tracking events costs nothing when nothing
//! navigates (no fixed grace sleep per click).

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde_json::{json, Value};

use super::client::CdpClient;
use super::login_window::{self, LoginWindows};
use super::newtab::{Dressed, NewTab};
use crate::signin::{self, Asks, Carry, SignIn};

/// How the watcher answers `alert` / `confirm` / `prompt` / `beforeunload`.
#[derive(Clone, Debug, PartialEq)]
pub struct DialogPolicy {
    pub accept: bool,
    /// Text typed into `prompt()` dialogs when accepting.
    pub prompt_text: Option<String>,
}

impl Default for DialogPolicy {
    fn default() -> Self {
        // An agent that clicked "Delete" or "Place order" meant it; accepting
        // keeps flows moving. Every dialog is reported in the next response.
        DialogPolicy { accept: true, prompt_text: None }
    }
}

/// Main-frame navigation state of one tab (keyed by CDP session id).
#[derive(Clone, Debug, Default)]
pub struct NavState {
    /// Between `frameStartedLoading` and `frameStoppedLoading`.
    pub loading: bool,
    /// `DOMContentLoaded` fired since the last navigation started.
    pub dom_ready: bool,
    /// A navigation was requested (form submit, link, `location = …`) but
    /// has not started loading yet; when it was requested.
    pub requested_at: Option<std::time::Instant>,
    /// Bumped on every navigation request or load start.
    pub generation: u64,
    /// Bumped on every navigation request, load start, commit, or
    /// within-document navigation (`pushState`): the tab's URL may have
    /// changed. Unlike `generation` it is only a freshness stamp for the
    /// crash record's tabs (see `remember`); nothing settles on it.
    pub url_seq: u64,
    /// When the navigating document committed (main-frame
    /// `frameNavigated`): from then on the DOM is the new page, even if it
    /// is still being parsed.
    pub committed_at: Option<std::time::Instant>,
    /// Which document the main frame shows, by [`document_id`]. A reload
    /// changes it; a hash link, `pushState`, a download and a 204 don't,
    /// though Chrome bumps `generation` there.
    pub document: u64,
    /// When the last navigation was asked for.
    pub asked_at: Option<std::time::Instant>,
    /// The document shown did not come, or came in part.
    pub missing: Option<Missing>,
    /// The document that did not come as an error said already (see
    /// [`Shared::nav_told`]), by [`document_id`].
    pub told: Option<u64>,
    /// The last document that failed, by [`document_id`], and the browser's
    /// code for it: the browser's own error page says neither.
    failed: Option<(u64, String)>,
}

/// What did not come of the document a tab shows.
#[derive(Clone, Debug, PartialEq)]
pub struct Missing {
    /// Its address, where nothing came and the tab shows the browser's own
    /// error page; None where the part that came is shown.
    pub url: Option<String>,
    /// The browser's code for it (`net::ERR_…`), where it gave one.
    pub error: Option<String>,
}

impl Missing {
    /// Why, in words for the one who asked for the page; the code stays at
    /// the end for searching.
    pub fn why(&self, engine: &str) -> String {
        match (&self.url, self.error.as_deref()) {
            (Some(_), Some(error)) => super::net_error(error, engine),
            (Some(_), None) => "`goto` it to see why".into(),
            (None, error) => format!(
                "the page stopped coming halfway, so the tab shows a part of it at most: read that, or `goto` it again ({})",
                error.unwrap_or("net::ERR_FAILED")
            ),
        }
    }
}

/// A document's id, from its loader's: each load has its own, and a page the
/// browser brings back from its back/forward cache has the one it had.
pub(crate) fn document_id(loader: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    loader.hash(&mut hasher);
    hasher.finish()
}

impl NavState {
    /// What a page event of the tab's main frame says.
    fn saw(&mut self, method: &str, params: &Value) {
        let now = Some(std::time::Instant::now());
        match method {
            "Page.frameRequestedNavigation" => {
                (self.requested_at, self.asked_at) = (now, now);
                self.generation += 1;
                self.url_seq += 1;
            }
            "Page.frameStartedLoading" => {
                // Asked for before: by a request, or by the first of two such
                // events that Chrome may send for one document.
                let shown = self.committed_at.take().is_some();
                if self.requested_at.take().is_none() && shown || self.asked_at.is_none() {
                    self.asked_at = now;
                }
                self.loading = true;
                self.dom_ready = false;
                self.generation += 1;
                self.url_seq += 1;
            }
            "Page.frameNavigated" => {
                self.committed_at = now;
                // The tab's URL changes here, not at the request or the
                // load's start: a crash record taken in between (a slow form
                // POST) held the old URL, and nothing after the commit said
                // it was stale.
                self.url_seq += 1;
                let loader = params.pointer("/frame/loaderId").and_then(Value::as_str);
                self.document = loader.map_or(self.document.wrapping_add(1), document_id);
                let url = params.pointer("/frame/unreachableUrl").and_then(Value::as_str);
                self.missing = url.filter(|url| !url.is_empty()).map(|url| Missing {
                    url: Some(url.to_string()),
                    error: self.failed.take().filter(|(id, _)| *id == self.document).map(|(_, error)| error),
                });
            }
            "Page.frameStoppedLoading" => {
                self.loading = false;
                self.dom_ready = true;
                self.requested_at = None;
            }
            "Page.navigatedWithinDocument" => {
                self.requested_at = None;
                self.url_seq += 1;
            }
            _ => self.dom_ready = true,
        }
    }

    /// A document's own request failed: the one shown came in part (its
    /// server closed the connection early), or one is not coming, and the
    /// browser's error page takes its place. A page that stops its own
    /// loading (`window.stop()`) has what it wants.
    fn document_failed(&mut self, params: &Value) {
        let text = |key: &str| params.get(key).and_then(Value::as_str);
        let (Some(id), Some(error)) = (text("requestId").map(document_id), text("errorText")) else { return };
        if params["canceled"] == true {
            return;
        }
        if self.committed_at.is_some() && self.document == id {
            self.missing = Some(Missing { url: None, error: Some(error.to_string()) });
        }
        self.failed = Some((id, error.to_string()));
    }

    /// The site asked for a login that nobody gave, and the browser's error
    /// page for that is not all here yet.
    pub fn asks_still(&self) -> bool {
        let failed = self.failed.as_ref().map(|(_, error)| error);
        let shown = self.missing.as_ref().and_then(|missing| missing.error.as_ref());
        self.loading && [failed, shown].into_iter().flatten().any(|error| error == "net::ERR_INVALID_AUTH_CREDENTIALS")
    }

    /// Since when the next document is awaited: its load has started, and
    /// the site has not answered. Until it does, Chrome holds back every
    /// command to the page before it.
    pub fn awaited_since(&self) -> Option<std::time::Instant> {
        self.asked_at.filter(|_| self.loading && self.committed_at.is_none())
    }

    /// The tab shows another document than `document`, or is on its way to
    /// one: asked for, or started and not here yet.
    pub fn left(&self, document: u64) -> bool {
        self.document != document || self.leaves()
    }

    /// The tab is on its way to another document.
    pub fn leaves(&self) -> bool {
        // A request that never starts loading (cancelled, 204, download)
        // stops counting after 2 s, as in [`crate::cdp::Page::settle`].
        self.requested_at.is_some_and(|t| t.elapsed() < Duration::from_secs(2))
            || (self.loading && self.committed_at.is_none())
    }
}

/// A fetch/XHR the page sent on its own (as it loaded, on a timer) and open
/// this long may be a long poll or a stream, not data the page is about to
/// render: it stops holding a snapshot, and the URL's later requests of that
/// kind (a long poll's reconnects) don't hold one. The same for any request
/// this long after its response began: a body that keeps coming is a stream.
const LONG_REQUEST: Duration = Duration::from_secs(1);

/// An action's own request holds the snapshot after it this long: an answer
/// in one to three seconds is an ordinary one for a search or a save, and a
/// read before it shows the page as it was, or its placeholder. Past this a
/// request is a long poll, a stream or data slower than a read waits, and
/// the read says that it is open. Which of them its URL's requests are shows
/// in time (see [`Long`]).
pub(crate) const ACTION_LONG_REQUEST: Duration = Duration::from_secs(3);

/// A request that starts this soon after one of the action's own ended is
/// the action's too: a page chains a token's fetch and the data's. One to
/// the URL of a long one is that long poll again.
const ACTION_CHAIN: Duration = Duration::from_millis(250);

/// Data seldom takes longer than this. A request that a read has named is
/// named by the next reads too until then (the last action's own as long as
/// it is open): a read that said nothing would pass for the whole page. One
/// that ends sooner without an answer was cut, and says nothing of how long
/// its URL's answers take.
const DATA_BY: Duration = Duration::from_secs(10);

/// A fetch/XHR in flight.
#[derive(Clone, Debug)]
pub struct Sent {
    pub started: std::time::Instant,
    /// When the long poll it goes on with began; any other's own start.
    pub since: std::time::Instant,
    /// Its method and URL without the query (`POST /collect`).
    pub target: String,
    /// The last action's own (see [`ACTION_REQUEST_WINDOW`]), not the page's.
    pub by_action: bool,
    /// To the page's own site. Most analytics go to another.
    pub own_site: bool,
    /// When its response began: headers in, the body still coming. For a
    /// stream that the page dropped and opened again, when the first one's
    /// did.
    pub answered: Option<std::time::Instant>,
    /// One of a poll's: [`SURE_POLL`] of them came at a steady pace.
    pub poll: bool,
    /// It is one of its URL's [`Long::times`].
    pub counted: bool,
    /// A read that gave up on it has said so.
    pub told: bool,
}

/// See [`NetState::slow_half`].
#[derive(Clone, Copy, Debug)]
struct Half {
    ended: std::time::Instant,
    /// The answer after it has come as well.
    followed: bool,
}

/// How a read's wait for the page's requests ended.
#[derive(Clone, Copy, Debug, Default)]
pub struct Waited {
    /// At its limit: a request that started late in that time is open too,
    /// however short.
    pub out: bool,
    /// After the answers that were coming in (see [`Shared::late_answer`]):
    /// one that still is counts as open.
    pub answers: bool,
}

impl Sent {
    /// Its response has just begun: the data is on its way, or in (a page
    /// may draw it before the browser says the request has ended).
    fn arriving(&self) -> bool {
        self.answered.is_some_and(|t| t.elapsed() < LONG_REQUEST)
    }

    /// Open past the time a read waits for it.
    fn long(&self) -> bool {
        let limit = if self.by_action { ACTION_LONG_REQUEST } else { LONG_REQUEST };
        self.since.elapsed() >= limit || self.answered.is_some_and(|t| t.elapsed() >= LONG_REQUEST)
    }
}

/// What the requests to one method and URL (without the query) say of it once
/// one was open past [`LONG_REQUEST`]. Slow data and a long poll look the same
/// at first, and one URL can serve all of a page's data (GraphQL).
#[derive(Clone, Debug)]
pub struct Long {
    /// How many in a row were open past [`ACTION_LONG_REQUEST`] without an
    /// answer, or were sent again as soon as they had one. Two are a long
    /// poll.
    times: u8,
    /// Only a request that started since then counts as the next of them.
    from: std::time::Instant,
    /// The last one answered, or the last stream dropped. It was data unless
    /// the page sends it again at once.
    last: Option<Ended>,
}

/// A request that is over, or as good as over for the page.
#[derive(Clone, Debug)]
struct Ended {
    sent: Sent,
    at: std::time::Instant,
    /// When the page had its answer. That is where its response began if that
    /// is what took long: the page may draw it then, and an agent that sees
    /// it can act before the browser says that the request has ended.
    had: std::time::Instant,
}

/// A tab's in-flight `fetch`/XHR requests (`Network` events), so a read
/// right after an action can wait for the data it triggered to arrive.
#[derive(Clone, Debug, Default)]
pub struct NetState {
    /// The requests that may hold a snapshot, by request id.
    pub pending: HashMap<String, Sent>,
    /// Methods and URLs (without the query) that the server answered 202/204,
    /// no content (an analytics beacon). Their requests neither hold a
    /// snapshot nor move the quiet clock, as a long poll's don't.
    pub background: HashSet<String>,
    /// Methods and URLs that had a long request (see [`Long`]).
    pub long: HashMap<String, Long>,
    /// Methods and URLs one of whose requests, sent by the page itself, was
    /// open past [`LONG_REQUEST`]: a long poll or slow data, not known
    /// which. The page's own requests there are background traffic; an
    /// action's hold the snapshot after it as any other.
    pub slow: HashSet<String>,
    /// Methods and URLs that answered in whole in under [`LONG_REQUEST`]:
    /// data, so a slow one of these is no long poll, and the page's own
    /// requests there hold a read as any other. When it was: only if no
    /// request there followed at once is it known, since a long poll that
    /// brought a message is sent again.
    pub quick: HashMap<String, Option<std::time::Instant>>,
    /// When one of the page's own to a slow URL last ended. No read waited
    /// for it, but the page may still be drawing what it brought.
    pub slow_ended: Option<std::time::Instant>,
    /// The slow answer that may be the first half of what the page loads (see
    /// [`NetState::slow_answer_goes_on`]), and the addresses that had one on
    /// this page: one that answers slowly again and again is polled.
    slow_half: Option<Half>,
    slow_halves: HashSet<String>,
    /// The pictures on their way, by request id (see [`Shared::pictures`]).
    pictures: HashMap<String, String>,
    /// Background requests in flight, by request id. No wait holds on them,
    /// but a cover over the page may be a loading overlay waiting on one
    /// (see [`Shared::fetching`]), and so may a placeholder (see
    /// [`Shared::may_bring_data`]): a request that was long once (a slow
    /// search) is background on every later visit.
    pub background_pending: HashMap<String, Sent>,
    /// When the last fetch/XHR started or ended, background traffic left
    /// out (see [`NetState::clock_moves`]).
    pub last: Option<std::time::Instant>,
    /// The recent moves of that clock: when, and which method and URL
    /// moved it, by the action's own request or not. A URL found to be
    /// background traffic later (a beacon's 204 arriving after the next
    /// beacon started) is taken out again, whatever order the events came
    /// in.
    pub clock_moves: Vec<(std::time::Instant, String, bool)>,
    /// URL without its query string -> when its last requests started (the
    /// last [`SURE_POLL`]), to tell a poll from data the page is waiting for.
    pub starts: HashMap<String, Vec<std::time::Instant>>,
    /// When any request last ended. One that starts at once follows from its
    /// answer: a page's next data, more often than a poll.
    pub ended_at: Option<std::time::Instant>,
    /// When a `wait` last succeeded on this tab: the agent already synced
    /// with the page then, so a snapshot needs no quiet wait unless a
    /// new request has started since (see [`skip_quiet_wait`]).
    pub synced: Option<std::time::Instant>,
    /// How many non-poll requests had started when that `wait` succeeded.
    pub synced_seq: Option<u64>,
    /// Non-poll requests started on this tab (polls excluded, as in
    /// [`Shared::net_state`]): a new one after the sync means the page
    /// changed after the agent synced with it.
    pub seq: u64,
    /// The request count and navigation generation when the agent's last
    /// action (a click, a key, a fill) started: requests after it, with no
    /// navigation since, are that action's own traffic.
    pub action: Option<(u64, u64)>,
    /// When that action started, or sent its last mouse or key event: it may
    /// have waited for its element first. A request soon after it is the
    /// action's own (a "load more"), however much it looks like a poll.
    pub action_at: Option<std::time::Instant>,
    /// When the last of the action's own requests ended: one that follows
    /// at once is its own too (see [`ACTION_CHAIN`]).
    pub action_request_ended: Option<std::time::Instant>,
    /// Methods and URLs of this document's own requests that a read says
    /// no more: a slow poll's, said once, and one open past [`DATA_BY`].
    pub told: HashSet<String>,
}

impl NetState {
    /// The quiet clock moves: a request to `target` started or ended now.
    fn touch(&mut self, target: &str, by_action: bool) {
        let now = std::time::Instant::now();
        self.clock_moves.retain(|(t, ..)| now.duration_since(*t) < Duration::from_secs(10));
        if self.clock_moves.len() >= 64 {
            self.clock_moves.remove(0);
        }
        self.clock_moves.push((now, target.to_string(), by_action));
        self.recompute_last();
    }

    /// The clock without the moves of what is now known to be background.
    fn recompute_last(&mut self) {
        let counts = |t: &str, by_action: bool| t.is_empty() || !self.is_background(t, by_action);
        self.last = self.clock_moves.iter().filter(|(_, t, by)| counts(t, *by)).map(|(at, ..)| *at).max();
    }

    /// Whether requests to `target` are background traffic: anyone's to a
    /// long poll's or a beacon's URL, the page's own to a slow one that
    /// never was [`NetState::quick`].
    fn is_background(&self, target: &str, by_action: bool) -> bool {
        let quick = || self.quick.get(target).is_some_and(|at| at.is_none_or(|at| at.elapsed() > ACTION_CHAIN));
        self.brings_nothing(target) || (!by_action && self.slow.contains(target) && !quick())
    }

    fn brings_nothing(&self, target: &str) -> bool {
        brings_nothing(&self.background, &self.long, target)
    }

    /// Requests in flight that may still bring data the page renders; one
    /// open past its time ([`Sent::long`]) no longer does, and says so of
    /// its URL.
    fn live_pending(&mut self) -> usize {
        let mut live = 0;
        for sent in self.pending.values_mut() {
            if sent.long() {
                learn(sent, false, &mut self.long, &mut self.slow);
            } else {
                live += 1;
            }
        }
        live
    }

    /// Whether data may still come from a request no wait holds on: the
    /// page's own, open past [`LONG_REQUEST`] now or on an earlier visit,
    /// or the action's own, a stream or to a URL that was a long poll. Not
    /// one open past [`ACTION_LONG_REQUEST`], and not a poll.
    fn may_bring_data(&self) -> bool {
        let recent = |s: &Sent| s.started.elapsed() < ACTION_LONG_REQUEST;
        self.pending.values().any(recent)
            || self.background_pending.values().any(|s| {
                recent(s) && (s.by_action || (self.slow.contains(&s.target) && !self.brings_nothing(&s.target)))
            })
    }

    /// See [`Shared::slow_answer_goes_on`].
    fn slow_answer_goes_on(&self, quiet: Duration, since: impl Fn(std::time::Instant) -> Duration) -> bool {
        let Some(half) = &self.slow_half else { return false };
        let ended = self.last.map_or(half.ended, |last| last.max(half.ended));
        let next = |s: &&Sent| !half.followed && self.slow.contains(&s.target) && !self.brings_nothing(&s.target);
        let mut open = self.pending.values().chain(self.background_pending.values().filter(next));
        // Its own age: one that follows at once may be a long poll again,
        // and then counts from the first (see [`NetState::goes_on`]).
        since(ended) < quiet || open.any(|s| s.started > half.ended && s.started.elapsed() < LONG_REQUEST)
    }

    /// One of the page's own requests to a slow address was answered: the
    /// first there, or the one that follows it.
    fn slow_answer(&mut self, sent: &Sent, now: std::time::Instant) {
        if self.slow_halves.insert(sent.target.clone()) {
            self.slow_half = Some(Half { ended: now, followed: false });
        } else if let Some(half) = self.slow_half.as_mut().filter(|h| !h.followed && sent.started > h.ended) {
            *half = Half { ended: now, followed: true };
        }
    }

    /// The document is gone, and its requests with it: a new one's requests
    /// are not the old one's polls nor its last action's, and a wait on the
    /// old document does not sync the new one.
    fn new_document(&mut self) {
        for (_, mut sent) in self.pending.drain().chain(self.background_pending.drain()) {
            learn(&mut sent, true, &mut self.long, &mut self.slow);
        }
        // Answered, and not sent again before the page went: data.
        self.long.retain(|_, long| long.last.is_none());
        self.quick.values_mut().for_each(|at| *at = None);
        self.slow_ended = None;
        self.slow_half = None;
        self.slow_halves.clear();
        self.pictures.clear();
        self.starts.clear();
        self.synced = None;
        self.synced_seq = None;
        self.action_at = None;
        self.action_request_ended = None;
        self.ended_at = None;
        self.told.clear();
    }

    /// A request ended, `whole` unless it was aborted or failed. `held`: it
    /// was one that may hold a read.
    fn ended(&mut self, mut sent: Sent, held: bool, whole: bool) {
        let now = std::time::Instant::now();
        self.ended_at = Some(now);
        // A stream has no end of its own: the page drops it.
        let stream = sent.answered.filter(|answered| !whole && answered.elapsed() >= LONG_REQUEST);
        let cut = !whole && stream.is_none();
        learn(&mut sent, cut, &mut self.long, &mut self.slow);
        if held && sent.by_action {
            self.action_request_ended = Some(now);
        }
        // A page that needs only the answer's start sends a long poll again
        // before it has ended.
        let again = |s: &Sent| s.target == sent.target && sent.answered.is_some_and(|at| s.started >= at);
        let open = || self.pending.values().chain(self.background_pending.values());
        if whole && !sent.target.is_empty() && sent.since.elapsed() < LONG_REQUEST && !open().any(again) {
            self.quick.entry(sent.target.clone()).or_insert(Some(now));
        }
        // A long poll's end is background too. No read waited for one that
        // was when it started, whatever its URL turned out to be since.
        let unseen = !held && !sent.by_action && self.slow.contains(&sent.target);
        if unseen || self.is_background(&sent.target, sent.by_action) {
            if !self.brings_nothing(&sent.target) {
                self.slow_ended = Some(now);
                if whole {
                    self.slow_answer(&sent, now);
                }
            }
            self.recompute_last();
        } else if held {
            // A read gives up on it after that long, whatever its address
            // was before.
            if whole && !sent.by_action && sent.since.elapsed() >= LONG_REQUEST {
                self.slow_answer(&sent, now);
            }
            self.touch(&sent.target, sent.by_action);
        }
        if !sent.by_action && sent.since.elapsed() >= DATA_BY {
            self.told.insert(sent.target.clone());
        }
        if cut || sent.answered.is_none() || sent.target.is_empty() {
            return;
        }
        let others = self.pending.values().chain(self.background_pending.values());
        let mut beside = others.filter(|s| s.target == sent.target).peekable();
        if beside.peek().is_some() {
            // The next one goes on with it, or it was data: a long poll is
            // sent again once it is answered, not before.
            if !beside.any(|s| s.since == sent.since) {
                self.long.entry(sent.target).and_modify(|long| *long = Long { times: 0, from: now, last: None });
            }
            return;
        }
        let long = sent.since.elapsed() >= LONG_REQUEST;
        let began = |at: &std::time::Instant| stream.is_none() && at.duration_since(sent.started) > at.elapsed();
        let had = sent.answered.filter(began).unwrap_or(now);
        let target = sent.target.clone();
        let last = Some(Ended { sent: Sent { answered: stream, ..sent }, at: now, had });
        if let Some(of) = self.long.get_mut(&target) {
            of.last = last;
        } else if long {
            self.long.insert(target, Long { times: 0, from: now, last });
        }
    }

    /// A request to `target` starts. The long poll it goes on with: the last
    /// request there was long, and the page sends it again as soon as it was
    /// answered (a stream, dropped). After any other start, that was data.
    ///
    /// An action's own first request can follow an answer as closely (its
    /// button came with it), and so can the second of two that it chains. A
    /// long poll's last one was answered after the action began, and was open
    /// before it or for [`ACTION_LONG_REQUEST`].
    fn goes_on(&mut self, target: &str) -> Option<Sent> {
        match self.quick.get_mut(target) {
            Some(Some(at)) if at.elapsed() <= ACTION_CHAIN => drop(self.quick.remove(target)),
            Some(at) => *at = None,
            None => {}
        }
        let ended = self.long.get_mut(target).and_then(|long| long.last.take());
        // A page that needs only the answer's start sends the next one
        // before the last has ended.
        let answered = || {
            let sent = self.pending.values().chain(self.background_pending.values());
            let last = sent.filter(|s| s.target == target && s.arriving()).max_by_key(|s| s.answered)?;
            let at = last.answered?;
            Some(Ended { sent: Sent { answered: None, ..last.clone() }, at, had: at })
        };
        let Ended { sent, at, had } = ended.or_else(answered)?;
        let open = at.duration_since(sent.since);
        let after = |action| had > action && (sent.since < action || open >= ACTION_LONG_REQUEST);
        if at.elapsed() <= ACTION_CHAIN && open >= LONG_REQUEST && self.action_at.is_none_or(after) {
            return Some(sent);
        }
        if let Some(long) = self.long.get_mut(target) {
            (long.times, long.from) = (0, at);
        }
        None
    }
}

/// Whether `target` is known for a beacon's or a long poll's URL.
fn brings_nothing(background: &HashSet<String>, long: &HashMap<String, Long>, target: &str) -> bool {
    background.contains(target) || long.get(target).is_some_and(|long| long.times >= 2)
}

/// What a request's age says of its URL: one the page sent itself, open past
/// [`LONG_REQUEST`], is slow; any past [`ACTION_LONG_REQUEST`] is one more of
/// a long poll's in a row (see [`Long`]). Not one that was `cut`, aborted or
/// its page gone, before [`DATA_BY`]: its answer may have been near.
fn learn(sent: &mut Sent, cut: bool, long: &mut HashMap<String, Long>, slow: &mut HashSet<String>) {
    let age = sent.started.elapsed();
    let cut = cut && age < DATA_BY;
    if sent.target.is_empty() || age < LONG_REQUEST || (sent.counted && !cut) {
        return;
    }
    if !sent.by_action && !slow.contains(&sent.target) {
        slow.insert(sent.target.clone());
    }
    if cut {
        if let Some(long) = long.get_mut(&sent.target).filter(|_| sent.counted) {
            long.times = long.times.saturating_sub(1);
        }
    } else if age >= ACTION_LONG_REQUEST {
        if !long.contains_key(&sent.target) {
            long.insert(sent.target.clone(), Long { times: 0, from: sent.started, last: None });
        }
        // Those sent side by side (a page's slow widgets) count as one.
        if let Some(long) = long.get_mut(&sent.target).filter(|long| sent.started >= long.from) {
            long.times = long.times.saturating_add(1);
            long.from = sent.started + ACTION_LONG_REQUEST;
            sent.counted = true;
        }
    }
}

/// A snapshot may skip the network-quiet wait when a `wait` already synced
/// with the page and no new request has started since, and none is in
/// flight. A request that started before the wait and lands after it is
/// fine: its data is in the DOM by snapshot time. A request that started
/// after the wait is not: the page changed after the sync, so the snapshot
/// waits for quiet as usual. (Polls don't count: they neither start new
/// data nor move the quiet clock.)
pub(crate) fn skip_quiet_wait(synced_seq: Option<u64>, current_seq: u64, pending: usize) -> bool {
    synced_seq.is_some_and(|s| s == current_seq) && pending == 0
}

/// A request to a URL that has already been requested twice or more, at a
/// steady interval (each gap within half to double the one before, between
/// [`POLL_MIN_INTERVAL`] and [`POLL_MAX_INTERVAL`]), is a poll: it neither
/// counts as pending nor moves the quiet clock. `starts` are the earlier
/// starts of that URL, oldest first; `run` is how many it takes, this one
/// included.
fn is_poll(starts: &[std::time::Instant], now: std::time::Instant, run: usize) -> bool {
    let Some(from) = (starts.len() + 1).checked_sub(run) else { return false };
    let at = |i: usize| starts.get(i).copied().unwrap_or(now);
    let gap = |i: usize| at(i + 1).duration_since(at(i));
    (from + 1..starts.len()).all(|i| {
        let before = gap(i - 1);
        (POLL_MIN_INTERVAL..=POLL_MAX_INTERVAL).contains(&before) && gap(i) >= before / 2 && gap(i) <= before * 2
    })
}

/// So many requests at a steady pace are a poll for sure. Three may be data
/// by chance: a read does not wait for the third, but names it when it is
/// open, and waits for one that follows an answer at once.
const SURE_POLL: usize = 6;

/// A page that sends its next request on an answer does so this soon; a poll
/// pauses longer.
const AT_ONCE: Duration = Duration::from_millis(50);

/// The shortest gap between requests that can make them a poll: a burst
/// to one path (a `Promise.all`, a quick chain of pages) is loading, not
/// polling, and must keep the wait.
const POLL_MIN_INTERVAL: Duration = Duration::from_millis(250);

/// The longest gap between requests that still makes them a poll.
const POLL_MAX_INTERVAL: Duration = Duration::from_secs(10);

/// A request that starts this soon after an action is the action's own: an
/// agent pressing "Load more" every few seconds fetches one path at a
/// poll's pace, and its snapshot must wait for each page of results.
const ACTION_REQUEST_WINDOW: Duration = Duration::from_secs(1);

/// Sessions on one browser (forks, or one session across `reset`s) each
/// keep their own routes, HTTP credentials and dialog answer, keyed by the
/// browser context their tabs live in: this key ("" for the default
/// context). A page is registered with the key of the session that opened
/// or attached it.
pub type Scope = String;

/// [`Shared::asked_tabs`] waits this long for the tab. It is there 5 to 30 ms
/// after it was asked for (Chrome 159); one that Chrome blocked never comes.
const ASKED_TAB: std::time::Duration = std::time::Duration::from_secs(2);

/// [`Shared::been`] holds this many sites for each session, the latest.
const SITES_MAX: usize = 1000;

/// localStorage to put back for one site ([`Shared::stored`]).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StoredSite {
    pub origin: String,
    /// `[{ name, value }, …]`, as a storage state has them.
    pub items: Value,
    /// The site has had a page since, and that page the items. They are
    /// kept, as the site was last seen to hold them, for a new browser (a
    /// crash, `show`), which starts without them.
    pub back: bool,
    /// The scripts that put them into the site's first page: (tab's
    /// session id, script identifier).
    pub scripts: Vec<(String, String)>,
}

impl StoredSite {
    /// The script that puts the items into the site's first page.
    pub fn script(&self) -> String {
        format!(
            "(() => {{ if (location.origin !== {}) return; try {{ for (const {{ name, value }} of {}) \
             if (window === top || localStorage.getItem(name) === null) localStorage.setItem(name, value); \
             }} catch (e) {{}} }})()",
            json!(self.origin),
            self.items
        )
    }
}

#[derive(Default)]
pub struct Shared {
    /// The settings of each session, for the tabs its pages open (see
    /// [`super::newtab`]).
    pub new_tabs: Mutex<HashMap<Scope, Arc<NewTab>>>,
    /// Tabs that got them as they opened and wait for their session to take
    /// them in, by target.
    pub dressed: Mutex<HashMap<String, Dressed>>,
    /// Their windows until the first page is in: whether a script has run in
    /// there, and what the tab got.
    pub first_windows: Mutex<HashMap<String, (bool, Arc<NewTab>)>>,
    /// The browser holds new tabs,
    pub holding: AtomicBool,
    /// for this session of the browser (none: the host of a shared one).
    pub holder: OnceLock<String>,
    /// The keys `keydown` holds until their `keyup`, per scope, with the bit
    /// of a modifier (0 for other keys): what comes in between is pressed
    /// with them, in any tab of the session.
    pub held: Mutex<HashMap<Scope, Vec<(String, u32)>>>,
    /// How dialogs are answered, per scope (the default when unset).
    pub policy: Mutex<HashMap<Scope, DialogPolicy>>,
    /// Dialogs answered since the last drain: (scope, `{type, message,
    /// accepted}`).
    pub dialogs: Mutex<Vec<(Scope, Value)>>,
    /// Page session id -> the scope it belongs to.
    pub scopes: Mutex<HashMap<String, Scope>>,
    /// WebMCP tools each page session's frames registered, and the answers
    /// to invocations (by invocation id).
    pub webmcp: Mutex<WebMcp>,
    /// Frame id of a subframe -> the scope of the tab it is in (a download
    /// a subframe starts is that tab's).
    pub frame_scopes: Mutex<HashMap<String, Scope>>,
    /// Page targets opened by a page (they carry an `openerId`), in order:
    /// (target, opener).
    pub opened: Mutex<Vec<(String, String)>>,
    /// Every page target's opener, kept until the target goes (`opened`
    /// is drained when popups are adopted): whose a popup's requests are
    /// before it is a tab (see [`browser_verdict`]).
    pub openers: Mutex<HashMap<String, String>>,
    /// Tabs (targets) that just asked for a page in a tab of its own, and
    /// when: of a tab that a Control, Shift or middle click opened, Chrome
    /// names no opener, but says this right before (see [`Shared::opener_of`]).
    pub asked_tabs: Mutex<Vec<(String, std::time::Instant)>>,
    /// The allowlist's browser-wide interception is on (see
    /// [`Shared::set_intercept_all`]): requests paused with no session are
    /// its, answered by [`browser_verdict`]. `INTERCEPT_SHARED` when other
    /// processes' sessions share the browser.
    pub intercept_all: std::sync::atomic::AtomicU8,
    /// An Electron app (`start --electron`): every page target it opens is
    /// one of its windows, adopted as a tab (an app's new window has no
    /// opener); its DevTools windows are not.
    pub adopt_windows: std::sync::atomic::AtomicBool,
    /// Of those, the `<webview>`s inside an app's windows: tabs a session
    /// can select, never the one it goes on in by itself.
    pub embedded: Mutex<HashSet<String>>,
    /// Page targets that went away (e.g. `window.close()`).
    pub destroyed: Mutex<Vec<String>>,
    /// session id -> target id, registered when a tab is attached. A page
    /// target's main frame id equals its target id.
    pub sessions: Mutex<HashMap<String, String>>,
    pub nav: Mutex<HashMap<String, NavState>>,
    pub net: Mutex<HashMap<String, NetState>>,
    /// Lightpanda: one page target per process, dialogs answered from an
    /// armed response, popups opened as frames that are not targets.
    pub single_target: AtomicBool,
    /// The browser's name as messages say it ("Chrome", "Edge",
    /// "Lightpanda"), set where navigera launched it or knows its binary
    /// (see [`Shared::engine_name`]).
    pub engine: std::sync::OnceLock<&'static str>,
    /// session id -> the dialog response armed there (Lightpanda).
    pub armed: Mutex<HashMap<String, DialogPolicy>>,
    /// Top-level frames a page opened that are not tabs (Lightpanda's
    /// `target=_blank` / `window.open`), in order: (frame id, url).
    pub popups: Mutex<Vec<(String, String)>>,
    /// Lightpanda 1.0.10+: the popups attached as they opened, until they
    /// go (closed when one is followed in the tab): (target, session,
    /// opener target).
    pub popup_targets: Mutex<Vec<(String, String, String)>>,
    /// Of those, the urls of the ones whose navigation the opener's
    /// `--allow-domains` refuses: Lightpanda sent their first request
    /// itself, outside the tab's interception (see [`note_popup`]).
    pub popups_refused: Mutex<Vec<String>>,
    /// Frames announced by `Page.frameAttached` (iframes): not popups.
    pub child_frames: Mutex<HashSet<String>>,
    /// Events the watcher has handled (see [`Shared::caught_up`]).
    pub processed: std::sync::atomic::AtomicU64,
    /// Console, exceptions and network requests per tab.
    pub logs: Mutex<super::logs::Logs>,
    /// localStorage to put back, per scope and site (`state load`, and a
    /// session that goes on in another browser). Once for each site: its
    /// first page gets the items by a script, and the scripts go when that
    /// page is there. Left in place they would undo a sign-out, by putting
    /// back on the next page what the last one had removed.
    pub stored: Mutex<HashMap<Scope, Vec<StoredSite>>>,
    /// The sites (origins) each session's tabs have been on, the latest last:
    /// the browser keeps the localStorage of those no tab shows any more.
    pub been: Mutex<HashMap<Scope, Vec<String>>>,
    /// Tabs (session ids) that get an empty page for every request, and are
    /// no tab of any session: to read a site's localStorage without asking
    /// the site for anything.
    pub empty_pages: Mutex<HashSet<String>>,
    /// Files the pages downloaded (`downloads`, `wait --download`).
    pub downloads: Mutex<super::downloads::Downloads>,
    /// `route` rules per scope, first match wins; requests matching none
    /// continue.
    pub routes: Mutex<HashMap<Scope, Vec<Route>>>,
    /// A session's domain allowlist, per scope (see `crate::domains`):
    /// checked before any route rule, on every request-stage pause.
    pub allow: Mutex<HashMap<Scope, crate::domains::DomainPolicy>>,
    /// Requests the allowlist refused, per scope: (scope, denied host,
    /// count, when most recently refused). Hosts only, never URLs: a
    /// refused URL's query is not recorded anywhere.
    pub denied: Mutex<Vec<(Scope, String, u64, std::time::Instant)>>,
    /// Per scope, what a site that asks for a name and password gets.
    pub logins: Mutex<HashMap<Scope, SignIn>>,
    /// Chrome's own windows for that, where nobody can type into them.
    pub login_windows: LoginWindows,
    /// Several sessions share this browser (`BrowserSession::fork`): each
    /// takes only the tabs its own tabs opened or closed.
    pub forked: std::sync::atomic::AtomicBool,
    /// Whether the engine refuses side effects under `throwOnSideEffect`:
    /// 0 not asked yet, else [`SIDE_EFFECTS_CHECKED`] or [`SIDE_EFFECTS_RUN`]
    /// (see `BrowserSession::evaluate_read`).
    pub side_effects: std::sync::atomic::AtomicU8,
    /// How the engine's dialogs are answered: [`DIALOGS_NATIVE`] (it
    /// announces each and waits for the answer: Chrome, and every browser
    /// navigera did not start as a CDP server), [`DIALOGS_ASK`] (not known
    /// yet) or [`DIALOGS_PAGE`] (its own answer at once and tell no one:
    /// navigera's page-side functions answer instead, see [`arm_dialog`]).
    pub dialogs_mode: std::sync::atomic::AtomicU8,
    /// The engine announced the dialog [`arm_dialog`] opened to ask.
    pub dialog_probe_seen: AtomicBool,
    /// Page-side dialogs: page session id -> its new-document script.
    pub dialog_scripts: Mutex<HashMap<String, String>>,
    /// Whether the engine's layout follows the page: [`LAYOUT_LIVE`]
    /// (Chrome, and every browser navigera did not start as a CDP server),
    /// [`LAYOUT_ASK`] (not known yet) or [`LAYOUT_SHOT`] (it keeps the
    /// layout it first built until a screenshot: see [`ask_layout`]).
    pub layout_mode: std::sync::atomic::AtomicU8,
    /// Whether the engine's accessibility tree holds what an open shadow
    /// root shows: [`AX_SHADOW_TREE`] (Chrome, and every browser navigera
    /// did not start as a CDP server), [`AX_SHADOW_ASK`] (not known yet) or
    /// [`AX_SHADOW_PAGE`] (it leaves shadow roots out: see [`ask_ax_shadow`]).
    pub ax_shadow_mode: std::sync::atomic::AtomicU8,
    /// The engine answered `Accessibility.getFullAXTree` for a frame with
    /// the tree of the page around it (Obscura 0.2.9 reads no `frameId`):
    /// no frame's tree is asked for again.
    pub ax_ignores_frames: AtomicBool,
    /// Whether the engine's mouse events reach an element inside a shadow
    /// root: [`PRESS_SHADOW_ENGINE`] (Chrome, and every browser navigera
    /// did not start as a CDP server), [`PRESS_SHADOW_ASK`] (not known yet)
    /// or [`PRESS_SHADOW_PAGE`] (its press stops at the host: see
    /// [`ask_press_shadow`]).
    pub press_shadow_mode: std::sync::atomic::AtomicU8,
}

/// [`Shared::press_shadow_mode`]: the engine's press reaches into shadow roots.
pub const PRESS_SHADOW_ENGINE: u8 = 0;
/// [`Shared::press_shadow_mode`]: a CDP server engine, not asked yet.
pub const PRESS_SHADOW_ASK: u8 = 1;
/// [`Shared::press_shadow_mode`]: the engine's mouse events go to
/// `document.elementFromPoint`, the shadow host, never the element inside
/// (Obscura 0.2.7, `Input.dispatchMouseEvent`). A click on an element in
/// a shadow root gets its events from the page, once its checks passed.
pub const PRESS_SHADOW_PAGE: u8 = 2;

/// [`Shared::ax_shadow_mode`]: the engine's tree has shadow roots in it.
pub const AX_SHADOW_TREE: u8 = 0;
/// [`Shared::ax_shadow_mode`]: a CDP server engine, not asked yet.
pub const AX_SHADOW_ASK: u8 = 1;
/// [`Shared::ax_shadow_mode`]: the engine's tree is the top document's
/// light DOM only (Obscura 0.2.7: `Accessibility.getFullAXTree` walks
/// the document's children, never a shadow root, and answers the top
/// document's tree whatever `frameId` it is given). `ax` lists what open
/// shadow roots and same-origin frames hold from the page, as on Lightpanda.
pub const AX_SHADOW_PAGE: u8 = 2;

/// [`Shared::layout_mode`]: the layout follows the page (the default).
pub const LAYOUT_LIVE: u8 = 0;
/// [`Shared::layout_mode`]: a CDP server engine, not asked yet.
pub const LAYOUT_ASK: u8 = 1;
/// [`Shared::layout_mode`]: the engine keeps the layout it built at the
/// first geometry read until a screenshot (Moli before 1.1.28): an element a
/// script adds afterwards has no box, no `innerText` and no hit. A 1x1
/// screenshot lays the page out again (Moli 1.1.27 on ubuntu-24.04:
/// 1.7 ms on 19 nodes, 157 ms on 4,505; a whole-page shot 56 / 236 ms).
pub const LAYOUT_SHOT: u8 = 2;

/// [`Shared::dialogs_mode`]: the engine announces dialogs (the default).
pub const DIALOGS_NATIVE: u8 = 0;
/// [`Shared::dialogs_mode`]: a CDP server engine, not asked yet.
pub const DIALOGS_ASK: u8 = 1;
/// [`Shared::dialogs_mode`]: the engine's own dialogs answer at once and
/// raise no event (Obscura 0.2.7: `confirm()` false, `prompt()` null).
pub const DIALOGS_PAGE: u8 = 2;

/// The message of the dialog that asks an engine whether it announces
/// dialogs; answered unseen, never reported.
const DIALOG_PROBE: &str = "navigera: is this dialog announced?";
/// The binding navigera's page-side dialog functions report through.
const DIALOG_BINDING: &str = "__navigeraDialog";
/// Page-side dialogs kept until a response reports them: a page that calls
/// the binding in a loop costs this many, not memory without bound.
const PAGE_DIALOGS_MAX: usize = 256;
/// A page-side dialog's message, at most (a char boundary at or below).
const PAGE_DIALOG_MESSAGE_MAX: usize = 16 * 1024;

/// [`Shared::side_effects`]: the engine refuses them (V8: Chrome, Moli).
pub const SIDE_EFFECTS_CHECKED: u8 = 1;
/// [`Shared::side_effects`]: the engine runs what it is asked to check
/// (Obscura 0.2.7).
pub const SIDE_EFFECTS_RUN: u8 = 2;

/// What the `WebMCP` domain reported.
#[derive(Default)]
pub struct WebMcp {
    pub tools: HashMap<String, Vec<Value>>,
    pub responses: HashMap<String, Value>,
}

/// What a `route` does with the requests its pattern matches.
#[derive(Clone, Debug, PartialEq)]
pub enum RouteAction {
    Abort,
    Fulfill {
        status: u16,
        headers: Vec<(String, String)>,
        body_base64: String,
    },
    /// Answer from recorded HAR entries: the first unused entry with the
    /// request's method and URL, then the last one (a page that polls keeps
    /// getting the final answer). Requests with no entry abort or continue.
    Har {
        entries: Vec<HarEntry>,
        not_found_continue: bool,
    },
    /// Let the request reach the server, then change its response:
    /// `set_headers` (an empty value removes the header) and byte
    /// replacements in the body, in order.
    Modify {
        set_headers: Vec<(String, String)>,
        replace: Vec<(String, String)>,
    },
}

/// One recorded response a `route --har` rule can answer with.
#[derive(Clone, Debug, PartialEq)]
pub struct HarEntry {
    pub method: String,
    pub url: String,
    /// 0: the recorded request failed; replayed as a failure.
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body_base64: String,
    pub used: bool,
}

impl RouteAction {
    /// Modify rules act on responses; every other rule on requests.
    pub fn at_response(&self) -> bool {
        matches!(self, RouteAction::Modify { .. })
    }

    /// How `route` lists the rule.
    pub fn describe(&self) -> String {
        match self {
            RouteAction::Abort => "abort".into(),
            RouteAction::Fulfill { status, .. } => format!("fulfill {status}"),
            RouteAction::Har { entries, not_found_continue } => format!(
                "har ({} entries, {} replayed; others {})",
                entries.len(),
                entries.iter().filter(|e| e.used).count(),
                if *not_found_continue { "continue" } else { "abort" }
            ),
            RouteAction::Modify { set_headers, replace } => {
                format!("modify ({} headers, {} replacements)", set_headers.len(), replace.len())
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Route {
    /// Glob over the full URL: `*` any run, `?` one character.
    pub pattern: String,
    pub action: RouteAction,
    pub hits: u64,
}

/// `*`/`?` glob match (the syntax of CDP's `Fetch` url patterns).
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let (p, t): (Vec<char>, Vec<char>) = (pattern.chars().collect(), text.chars().collect());
    let (mut pi, mut ti, mut star, mut mark) = (0, 0, None, 0);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// What to do with a paused request.
#[derive(Debug, PartialEq)]
enum Answer {
    /// One CDP call: (method, params).
    Send(&'static str, Value),
    /// Fetch the real response's body, change it, fulfill with the result.
    Modify { set_headers: Vec<(String, String)>, replace: Vec<(String, String)> },
    /// A domain-allowlist refusal: `Fetch.failRequest`, and never the
    /// `Fetch.continueRequest` fallback below. A denial that cannot be
    /// delivered leaves the request paused (blocked, not leaked).
    Deny { request_id: String, host: String },
}

fn fulfill(request_id: &str, status: u16, headers: &[(String, String)], body_base64: &str) -> Answer {
    Answer::Send(
        "Fetch.fulfillRequest",
        json!({
            "requestId": request_id,
            "responseCode": status,
            "responseHeaders": headers.iter().map(|(k, v)| json!({ "name": k, "value": v })).collect::<Vec<_>>(),
            "body": body_base64,
        }),
    )
}

/// The domain-allowlist verdict for a paused request, before any route
/// rule: a scope with no policy is unaffected, but a session nobody
/// registered (no scope to attribute the request to) is denied whenever
/// any policy exists anywhere: an unknown session must never inherit the
/// default scope's lack of a policy.
fn policy_verdict(shared: &Shared, session: &str, url: &str, frame_id: &str, resource_type: &str) -> Option<String> {
    use crate::domains::refusal_host;
    let scopes = shared.scopes.lock().unwrap();
    let scope = scopes.get(session).cloned();
    drop(scopes);
    let policy = match &scope {
        Some(scope) => shared.allow.lock().unwrap().get(scope).cloned(),
        // Unknown session: fail closed if any session is allowlisted.
        None => {
            if shared.allow.lock().unwrap().is_empty() {
                return None;
            }
            let host = refusal_host(url);
            if host.is_empty() {
                return None; // no host to check (about/blob/data): not a leak
            }
            return Some(host);
        }
    };
    let policy = policy?;
    if policy.docs_only {
        // Only top-level navigation is checked: a Document request for the
        // tab's main frame (its frame id is the target id). A Document
        // request with no frame id cannot be shown to be a subframe, so it
        // is checked too; every other request passes.
        let main = shared.sessions.lock().unwrap().get(session).cloned().unwrap_or_default();
        let top = resource_type == "Document" && (frame_id.is_empty() || frame_id == main);
        if !top {
            return None;
        }
    }
    if policy.allows_url(url) {
        None
    } else {
        let host = refusal_host(url);
        Some(if host.is_empty() { "unknown host".to_string() } else { host })
    }
}

/// [`Shared::intercept_all`]: off, on in a browser of this process's own,
/// on in a shared browser.
pub const INTERCEPT_OFF: u8 = 0;
pub const INTERCEPT_OWN: u8 = 1;
pub const INTERCEPT_SHARED: u8 = 2;

/// The scope of the tab a frame belongs to: a tab's main frame (its id is
/// the target's), one of its subframes, or a popup a tab opened, through
/// openers (a popup's first requests go out before it is adopted as a
/// tab, and a popup's own popup later still). None when no tab of this
/// process is shown to have made the frame.
/// The bool: the frame is a main frame (a tab's or a popup's).
fn frame_owner(shared: &Shared, frame_id: &str) -> Option<(Scope, bool)> {
    if frame_id.is_empty() {
        return None;
    }
    let tab_scope = |frame: &str| {
        let session = shared.sessions.lock().unwrap().iter().find(|(_, t)| *t == frame).map(|(s, _)| s.clone())?;
        shared.scopes.lock().unwrap().get(&session).cloned()
    };
    if let Some(scope) = tab_scope(frame_id) {
        return Some((scope, true));
    }
    if let Some(scope) = shared.frame_scopes.lock().unwrap().get(frame_id).cloned() {
        return Some((scope, false));
    }
    // A popup's main frame: its opener's scope, wherever the chain of
    // openers reaches a tab.
    let mut frame = frame_id.to_string();
    for _ in 0..16 {
        frame = shared.openers.lock().unwrap().get(&frame).cloned()?;
        if let Some(scope) = tab_scope(&frame) {
            return Some((scope, true));
        }
    }
    None
}

/// The verdict on a request the browser-wide interception paused (no
/// session: popups before they are tabs, workers, any target navigera has
/// not attached to): the refused host and the scopes it counts for, or
/// None to let it go on. The tab's own interception checks again; the same
/// policy gives the same answer, so a refusal is counted once.
///
/// A request no tab is shown to have made is refused, in a browser of this
/// process's own, when every session here has an allowlist and none allows
/// it; in a shared browser it may be another process's, and goes on.
fn browser_verdict(shared: &Shared, url: &str, frame_id: &str, resource_type: &str) -> Option<(String, Vec<Scope>)> {
    use crate::domains::refusal_host;
    let document = resource_type == "Document";
    let host_of = || {
        let host = refusal_host(url);
        if host.is_empty() {
            "unknown host".to_string()
        } else {
            host
        }
    };
    if let Some((scope, top)) = frame_owner(shared, frame_id) {
        let policy = shared.allow.lock().unwrap().get(&scope).cloned()?;
        if policy.docs_only && !(document && top) {
            return None;
        }
        return (!policy.allows_url(url)).then(|| (host_of(), vec![scope]));
    }
    if shared.intercept_all.load(Ordering::Relaxed) != INTERCEPT_OWN {
        return None;
    }
    let allow = shared.allow.lock().unwrap();
    if allow.is_empty() {
        return None;
    }
    let scopes: HashSet<Scope> = shared.scopes.lock().unwrap().values().cloned().collect();
    if scopes.iter().any(|s| !allow.contains_key(s)) {
        return None;
    }
    // A document with no tab to show it is a subframe: checked, like a
    // top-level one (docs-only fails closed on what it cannot place).
    let checked: Vec<_> = allow.iter().filter(|(_, p)| !p.docs_only || document).collect();
    if checked.is_empty() || checked.iter().any(|(_, p)| p.allows_url(url)) {
        return None;
    }
    if refusal_host(url).is_empty() {
        return None; // no host to check (about/blob/data): not a leak
    }
    Some((host_of(), checked.into_iter().map(|(s, _)| s.clone()).collect()))
}

/// Count a refusal of `host` for `scope` (before the answer is sent, so a
/// denial counts even if delivering it fails).
fn record_denial(shared: &Shared, scope: Scope, host: &str) {
    let mut denied = shared.denied.lock().unwrap();
    match denied.iter_mut().find(|(s, h, _, _)| *s == scope && *h == host) {
        Some((_, _, n, at)) => {
            *n += 1;
            *at = std::time::Instant::now();
        }
        None => denied.push((scope, host.to_string(), 1, std::time::Instant::now())),
    }
}

/// Remove scripts that run on new documents: (tab's session id, identifier).
pub(crate) fn remove_scripts(client: &CdpClient, scripts: Vec<(String, String)>) {
    for (session, id) in scripts {
        let params = json!({ "identifier": id });
        client.post_harmless("Page.removeScriptToEvaluateOnNewDocument", params, Some(&session));
    }
}

/// A WebSocket or a WebTransport: Chrome announces it and never pauses it.
/// Where the session's context is closed to its list ([`crate::domains`]),
/// one to another host fails there, and counts as refused, so that `denied`
/// names what to add for the page to work.
fn note_unpaused(shared: &Shared, params: &Value, session: &str) {
    let url = params.get("url").and_then(Value::as_str).unwrap_or("");
    let scope = shared.scope_of(session);
    if shared.allow_policy(&scope).is_some_and(|list| list.closed && !list.allows_url(url)) {
        record_denial(shared, scope, &crate::domains::refusal_host(url));
    }
}

/// The answer to a paused request. `at_response`: paused at the response
/// stage (only `Modify` rules ask for that).
// The paused request's fields, not a bundle worth naming: the callers are
// one event handler and its tests.
#[allow(clippy::too_many_arguments)]
fn route_answer(
    shared: &Shared,
    session: &str,
    request_id: &str,
    method: &str,
    url: &str,
    at_response: bool,
    frame_id: &str,
    resource_type: &str,
) -> Answer {
    let go_on = || Answer::Send("Fetch.continueRequest", json!({ "requestId": request_id }));
    let fail =
        || Answer::Send("Fetch.failRequest", json!({ "requestId": request_id, "errorReason": "BlockedByClient" }));
    if let Some(host) = policy_verdict(shared, session, url, frame_id, resource_type) {
        // Recorded before the answer is sent, so a denial counts even if
        // delivering it fails (and the request then stays paused, never
        // continued).
        let scope = shared.scopes.lock().unwrap().get(session).cloned().unwrap_or_default();
        record_denial(shared, scope, &host);
        return Answer::Deny { request_id: request_id.to_string(), host };
    }
    let scope = shared.scope_of(session);
    let mut routes = shared.routes.lock().unwrap();
    let Some(route) = routes
        .get_mut(&scope)
        .and_then(|rs| rs.iter_mut().find(|r| r.action.at_response() == at_response && glob_match(&r.pattern, url)))
    else {
        return go_on();
    };
    route.hits += 1;
    match &mut route.action {
        RouteAction::Abort => fail(),
        RouteAction::Fulfill { status, headers, body_base64 } => fulfill(request_id, *status, headers, body_base64),
        RouteAction::Har { entries, not_found_continue } => {
            let same = |e: &HarEntry| e.method.eq_ignore_ascii_case(method) && e.url == url;
            let pick = entries.iter().position(|e| !e.used && same(e)).or_else(|| entries.iter().rposition(same));
            match pick {
                Some(i) => {
                    let e = &mut entries[i];
                    e.used = true;
                    if e.status == 0 {
                        fail()
                    } else {
                        fulfill(request_id, e.status, &e.headers, &e.body_base64)
                    }
                }
                None if *not_found_continue => go_on(),
                None => fail(),
            }
        }
        RouteAction::Modify { set_headers, replace } => {
            Answer::Modify { set_headers: set_headers.clone(), replace: replace.clone() }
        }
    }
}

/// A login for a paused request to take along (see [`SignIn::carry`]):
/// what `Fetch.continueRequest` needs besides its id.
fn login_for(shared: &Shared, session: &str, params: &Value) -> Option<(&'static str, Value)> {
    let scope = shared.scope_of(session);
    let mut logins = shared.logins.lock().unwrap();
    let logins = logins.get_mut(&scope)?;
    let text = |at: &str| params.pointer(at).and_then(Value::as_str).unwrap_or("");
    let headers = params.pointer("/request/headers").and_then(Value::as_object)?;
    // The page's own header comes first.
    if headers.keys().any(|name| name.eq_ignore_ascii_case("authorization")) {
        return None;
    }
    let url = text("/request/url");
    // What a page loads with tags, a browser asks for with a login.
    let by_tag = matches!(text("/resourceType"), "Document" | "Image" | "Stylesheet" | "Script" | "Media");
    let strange = !by_tag && !shared.logs.lock().unwrap().is_by_its_site(session, text("/networkId"), url);
    let asks = shared.asks();
    Some(match logins.carry(asks, url, asks.request(text("/requestId"), url), strange)? {
        Carry::Address(url) => ("url", json!(url)),
        Carry::Header(login) => {
            let all = headers.iter().map(|(k, v)| json!({ "name": k, "value": v }));
            ("headers", all.chain([json!({ "name": "Authorization", "value": login })]).collect())
        }
    })
}

/// Every occurrence of `from` in `body` replaced by `to`.
fn replace_bytes(body: &[u8], from: &[u8], to: &[u8]) -> Vec<u8> {
    if from.is_empty() {
        return body.to_vec();
    }
    let mut out = Vec::with_capacity(body.len());
    let mut i = 0;
    while i < body.len() {
        if body[i..].starts_with(from) {
            out.extend_from_slice(to);
            i += from.len();
        } else {
            out.push(body[i]);
            i += 1;
        }
    }
    out
}

/// The response headers a modified response is fulfilled with. The body
/// navigera hands back is decoded and may have changed length, so the
/// original encoding and length go.
fn modified_headers(original: &Value, set_headers: &[(String, String)]) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = original
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|h| Some((h.get("name")?.as_str()?.to_string(), h.get("value")?.as_str()?.to_string())))
        .filter(|(k, _)| !k.eq_ignore_ascii_case("content-length") && !k.eq_ignore_ascii_case("content-encoding"))
        .collect();
    for (k, v) in set_headers {
        out.retain(|(name, _)| !name.eq_ignore_ascii_case(k));
        if !v.is_empty() {
            out.push((k.clone(), v.clone()));
        }
    }
    out
}

/// Fulfill a response-stage request with its real response, changed.
async fn modify_response(
    client: &CdpClient,
    session: Option<&str>,
    params: &Value,
    set_headers: &[(String, String)],
    replace: &[(String, String)],
) -> anyhow::Result<()> {
    use base64::Engine as _;
    let id = params.get("requestId").and_then(Value::as_str).unwrap_or("");
    let status = params.get("responseStatusCode").and_then(Value::as_u64).unwrap_or(200);
    let headers = modified_headers(params.get("responseHeaders").unwrap_or(&Value::Null), set_headers);
    let mut body = Vec::new();
    // A redirect has no body to change; its headers still can.
    if !(300..400).contains(&status) {
        let r =
            client.send("Fetch.getResponseBody", json!({ "requestId": id }), session, Duration::from_secs(10)).await?;
        let raw = r.get("body").and_then(Value::as_str).unwrap_or("");
        body = if r.get("base64Encoded").and_then(Value::as_bool).unwrap_or(false) {
            base64::engine::general_purpose::STANDARD.decode(raw)?
        } else {
            raw.as_bytes().to_vec()
        };
        for (from, to) in replace {
            body = replace_bytes(&body, from.as_bytes(), to.as_bytes());
        }
    }
    let mut answer = json!({
        "requestId": id,
        "responseCode": status,
        "responseHeaders": headers.iter().map(|(k, v)| json!({ "name": k, "value": v })).collect::<Vec<_>>(),
        "body": base64::engine::general_purpose::STANDARD.encode(&body),
    });
    if let Some(phrase) = params.get("responseStatusText").and_then(Value::as_str).filter(|p| !p.is_empty()) {
        answer["responsePhrase"] = json!(phrase);
    }
    client.send("Fetch.fulfillRequest", answer, session, Duration::from_secs(10)).await?;
    Ok(())
}

impl Shared {
    /// The browser's name as messages say it: "the browser" for one that
    /// was not named (a browser navigera attached to).
    pub fn engine_name(&self) -> &'static str {
        self.engine.get().copied().unwrap_or("the browser")
    }

    /// What this browser does when a site asks for a name and password.
    pub fn asks(&self) -> Asks {
        match self.engine_name() {
            _ if self.is_single_target() => Asks::Anew,
            "Moli" => Asks::Always,
            "Obscura" => Asks::Never,
            _ => Asks::Once,
        }
    }

    pub fn register(&self, session_id: &str, target_id: &str, scope: &str) {
        self.sessions.lock().unwrap().insert(session_id.to_string(), target_id.to_string());
        self.scopes.lock().unwrap().insert(session_id.to_string(), scope.to_string());
    }

    /// The tab a page event is about: navigera's session on it, and its main
    /// frame. By the frame when the event's session is not navigera's:
    /// Obscura has one of its own on each tab, and tells that one alone of a
    /// load that comes between two commands (a form sent by a click).
    fn tab_of(&self, session: &str, frame: Option<&str>) -> Option<(String, String)> {
        let sessions = self.sessions.lock().unwrap();
        let theirs = || sessions.iter().find(|(_, main)| Some(main.as_str()) == frame);
        sessions.get_key_value(session).or_else(theirs).map(|(s, main)| (s.clone(), main.clone()))
    }

    /// The scope a page session belongs to ("" when unknown).
    pub fn scope_of(&self, session_id: &str) -> Scope {
        self.scopes.lock().unwrap().get(session_id).cloned().unwrap_or_default()
    }

    /// The tab that opened a new page target: the one it names, or the one
    /// that asked for a tab right before it came, in the same context ("":
    /// none; the user's own new tab in an attached browser).
    fn opener_of(&self, info: &Value) -> String {
        let text = |key: &str| info.get(key).and_then(Value::as_str).unwrap_or("");
        let (named, context) = (text("openerId"), text("browserContextId"));
        let mut asked = self.asked_tabs.lock().unwrap();
        asked.retain(|(_, at)| at.elapsed() < ASKED_TAB);
        let in_context = |target: &str| {
            let sessions = self.sessions.lock().unwrap();
            let session = sessions.iter().find(|(_, t)| *t == target).map(|(s, _)| s.as_str());
            session.is_some_and(
                |s| matches!(self.scopes.lock().unwrap().get(s), Some(scope) if scope.is_empty() || scope == context),
            )
        };
        let at = asked.iter().position(|(tab, _)| if named.is_empty() { in_context(tab) } else { tab == named });
        match at.map(|at| asked.remove(at)) {
            Some((tab, _)) => tab,
            None => named.to_string(),
        }
    }

    /// The keys held in the session that a tab belongs to (see [`Shared::held`]).
    pub fn held_keys(&self, session_id: &str) -> Vec<(String, u32)> {
        self.held.lock().unwrap().get(&self.scope_of(session_id)).cloned().unwrap_or_default()
    }

    /// From now on these are held.
    pub fn hold_keys(&self, session_id: &str, keys: Vec<(String, u32)>) {
        self.held.lock().unwrap().insert(self.scope_of(session_id), keys);
    }

    /// What `Fetch.enable` takes for the tabs of `scope`: a pause for exactly
    /// the addresses that a rule, a login or a site that asked for one names
    /// (all of them for a login that is for any site). Other requests never
    /// wait on navigera. None: nothing is to pause.
    pub fn fetch_params(&self, scope: &str) -> Option<Value> {
        let logins = self.logins.lock().unwrap().get(scope).map(|s| s.patterns()).unwrap_or_default();
        // An allowlist pauses every request at the request stage, whatever
        // the routes say: removing all routes must not disable it.
        let allowlisted = self.allow.lock().unwrap().contains_key(scope);
        // Modify rules pause at the response stage; the rest at the request
        // stage.
        let routes = self.routes.lock().unwrap();
        let rules = routes.get(scope).into_iter().flatten();
        let mut at_request: Vec<&str> =
            rules.clone().filter(|r| !r.action.at_response()).map(|r| r.pattern.as_str()).collect();
        at_request.extend(logins.iter().map(String::as_str));
        if allowlisted || logins.iter().any(|p| p == "*") {
            at_request = vec!["*"];
        }
        let mut patterns: Vec<_> = at_request.iter().map(|p| json!({ "urlPattern": p })).collect();
        patterns.extend(
            rules
                .filter(|r| r.action.at_response())
                .map(|r| json!({ "urlPattern": r.pattern, "requestStage": "Response" })),
        );
        // A request that pauses anyway can be asked about at no cost.
        let asks = !logins.is_empty() || self.login_windows.is_nobody_there();
        (!patterns.is_empty()).then(|| json!({ "patterns": patterns, "handleAuthRequests": asks }))
    }

    /// A site asks for a login that the session `scope` doesn't have, and
    /// nobody can type one: from now on its requests pause, in the tabs that
    /// are open too (see [`SignIn::asks`]).
    pub fn site_asks(&self, client: &CdpClient, scope: &str, site: &str) {
        if !self.logins.lock().unwrap().entry(scope.to_string()).or_default().asks(site) {
            return;
        }
        let Some(params) = self.fetch_params(scope) else { return };
        // One lock at a time: an event of a helper's tab, on another thread,
        // takes these two the other way round.
        let scopes = self.scopes.lock().unwrap();
        let tabs: Vec<_> = scopes.iter().filter(|(_, of)| *of == scope).map(|(session, _)| session.clone()).collect();
        drop(scopes);
        for session in tabs.iter().filter(|session| !self.login_windows.is_helper(session)) {
            client.post_harmless("Fetch.enable", params.clone(), Some(session));
        }
    }

    /// The session `scope` is to hear of a request that `site` asked about
    /// ([`signin::Unanswered`]).
    pub fn tell_login(&self, scope: &str, site: &str, what: String, stuck: bool) {
        let new = signin::Unanswered { site: site.to_string(), what, stuck };
        self.logins.lock().unwrap().entry(scope.to_string()).or_default().tell(new);
    }

    /// How dialogs in `scope` are answered.
    pub fn policy_for(&self, scope: &str) -> DialogPolicy {
        self.policy.lock().unwrap().get(scope).cloned().unwrap_or_default()
    }

    /// The domain allowlist of `scope`, if one is set.
    pub fn allow_policy(&self, scope: &str) -> Option<crate::domains::DomainPolicy> {
        self.allow.lock().unwrap().get(scope).cloned()
    }

    /// Set (or clear) the domain allowlist of `scope`.
    pub fn set_allow_policy(&self, scope: &str, policy: Option<crate::domains::DomainPolicy>) {
        let mut allow = self.allow.lock().unwrap();
        match policy {
            Some(p) => allow.insert(scope.to_string(), p),
            None => allow.remove(scope),
        };
    }

    /// The host most recently refused for `scope` at or after `since`,
    /// for naming a failed navigation (a redirect's denial names the
    /// redirect target, not the URL the navigation started from). A denial
    /// older than the navigation is never attributed to it, so a route
    /// rule's abort is not misreported as an allowlist refusal.
    pub fn last_denied_since(&self, scope: &str, since: std::time::Instant) -> Option<String> {
        self.denied
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find(|(s, _, _, at)| *s == scope && *at >= since)
            .map(|(_, h, _, _)| h.clone())
    }

    /// Refused hosts of `scope`, most-refused first: (host, count).
    pub fn denied_summary(&self, scope: &str) -> Vec<(String, u64)> {
        let mut out: Vec<(String, u64)> = self
            .denied
            .lock()
            .unwrap()
            .iter()
            .filter(|(s, _, _, _)| s == scope)
            .map(|(_, h, n, _)| (h.clone(), *n))
            .collect();
        out.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
        out
    }

    /// A session goes on in another browser (a crash, `show`, `hide`): its
    /// routes, credentials, dialog answer and stored localStorage come along
    /// from `old`, what was known on the connection to the one before.
    pub fn take_settings(&self, old: &Shared, from: &str, to: &str) {
        fn copy<T: Clone>(map: &Mutex<HashMap<Scope, T>>, old: &Mutex<HashMap<Scope, T>>, from: &str, to: &str) {
            let value = old.lock().unwrap().get(from).cloned();
            if let Some(value) = value {
                map.lock().unwrap().insert(to.to_string(), value);
            }
        }
        copy(&self.routes, &old.routes, from, to);
        let logins = old.logins.lock().unwrap().get(from).map(|s| s.anew());
        if let Some(logins) = logins {
            self.logins.lock().unwrap().insert(to.to_string(), logins);
        }
        copy(&self.policy, &old.policy, from, to);
        copy(&self.stored, &old.stored, from, to);
        // The new browser has had none of it yet.
        for site in self.stored.lock().unwrap().get_mut(to).into_iter().flatten() {
            (site.back, site.scripts) = (false, Vec::new());
        }
    }

    /// A session moved to a new browser context (`reset`): its routes,
    /// credentials and dialog answer go with it; `keep: false` drops them.
    pub fn move_scope(&self, from: &str, to: &str, keep: bool) {
        // Storage to put back is storage from before, not a setting.
        self.stored.lock().unwrap().remove(from);
        self.been.lock().unwrap().remove(from);
        self.new_tabs.lock().unwrap().remove(from);
        self.held.lock().unwrap().remove(from);
        fn mv<T>(map: &Mutex<HashMap<Scope, T>>, from: &str, to: &str, keep: bool) {
            let mut m = map.lock().unwrap();
            if let Some(v) = m.remove(from) {
                if keep {
                    m.insert(to.to_string(), v);
                }
            }
        }
        mv(&self.routes, from, to, keep);
        let logins = self.logins.lock().unwrap().remove(from).filter(|_| keep);
        if let Some(logins) = logins {
            self.logins.lock().unwrap().insert(to.to_string(), logins.anew());
        }
        mv(&self.policy, from, to, keep);
        mv(&self.allow, from, to, keep);
        {
            let mut denied = self.denied.lock().unwrap();
            if keep {
                for (s, _, _, _) in denied.iter_mut().filter(|(s, _, _, _)| *s == from) {
                    *s = to.to_string();
                }
            } else {
                denied.retain(|(s, _, _, _)| *s != from);
            }
        }
        {
            let mut frames = self.frame_scopes.lock().unwrap();
            if keep {
                for s in frames.values_mut().filter(|s| *s == from) {
                    *s = to.to_string();
                }
            } else {
                frames.retain(|_, s| s != from);
            }
        }
        // A session's downloads stay its own across `reset`; `reset --all`
        // forgets them (the files stay where they are).
        let mut downloads = self.downloads.lock().unwrap();
        // The new context has its directory already (set before the move).
        downloads.dirs.remove(from);
        if keep {
            for d in downloads.items.iter_mut().filter(|d| d.scope == from) {
                d.scope = to.to_string();
            }
        } else {
            downloads.items.retain(|d| d.scope != from);
        }
        drop(downloads);
        // Dialogs not reported yet still are, to the same session; after
        // `reset --all` there are none, as in a new session.
        let mut dialogs = self.dialogs.lock().unwrap();
        if keep {
            for (s, _) in dialogs.iter_mut().filter(|(s, _)| s == from) {
                *s = to.to_string();
            }
        } else {
            dialogs.retain(|(s, _)| s != from);
        }
        drop(dialogs);
        // The old tabs' sessions follow along only when what they held does:
        // after `reset --all`, an event of an old tab still on its way (a
        // dialog answered just before) belongs to no one, not to the new
        // session.
        if keep {
            let mut scopes = self.scopes.lock().unwrap();
            for s in scopes.values_mut().filter(|s| *s == from) {
                *s = to.to_string();
            }
        }
    }

    /// `origins` of a storage state are to be put back, in place of what
    /// earlier ones said of the same sites. Returns the scripts of those,
    /// to remove.
    pub fn store(&self, scope: &str, origins: &[Value]) -> Vec<(String, String)> {
        let mut stored = self.stored.lock().unwrap();
        let sites = stored.entry(scope.to_string()).or_default();
        let mut gone = Vec::new();
        for o in origins {
            let origin = o["origin"].as_str().unwrap_or_default().to_string();
            if let Some(at) = sites.iter().position(|s| s.origin == origin) {
                gone.append(&mut sites.remove(at).scripts);
            }
            sites.push(StoredSite { origin, items: o["localStorage"].clone(), ..Default::default() });
        }
        gone
    }

    /// `scope` has a page of `origin`, so its stored items are back.
    /// Returns the scripts that did it, to remove.
    pub fn stored_is_back(&self, scope: &str, origin: &str) -> Vec<(String, String)> {
        let mut stored = self.stored.lock().unwrap();
        let site = stored.get_mut(scope).and_then(|sites| sites.iter_mut().find(|s| s.origin == origin));
        site.map_or_else(Vec::new, |site| {
            site.back = true;
            std::mem::take(&mut site.scripts)
        })
    }

    /// The sites a loaded storage state names that `scope` has had no page
    /// of since, so that the browser hasn't got their items yet.
    pub fn stored_waiting(&self, scope: &str) -> Vec<(String, Value)> {
        let stored = self.stored.lock().unwrap();
        let waiting = stored.get(scope).into_iter().flatten().filter(|site| !site.back);
        waiting.map(|site| (site.origin.clone(), site.items.clone())).collect()
    }

    /// A tab of `scope` is on a page of `origin`.
    fn is_on(&self, scope: &str, origin: &str) {
        if !origin.starts_with("http") {
            return;
        }
        let mut been = self.been.lock().unwrap();
        let sites = been.entry(scope.to_string()).or_default();
        if sites.last().is_some_and(|last| last == origin) {
            return;
        }
        sites.retain(|site| site != origin);
        if sites.len() >= SITES_MAX {
            sites.remove(0);
        }
        sites.push(origin.to_string());
    }

    /// The sites that tabs of `scope` have been on, the latest first.
    pub fn sites_been(&self, scope: &str) -> Vec<String> {
        self.been.lock().unwrap().get(scope).into_iter().flatten().rev().cloned().collect()
    }

    /// The sites that tabs of `scope` are on, and what these hold now: that
    /// is what a new browser gets, for a site whose items are back. One that
    /// holds nothing any more (a sign-out) gets nothing.
    pub fn stored_holds(&self, scope: &str, read: &[String], origins: &[Value]) {
        let mut stored = self.stored.lock().unwrap();
        let Some(sites) = stored.get_mut(scope) else { return };
        sites.retain_mut(|site| {
            if !site.back || !read.contains(&site.origin) {
                return true;
            }
            let now = origins.iter().find(|o| o["origin"] == site.origin.as_str());
            site.items = now.map(|o| o["localStorage"].clone()).unwrap_or_default();
            now.is_some()
        });
    }

    /// What puts back the items of the sites that `scope` has not been on
    /// yet, for the tab of `session`, which may have some of it: (site,
    /// script).
    pub fn stored_scripts(&self, scope: &str, session: &str) -> Vec<(String, String)> {
        let stored = self.stored.lock().unwrap();
        let sites = stored.get(scope).into_iter().flatten();
        sites
            .filter(|site| !site.back && site.scripts.iter().all(|(tab, _)| tab != session))
            .map(|site| (site.origin.clone(), site.script()))
            .collect()
    }

    /// A tab has the script of [`Shared::stored_scripts`] for `origin`.
    /// Returns it, to remove, when a tab has come to the site meanwhile.
    pub fn stored_script_is_in(&self, scope: &str, origin: &str, script: (String, String)) -> Vec<(String, String)> {
        let mut stored = self.stored.lock().unwrap();
        match stored.get_mut(scope).and_then(|all| all.iter_mut().find(|s| s.origin == origin)) {
            Some(site) if !site.back => {
                site.scripts.push(script);
                Vec::new()
            }
            _ => vec![script],
        }
    }

    /// Whether the session `scope` has anything for a new tab. Where nobody
    /// can answer a login window, that is an eye on its first requests too.
    pub fn gives(&self, scope: &str) -> bool {
        self.login_windows.is_nobody_there()
            || self.new_tabs.lock().unwrap().contains_key(scope)
            || self.stored.lock().unwrap().get(scope).is_some_and(|sites| sites.iter().any(|site| !site.back))
    }

    /// A session closed (a fork): what its scope held goes with it.
    pub fn drop_scope(&self, scope: &str) {
        self.new_tabs.lock().unwrap().remove(scope);
        self.stored.lock().unwrap().remove(scope);
        self.been.lock().unwrap().remove(scope);
        self.routes.lock().unwrap().remove(scope);
        self.logins.lock().unwrap().remove(scope);
        self.policy.lock().unwrap().remove(scope);
        self.held.lock().unwrap().remove(scope);
        self.allow.lock().unwrap().remove(scope);
        self.denied.lock().unwrap().retain(|(s, _, _, _)| s != scope);
        self.dialogs.lock().unwrap().retain(|(s, _)| s != scope);
        {
            let mut downloads = self.downloads.lock().unwrap();
            downloads.items.retain(|d| d.scope != scope);
            downloads.dirs.remove(scope);
        }
        self.frame_scopes.lock().unwrap().retain(|_, s| s != scope);
        self.scopes.lock().unwrap().retain(|_, s| s != scope);
    }

    pub fn unregister(&self, session_id: &str) {
        self.login_windows.forget(session_id);
        self.first_windows.lock().unwrap().remove(session_id);
        self.sessions.lock().unwrap().remove(session_id);
        self.scopes.lock().unwrap().remove(session_id);
        self.nav.lock().unwrap().remove(session_id);
        self.net.lock().unwrap().remove(session_id);
        self.dialog_scripts.lock().unwrap().remove(session_id);
    }

    /// (fetch/XHR requests in flight, when the last one started or ended).
    /// Requests open past their time ([`LONG_REQUEST`], an action's own
    /// [`ACTION_LONG_REQUEST`]) are taken for long polls or streams, not data
    /// the page is about to render: they don't count.
    pub fn net_state(&self, session_id: &str) -> (usize, Option<std::time::Instant>) {
        self.net.lock().unwrap().get_mut(session_id).map(|n| (n.live_pending(), n.last)).unwrap_or((0, None))
    }

    /// Take what the document before the tab's present one fetched out of its
    /// quiet clock.
    pub fn quiet_from_commit(&self, session_id: &str) {
        let Some(committed) = self.nav_state(session_id).committed_at else { return };
        if let Some(net) = self.net.lock().unwrap().get_mut(session_id) {
            net.clock_moves.retain(|(at, ..)| *at > committed);
            net.last = net.last.filter(|at| *at > committed);
        }
    }

    /// Data requests in flight that started in the last 10 s, long ones
    /// and those to URLs known as background included: whether a cover over
    /// the page may be a loading overlay about to go (a click waits for one;
    /// see `Page::click`).
    pub fn fetching(&self, session_id: &str) -> usize {
        let recent = |s: &&Sent| s.started.elapsed() < Duration::from_secs(10);
        let net = self.net.lock().unwrap();
        net.get(session_id)
            .map(|n| n.pending.values().chain(n.background_pending.values()).filter(recent).count())
            .unwrap_or(0)
    }

    /// Whether data the page is waiting for may still come from a request
    /// [`Shared::net_state`] does not count (see [`NetState::may_bring_data`]).
    pub fn may_bring_data(&self, session_id: &str) -> bool {
        self.net.lock().unwrap().get(session_id).is_some_and(NetState::may_bring_data)
    }

    /// Whether a response has begun and not ended (see [`Sent::arriving`]).
    pub fn arriving(&self, session_id: &str) -> bool {
        let net = self.net.lock().unwrap();
        net.get(session_id).is_some_and(|n| n.pending.values().chain(n.background_pending.values()).any(Sent::arriving))
    }

    /// What a read whose wait is over may have come too early for: whether an
    /// answer is coming in, and when the last one ended that no wait counted,
    /// or that came `since` the wait was over.
    pub fn late_answer(
        &self,
        session_id: &str,
        since: Option<std::time::Instant>,
    ) -> (bool, Option<std::time::Instant>) {
        let net = self.net.lock().unwrap();
        let Some(state) = net.get(session_id) else { return (false, None) };
        let slow = |s: &&Sent| state.slow.contains(&s.target) && !state.brings_nothing(&s.target);
        let coming = state.pending.values().chain(state.background_pending.values().filter(slow)).any(Sent::arriving);
        (coming, state.slow_ended.max(state.last.filter(|last| since.is_none_or(|since| *last > since))))
    }

    /// Whether a read has to wait on after a slow answer to one of the page's
    /// own requests: it came less than `quiet` ago, or a request followed it
    /// and is open, or was answered less than `quiet` ago. A page may load
    /// the rest of a list some time after its first half, however long that
    /// took. Only after the first slow answer of an address on the page, and
    /// the one that follows it: a long poll's come again and again.
    /// `since` is the time since a moment, as the wait counts it.
    pub fn slow_answer_goes_on(
        &self,
        session_id: &str,
        quiet: Duration,
        since: impl Fn(std::time::Instant) -> Duration,
    ) -> bool {
        self.net.lock().unwrap().get(session_id).is_some_and(|state| state.slow_answer_goes_on(quiet, since))
    }

    /// The addresses of the pictures that a tab is loading, whatever shows
    /// them: an `<img>`, a style's background, a video's poster, or nothing.
    pub fn pictures(&self, session_id: &str) -> Vec<String> {
        self.net.lock().unwrap().get(session_id).map(|n| n.pictures.values().cloned().collect()).unwrap_or_default()
    }

    /// The requests a read has given up on: (method and URL without the
    /// query, how long it has been open), oldest first, several to one URL
    /// as one. `waited` is how its wait for them ended.
    ///
    /// The next read says them again: the last action's own as long as they
    /// are open, others until [`DATA_BY`]. The page's own to a URL that was
    /// slow before count, as no read waited for them; its slow polls once. An
    /// action's to a long poll's URL count only while the page shows a
    /// `placeholder`.
    ///
    /// `tell`: they are said now. Else this only asks which would be.
    pub fn given_up(&self, session_id: &str, placeholder: bool, waited: Waited, tell: bool) -> Vec<(String, Duration)> {
        let mut net = self.net.lock().unwrap();
        let Some(state) = net.get_mut(session_id) else { return Vec::new() };
        let NetState { pending, background_pending, background, long, slow, told, action_at, .. } = state;
        let brings_nothing = |s: &Sent| brings_nothing(background, long, &s.target);
        let awaited = |s: &Sent| match brings_nothing(s) {
            true => placeholder && s.by_action,
            false => s.by_action || !s.poll || slow.contains(&s.target),
        };
        let again = |s: &Sent| {
            (s.by_action && action_at.is_some_and(|at| s.since >= at))
                || (s.since.elapsed() < DATA_BY && (s.by_action || !brings_nothing(s)))
        };
        let mut open: Vec<&mut Sent> = pending
            .values_mut()
            .filter(|s| waited.out || s.long())
            .chain(background_pending.values_mut().filter(|s| awaited(s)))
            .filter(|s| !s.target.is_empty() && (waited.answers || !s.arriving()))
            .filter(|s| if s.told { again(s) } else { s.by_action || !told.contains(&s.target) })
            .collect();
        open.sort_by_key(|s| s.started);
        let mut seen = HashSet::new();
        let mut said = Vec::new();
        for sent in open {
            sent.told |= tell;
            if tell && sent.poll {
                told.insert(sent.target.clone());
            }
            if seen.insert(sent.target.clone()) {
                said.push((sent.target.clone(), sent.started.elapsed()));
            }
        }
        said
    }

    /// (Requests started, requests in flight) on this tab, for the
    /// snapshot skip check: the first is the sequence a `wait` records.
    pub fn net_seq_pending(&self, session_id: &str) -> (u64, usize) {
        self.net.lock().unwrap().get_mut(session_id).map(|n| (n.seq, n.live_pending())).unwrap_or((0, 0))
    }

    /// An action is about to run on this tab (see [`NetState::action`]).
    pub fn mark_action(&self, session_id: &str, nav_generation: u64) {
        let mut net = self.net.lock().unwrap();
        let state = net.entry(session_id.to_string()).or_default();
        state.action = Some((state.seq, nav_generation));
        state.action_at = Some(std::time::Instant::now());
    }

    /// The action's mouse or key event goes out now (see
    /// [`NetState::action_at`]).
    pub fn action_acts(&self, session_id: &str) {
        let mut net = self.net.lock().unwrap();
        if let Some(at) = net.get_mut(session_id).and_then(|state| state.action_at.as_mut()) {
            *at = std::time::Instant::now();
        }
    }

    /// Has the last action's own traffic started (a request since it, no
    /// navigation since)? Then the snapshot after it waits for those
    /// requests and a short settle, not the whole quiet window, which is
    /// there for traffic that hasn't started yet (a debounced search, a
    /// page's data fetch after it loads).
    pub fn action_traffic_seen(&self, session_id: &str, nav_generation: u64) -> bool {
        let net = self.net.lock().unwrap();
        net.get(session_id).and_then(|n| n.action.map(|a| (a, n.seq))).is_some_and(
            |((seq_then, generation_then), seq_now)| seq_now > seq_then && generation_then == nav_generation,
        )
    }

    /// The request sequence a `wait` last recorded on this tab, if any.
    pub fn synced_seq(&self, session_id: &str) -> Option<u64> {
        self.net.lock().unwrap().get(session_id).and_then(|n| n.synced_seq)
    }

    /// A `wait` just succeeded on this tab: remember how many requests had
    /// started, so the next snapshot can skip its quiet wait while no new
    /// request starts.
    pub fn mark_network_synced(&self, session_id: &str) {
        if let Some(n) = self.net.lock().unwrap().get_mut(session_id) {
            n.synced = Some(std::time::Instant::now());
            n.synced_seq = Some(n.seq);
        }
    }

    /// Seed a freshly attached tab's navigation state: its load may have
    /// started before we attached (a popup), so no start event will come.
    /// Events that arrive later update it as usual. `loader`: its document's
    /// loader id. `unreachable`: the address that failed, where it shows the
    /// browser's own error page.
    pub fn seed_nav(
        &self,
        session_id: &str,
        ready_state: &str,
        pending_url: bool,
        loader: Option<&str>,
        unreachable: Option<&str>,
    ) {
        let mut nav = self.nav.lock().unwrap();
        let state = nav.entry(session_id.to_string()).or_default();
        if state.document == 0 {
            state.document = loader.map_or(0, document_id);
            state.missing = unreachable.map(|url| Missing { url: Some(url.to_string()), error: None });
        }
        if state.generation > 0 {
            return; // events already arrived after attach: they're newer
        }
        match (pending_url, ready_state) {
            // Still on the initial about:blank, the real URL not committed.
            (true, _) => {
                state.loading = true;
                state.dom_ready = false;
                state.committed_at = None;
            }
            (false, "loading") => {
                state.loading = true;
                state.dom_ready = false;
                state.committed_at = Some(std::time::Instant::now());
            }
            _ => state.dom_ready = true,
        }
        state.generation = 1;
    }

    pub fn nav_state(&self, session_id: &str) -> NavState {
        self.nav.lock().unwrap().get(session_id).cloned().unwrap_or_default()
    }

    /// What a page did that its own scripts can't watch from the inside,
    /// as counters: navigations, dialogs, tabs and popups it opened,
    /// downloads. A click compares them before and after (requests are
    /// judged apart: see `Page::click_effect`).
    pub fn activity(&self, session_id: &str) -> [u64; 5] {
        let scope = self.scope_of(session_id);
        [
            self.nav_state(session_id).generation,
            self.dialogs.lock().unwrap().iter().filter(|(s, _)| *s == scope).count() as u64,
            self.opened_in(&scope),
            self.popups.lock().unwrap().len() as u64,
            self.downloads.lock().unwrap().items.iter().filter(|d| d.scope == scope).count() as u64,
        ]
    }

    /// Tabs opened in `scope`: by one of its tabs, or by no tab (an app's
    /// window). On a shared browser the other sessions' popups are seen
    /// too; a click there must not count as this session's.
    fn opened_in(&self, scope: &str) -> u64 {
        let sessions = self.sessions.lock().unwrap();
        let scopes = self.scopes.lock().unwrap();
        let in_scope = |opener: &str| {
            opener.is_empty()
                || sessions.iter().any(|(s, t)| t == opener && scopes.get(s).is_some_and(|sc| sc == scope))
        };
        self.opened.lock().unwrap().iter().filter(|(_, opener)| in_scope(opener)).count() as u64
    }

    /// Mark a navigation we started ourselves as in flight, so ops issued
    /// right after a `goto --wait commit` don't race it.
    pub fn mark_loading(&self, session_id: &str) {
        let mut nav = self.nav.lock().unwrap();
        let state = nav.entry(session_id.to_string()).or_default();
        state.loading = true;
        state.dom_ready = false;
    }

    /// The error of the `goto` that asked for the document of `loader` says
    /// why it does not come: the browser's error page, which takes its place
    /// some time later, is no news.
    pub fn nav_told(&self, session_id: &str, loader: &str) {
        let mut nav = self.nav.lock().unwrap();
        nav.entry(session_id.to_string()).or_default().told = Some(document_id(loader));
    }

    /// The dialogs answered in `scope` since the last call; other scopes'
    /// stay for their sessions.
    pub fn take_dialogs(&self, scope: &str) -> Vec<Value> {
        let mut all = self.dialogs.lock().unwrap();
        let (taken, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut *all).into_iter().partition(|(s, _)| s == scope);
        *all = kept;
        taken.into_iter().map(|(_, d)| d).collect()
    }

    pub fn take_opened(&self) -> Vec<(String, String)> {
        std::mem::take(&mut *self.opened.lock().unwrap())
    }

    /// The opened tabs whose opener `mine` claims; the others stay for the
    /// session they belong to.
    pub fn take_opened_by(&self, mine: impl Fn(&str) -> bool) -> Vec<(String, String)> {
        let mut all = self.opened.lock().unwrap();
        let (taken, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut *all).into_iter().partition(|(_, o)| mine(o));
        *all = kept;
        taken
    }

    pub fn take_destroyed(&self) -> Vec<String> {
        std::mem::take(&mut *self.destroyed.lock().unwrap())
    }

    /// The closed tabs `mine` claims; the others stay.
    pub fn take_destroyed_by(&self, mine: impl Fn(&str) -> bool) -> Vec<String> {
        let mut all = self.destroyed.lock().unwrap();
        let (taken, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut *all).into_iter().partition(|t| mine(t));
        *all = kept;
        taken
    }

    /// URLs of the popups opened since the last call.
    pub fn take_popups(&self) -> Vec<String> {
        std::mem::take(&mut *self.popups.lock().unwrap()).into_iter().map(|(_, url)| url).collect()
    }

    /// Wait (at most `max`) until the watcher has handled every event that
    /// arrived before now. An engine that reports a dialog or a popup just
    /// before its command's response (Lightpanda) would otherwise have the
    /// op return before the watcher logged it.
    pub fn caught_up(&self, client: &CdpClient, max: Duration) -> bool {
        let target = client.events_sent();
        let deadline = std::time::Instant::now() + max;
        while self.processed.load(Ordering::SeqCst) < target {
            if std::time::Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_micros(200));
        }
        true
    }

    /// [`Shared::caught_up`] for a task of the engine's own runtime, which
    /// must not sleep there.
    pub async fn catch_up(&self, client: &CdpClient, max: Duration) {
        let target = client.events_sent();
        let deadline = std::time::Instant::now() + max;
        while self.processed.load(Ordering::SeqCst) < target && std::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }

    /// The watcher has not yet handled every event that arrived: no wait,
    /// where [`Shared::caught_up`] sleeps until it has.
    pub fn behind(&self, client: &CdpClient) -> bool {
        self.processed.load(Ordering::SeqCst) < client.events_sent()
    }

    pub fn is_single_target(&self) -> bool {
        self.single_target.load(Ordering::Relaxed)
    }
}

/// Arm the session's dialog policy where it has to be in place before a
/// dialog opens: on Lightpanda, where a dialog takes the response armed
/// beforehand (one armed response covers one dialog), and on an engine
/// whose own dialogs answer at once and tell no one (Obscura 0.2.7), where
/// navigera's page-side functions answer per the policy and report each.
/// Chrome waits for the answer: the watcher sends it then.
pub async fn arm_dialog(client: &CdpClient, shared: &Shared, session: &str) {
    if !shared.is_single_target() {
        ask_layout(client, shared, session).await;
        ask_ax_shadow(client, shared, session).await;
        ask_press_shadow(client, shared, session).await;
        if page_dialogs(client, shared, session).await {
            install_page_dialogs(client, shared, session).await;
        }
        return;
    }
    let policy = shared.policy_for(&shared.scope_of(session));
    let mut params = json!({ "accept": policy.accept });
    if let Some(text) = &policy.prompt_text {
        params["promptText"] = json!(text);
    }
    let armed = client.send("LP.handleJavaScriptDialog", params, Some(session), Duration::from_secs(10)).await;
    let mut map = shared.armed.lock().unwrap();
    match armed {
        Ok(_) => map.insert(session.to_string(), policy),
        // An engine without the LP domain dismisses every dialog.
        Err(_) => map.remove(session),
    };
}

/// Whether `session`'s engine needs page-side dialogs, asked once per
/// browser (only of a CDP server engine: [`DIALOGS_ASK`]). A `confirm` that
/// is a browser's own operation (no `prototype`: not a constructor) is
/// taken as is, with no dialog opened. Any other is called: a dialog the
/// engine announces is answered by the watcher, unseen; one it answers by
/// itself with no event is a stub (Obscura 0.2.7's `function () { return
/// false; }`). Any failure keeps the engine's dialogs as they are, and
/// nothing is asked again.
async fn page_dialogs(client: &CdpClient, shared: &Shared, session: &str) -> bool {
    match shared.dialogs_mode.load(Ordering::Relaxed) {
        DIALOGS_ASK => {}
        mode => return mode == DIALOGS_PAGE,
    }
    shared.dialog_probe_seen.store(false, Ordering::SeqCst);
    let started = std::time::Instant::now();
    let asked = client
        .send(
            "Runtime.evaluate",
            json!({ "expression": dialog_probe_expression(), "returnByValue": true }),
            Some(session),
            Duration::from_secs(5),
        )
        .await;
    crate::timing::record("dialog_probe", started);
    // An announced dialog comes before the answer of the eval that opened
    // it; the watcher, a task of its own, may still be on its way to it.
    let deadline = tokio::time::Instant::now() + Duration::from_millis(250);
    while shared.behind(client) && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    crate::timing::record("dialog_probe_wait", started);
    // null: the browser's own `confirm`, not called.
    let called =
        asked.is_ok_and(|r| r.get("exceptionDetails").is_none() && r.pointer("/result/value") == Some(&json!(false)));
    let page = called && !shared.dialog_probe_seen.load(Ordering::SeqCst);
    shared.dialogs_mode.store(if page { DIALOGS_PAGE } else { DIALOGS_NATIVE }, Ordering::Relaxed);
    crate::timing::log(&format!("[dialogs] {}", if page { "page-side" } else { "the engine's" }));
    page
}

/// Whether `session`'s engine keeps its first layout until a screenshot,
/// asked once per browser (only of a CDP server engine: [`LAYOUT_ASK`]),
/// with its first tab: a 10 px box added after a geometry read has no
/// width there, and has it after a 1x1 screenshot. Where it has no width
/// either way, nothing navigera sends would help: the layout is taken as
/// it is. Any failure does the same, and nothing is asked again.
async fn ask_layout(client: &CdpClient, shared: &Shared, session: &str) {
    if shared.layout_mode.load(Ordering::Relaxed) != LAYOUT_ASK {
        return;
    }
    const WAIT: Duration = Duration::from_secs(5);
    let started = std::time::Instant::now();
    let width = |r: anyhow::Result<Value>| r.ok().and_then(|r| r.pointer("/result/value").and_then(Value::as_f64));
    let eval = |expression: &str| {
        client.send("Runtime.evaluate", json!({ "expression": expression, "returnByValue": true }), Some(session), WAIT)
    };
    let mut mode = LAYOUT_LIVE;
    if let Some(w) = width(eval(LAYOUT_PROBE_ADD).await) {
        if w < 1.0 {
            let shot = client.send("Page.captureScreenshot", layout_shot_params(), Some(session), WAIT).await;
            if shot.is_ok() && width(eval(LAYOUT_PROBE_TAKE).await).is_some_and(|w| w >= 1.0) {
                mode = LAYOUT_SHOT;
            }
        }
    }
    // Taken out whatever was answered (no-op once taken).
    let _ = eval(LAYOUT_PROBE_TAKE).await;
    shared.layout_mode.store(mode, Ordering::Relaxed);
    crate::timing::record("layout_probe", started);
    crate::timing::log(&format!("[layout] {}", if mode == LAYOUT_SHOT { "kept until a screenshot" } else { "live" }));
}

/// Whether `session`'s engine puts what an open shadow root shows in its
/// accessibility tree, asked once per browser (only of a CDP server engine:
/// [`AX_SHADOW_ASK`]), with its first tab: a button named
/// [`AX_SHADOW_PROBE`] in an open shadow root, then the engine's tree,
/// searched for that name. Any failure leaves the tree as it is
/// ([`AX_SHADOW_TREE`]), and nothing is asked again.
async fn ask_ax_shadow(client: &CdpClient, shared: &Shared, session: &str) {
    if shared.ax_shadow_mode.load(Ordering::Relaxed) != AX_SHADOW_ASK {
        return;
    }
    const WAIT: Duration = Duration::from_secs(5);
    let started = std::time::Instant::now();
    let eval = |expression: String| {
        client.send("Runtime.evaluate", json!({ "expression": expression, "returnByValue": true }), Some(session), WAIT)
    };
    let name = json!(AX_SHADOW_PROBE);
    let added = eval(format!(
        "(() => {{ const made = !document.documentElement; \
         if (made) document.appendChild(document.createElement('html')); \
         const r = document.body || document.documentElement; \
         if (!r.attachShadow) return false; const h = document.createElement('div'); \
         const b = document.createElement('button'); b.textContent = {name}; \
         h.attachShadow({{ mode: 'open' }}).appendChild(b); r.appendChild(h); \
         Object.defineProperty(window, '__nvAxProbe', {{ value: [h, made], configurable: true, enumerable: false }}); \
         return true; }})()"
    ))
    .await;
    let mut mode = AX_SHADOW_TREE;
    if added.is_ok_and(|r| r.pointer("/result/value") == Some(&json!(true))) {
        // An engine that keeps its first layout builds the tree from it.
        if shared.layout_mode.load(Ordering::Relaxed) == LAYOUT_SHOT {
            let _ = client.send("Page.captureScreenshot", layout_shot_params(), Some(session), WAIT).await;
        }
        if let Ok(tree) = client.send("Accessibility.getFullAXTree", json!({}), Some(session), WAIT).await {
            if !tree.to_string().contains(AX_SHADOW_PROBE) {
                mode = AX_SHADOW_PAGE;
            }
        }
    }
    let _ = eval(
        "(() => { const p = window.__nvAxProbe; if (!p) return; delete window.__nvAxProbe; \
         const r = p[0].parentNode; p[0].remove(); if (p[1] && r) r.remove(); })()"
            .to_string(),
    )
    .await;
    shared.ax_shadow_mode.store(mode, Ordering::Relaxed);
    crate::timing::record("ax_shadow_probe", started);
    crate::timing::log(&format!(
        "[ax] shadow roots {}",
        if mode == AX_SHADOW_PAGE { "listed from the page" } else { "in the engine's tree" }
    ));
}

/// Whether `session`'s engine delivers a press to an element inside an
/// open shadow root, asked once per browser (only of a CDP server engine:
/// [`PRESS_SHADOW_ASK`]), with its first tab, before any page of the
/// user's is in it: a 40 px button in a shadow root fixed at the top left,
/// a press and release at its centre, and whether the button heard the
/// press. Any failure leaves the engine's press as it is
/// ([`PRESS_SHADOW_ENGINE`]), and nothing is asked again.
async fn ask_press_shadow(client: &CdpClient, shared: &Shared, session: &str) {
    if shared.press_shadow_mode.load(Ordering::Relaxed) != PRESS_SHADOW_ASK {
        return;
    }
    const WAIT: Duration = Duration::from_secs(5);
    let started = std::time::Instant::now();
    let eval = |expression: &str| {
        client.send("Runtime.evaluate", json!({ "expression": expression, "returnByValue": true }), Some(session), WAIT)
    };
    let added = eval(
        "(() => { const made = !document.documentElement; \
         if (made) document.appendChild(document.createElement('html')); \
         const r = document.body || document.documentElement; \
         if (!r.attachShadow) return false; const h = document.createElement('div'); \
         h.style.cssText = 'position:fixed;left:0;top:0;width:40px;height:40px;margin:0;padding:0;z-index:2147483647'; \
         const b = document.createElement('button'); \
         b.style.cssText = 'display:block;width:40px;height:40px;margin:0;padding:0;border:0'; \
         const heard = []; b.addEventListener('mousedown', () => heard.push(1)); \
         h.attachShadow({ mode: 'open' }).appendChild(b); r.appendChild(h); \
         Object.defineProperty(window, '__nvPressProbe', { value: [h, made, heard], configurable: true, enumerable: false }); \
         return true; })()",
    )
    .await;
    let mut mode = PRESS_SHADOW_ENGINE;
    if added.is_ok_and(|r| r.pointer("/result/value") == Some(&json!(true))) {
        // An engine that keeps its first layout hit-tests with it.
        if shared.layout_mode.load(Ordering::Relaxed) == LAYOUT_SHOT {
            let _ = client.send("Page.captureScreenshot", layout_shot_params(), Some(session), WAIT).await;
        }
        let mut pressed = true;
        for kind in ["mousePressed", "mouseReleased"] {
            let params = json!({ "type": kind, "x": 20, "y": 20, "button": "left", "buttons": 1, "clickCount": 1 });
            pressed &= client.send("Input.dispatchMouseEvent", params, Some(session), WAIT).await.is_ok();
        }
        let heard = eval("(() => { const p = window.__nvPressProbe; return p ? p[2].length > 0 : null; })()").await;
        if pressed && heard.is_ok_and(|r| r.pointer("/result/value") == Some(&json!(false))) {
            mode = PRESS_SHADOW_PAGE;
        }
    }
    let _ = eval(
        "(() => { const p = window.__nvPressProbe; if (!p) return; delete window.__nvPressProbe; \
         const r = p[0].parentNode; p[0].remove(); if (p[1] && r) r.remove(); })()",
    )
    .await;
    shared.press_shadow_mode.store(mode, Ordering::Relaxed);
    crate::timing::record("press_shadow_probe", started);
    crate::timing::log(&format!(
        "[click] in shadow roots: {}",
        if mode == PRESS_SHADOW_PAGE { "events from the page" } else { "the engine's press" }
    ));
}

/// See [`ask_ax_shadow`]: the probe button's name.
const AX_SHADOW_PROBE: &str = "navigera-ax-shadow-probe";

/// See [`ask_layout`]: a geometry read, then a 10 px box added to the
/// document element, and its width.
const LAYOUT_PROBE_ADD: &str = "(() => { const r = document.documentElement; if (!r) return null; \
     r.getBoundingClientRect(); const d = document.createElement('div'); \
     d.style.cssText = 'display:block;width:10px;height:10px'; r.appendChild(d); \
     Object.defineProperty(window, '__nvLayProbe', { value: d, configurable: true, enumerable: false }); \
     return d.getBoundingClientRect().width; })()";

/// See [`ask_layout`]: the probe box's width now, and the box taken out.
const LAYOUT_PROBE_TAKE: &str = "(() => { const d = window.__nvLayProbe; if (!d) return null; \
     delete window.__nvLayProbe; const w = d.getBoundingClientRect().width; d.remove(); return w; })()";

/// The screenshot that lays a [`LAYOUT_SHOT`] engine's page out again: one
/// pixel, the least to paint and encode.
pub fn layout_shot_params() -> Value {
    json!({ "clip": { "x": 0, "y": 0, "width": 1, "height": 1, "scale": 1 } })
}

/// See [`page_dialogs`]: null where `confirm` is a browser's own operation,
/// else what calling it with [`DIALOG_PROBE`] answers.
fn dialog_probe_expression() -> String {
    format!("typeof confirm !== 'function' || !('prototype' in confirm) ? null : confirm({})", json!(DIALOG_PROBE))
}

/// Put navigera's `alert`/`confirm`/`prompt` in `session`'s documents, the
/// one it shows and every one after, answering per its scope's policy and
/// reporting each through [`DIALOG_BINDING`]. Again after a policy change:
/// the shown document takes the new answer, the next ones the new script.
async fn install_page_dialogs(client: &CdpClient, shared: &Shared, session: &str) {
    const WAIT: Duration = Duration::from_secs(10);
    let started = std::time::Instant::now();
    let policy = shared.policy_for(&shared.scope_of(session));
    let old = shared.dialog_scripts.lock().unwrap().remove(session);
    let first = old.is_none();
    let bind = async {
        if first {
            let _ = client.send("Runtime.addBinding", json!({ "name": DIALOG_BINDING }), Some(session), WAIT).await;
        }
    };
    let remove = async {
        if let Some(id) = old {
            let params = json!({ "identifier": id });
            let _ = client.send("Page.removeScriptToEvaluateOnNewDocument", params, Some(session), WAIT).await;
        }
    };
    let params = json!({ "source": page_dialog_script(&policy), "runImmediately": true });
    let add = client.send("Page.addScriptToEvaluateOnNewDocument", params, Some(session), WAIT);
    let (_, _, added) = tokio::join!(bind, remove, add);
    crate::timing::record("dialog_install", started);
    if let Some(id) = added.ok().and_then(|r| r.get("identifier").and_then(Value::as_str).map(str::to_string)) {
        shared.dialog_scripts.lock().unwrap().insert(session.to_string(), id);
    }
}

/// The page-side dialog functions with `policy`'s answer. Run again in a
/// document that has them, it only changes the answer.
fn page_dialog_script(policy: &DialogPolicy) -> String {
    format!(
        r#"(() => {{
  const policy = {{ accept: {accept}, text: {text} }};
  const key = Symbol.for('navigera.dialogs');
  if (typeof globalThis[key] === 'function') {{ globalThis[key](policy); return; }}
  let p = policy;
  Object.defineProperty(globalThis, key, {{ value: (next) => {{ p = next; }} }});
  const str = (v) => (v === undefined ? '' : String(v));
  const report = (type, message) => {{
    try {{ globalThis.{binding}(JSON.stringify({{ type, message, accepted: p.accept }})); }} catch (e) {{}}
  }};
  const put = (name, fn) =>
    Object.defineProperty(globalThis, name, {{ value: fn, writable: true, configurable: true, enumerable: true }});
  put('alert', function alert(message) {{ report('alert', str(message)); }});
  put('confirm', function confirm(message) {{ report('confirm', str(message)); return p.accept; }});
  put('prompt', function prompt(message, value) {{
    report('prompt', str(message));
    return p.accept ? (p.text ?? str(value)) : null;
  }});
}})()"#,
        accept = policy.accept,
        text = policy.prompt_text.as_ref().map_or_else(|| "null".to_string(), |t| json!(t).to_string()),
        binding = DIALOG_BINDING,
    )
}

/// A dialog navigera's page-side functions reported: `{type, message,
/// accepted}` from the binding's payload, which the page can also call,
/// so it is read as data with bounds (a known type, the message clipped).
fn page_dialog(payload: &Value) -> Option<Value> {
    let v: Value = serde_json::from_str(payload.as_str()?).ok()?;
    let kind = v.get("type").and_then(Value::as_str).filter(|t| matches!(*t, "alert" | "confirm" | "prompt"))?;
    let mut message = v.get("message").and_then(Value::as_str).unwrap_or("");
    if message.len() > PAGE_DIALOG_MESSAGE_MAX {
        let mut end = PAGE_DIALOG_MESSAGE_MAX;
        while !message.is_char_boundary(end) {
            end -= 1;
        }
        message = &message[..end];
    }
    let accepted = v.get("accepted").and_then(Value::as_bool).unwrap_or(false);
    Some(json!({ "type": kind, "message": message, "accepted": accepted }))
}

/// Lightpanda 1.0.8 opens `target=_blank` / `window.open` pages as
/// top-level frames inside the opener's session, not as targets. Such a
/// frame starts navigating (before the response of the click that opened
/// it) without ever being attached as a child frame, which is what tells
/// it apart from an iframe. 1.0.10 makes such a page a target of its own
/// and attaches it as it opens (the session auto-attaches): its main
/// frame's navigation comes on the popup's own session, which is no tab's,
/// so it reads the same way.
///
/// Such a popup's requests are checked by its own target's interception
/// only, and its first one goes out as it opens, before navigera could
/// enable any: the tab's `--allow-domains` can't stop it. Returns the
/// target of a popup whose navigation the opener's allowlist refuses, to
/// close at once, so that first request is all that goes out.
fn note_popup(shared: &Shared, method: &str, params: &Value, session: &str) -> Option<String> {
    let frame = || params.get("frameId").or_else(|| params.pointer("/frame/id")).and_then(Value::as_str);
    match method {
        "Target.attachedToTarget" => {
            let info = params.get("targetInfo").unwrap_or(&Value::Null);
            let opener = info.get("openerId").and_then(Value::as_str).unwrap_or("");
            let id = info.get("targetId").and_then(Value::as_str);
            let popup_session = params.get("sessionId").and_then(Value::as_str);
            if let (Some(id), Some(popup_session), false) = (id, popup_session, opener.is_empty()) {
                shared.popup_targets.lock().unwrap().push((
                    id.to_string(),
                    popup_session.to_string(),
                    opener.to_string(),
                ));
            }
        }
        "Target.targetDestroyed" | "Target.detachedFromTarget" => {
            if let Some(id) = params.get("targetId").and_then(Value::as_str) {
                shared.popup_targets.lock().unwrap().retain(|(t, _, _)| t != id);
            }
        }
        "Page.frameAttached" => {
            if let Some(id) = frame() {
                shared.child_frames.lock().unwrap().insert(id.to_string());
            }
        }
        "Page.frameStartedNavigating" | "Page.frameNavigated" => {
            let (Some(id), Some(url)) =
                (frame(), params.get("url").or_else(|| params.pointer("/frame/url")).and_then(Value::as_str))
            else {
                return None;
            };
            let main = shared.sessions.lock().unwrap().get(session).cloned();
            if main.as_deref() == Some(id)
                || params.pointer("/frame/parentId").is_some()
                || shared.child_frames.lock().unwrap().contains(id)
            {
                return None;
            }
            {
                let mut popups = shared.popups.lock().unwrap();
                match popups.iter_mut().find(|(f, _)| f == id) {
                    Some(entry) => entry.1 = url.to_string(),
                    None => popups.push((id.to_string(), url.to_string())),
                }
            }
            // A popup of its own target: is it going where the opener's
            // allowlist refuses?
            let opener = shared
                .popup_targets
                .lock()
                .unwrap()
                .iter()
                .find(|(_, s, _)| s == session)
                .map(|(t, _, o)| (t.clone(), o.clone()));
            let (target, opener) = opener?;
            let opener_session =
                shared.sessions.lock().unwrap().iter().find(|(_, t)| **t == opener).map(|(s, _)| s.clone());
            let scope = opener_session.map(|s| shared.scope_of(&s)).unwrap_or_default();
            if shared.allow_policy(&scope).is_some_and(|p| !p.allows_url(url)) {
                shared.popups_refused.lock().unwrap().push(url.to_string());
                return Some(target);
            }
        }
        _ => {}
    }
    None
}

/// Spawn the watcher on the engine runtime. It lives as long as the runtime.
pub fn spawn(handle: &tokio::runtime::Handle, client: &CdpClient, shared: Arc<Shared>) {
    let mut rx = client.watch();
    let client = client.clone();
    handle.spawn(async move {
        while let Some(event) = rx.recv().await {
            on_event(&client, &shared, &event);
            shared.processed.fetch_add(1, Ordering::SeqCst);
        }
    });
}

/// A tab's fetch/XHR traffic, for the quiet wait (see [`NetState`]).
fn note_network(shared: &Shared, method: &str, params: &Value, session: &str) {
    match method {
        "Network.requestWillBeSent" => {
            let kind = params.get("type").and_then(Value::as_str).unwrap_or("");
            if kind == "Image" && !session.is_empty() {
                let text = |at: &str| params.pointer(at).and_then(Value::as_str);
                let (Some(id), Some(url)) = (text("/requestId"), text("/request/url")) else { return };
                if url.starts_with("http") {
                    let mut net = shared.net.lock().unwrap();
                    // After a redirect the page's address for it stays the first.
                    let state = net.entry(session.to_string()).or_default();
                    state.pictures.entry(id.to_string()).or_insert_with(|| url.to_string());
                }
                return;
            }
            if session.is_empty() || !matches!(kind, "XHR" | "Fetch") {
                return;
            }
            if let Some(id) = params.get("requestId").and_then(Value::as_str) {
                let mut net = shared.net.lock().unwrap();
                let state = net.entry(session.to_string()).or_default();
                let now = std::time::Instant::now();
                let url = params.pointer("/request/url").and_then(Value::as_str).unwrap_or("");
                let key = url.split(['?', '#']).next().unwrap_or("").to_string();
                let method = params.pointer("/request/method").and_then(Value::as_str).unwrap_or("GET");
                let target = if key.is_empty() { String::new() } else { format!("{method} {key}") };
                let direct = state.action_at.is_some_and(|t| now.duration_since(t) <= ACTION_REQUEST_WINDOW);
                let soon = |at: Option<std::time::Instant>| at.is_some_and(|t| now.duration_since(t) <= ACTION_CHAIN);
                let starts = state.starts.get(&key).map_or(&[][..], Vec::as_slice);
                let poll = !direct && is_poll(starts, now, SURE_POLL);
                let at_once = state.ended_at.is_some_and(|t| now.duration_since(t) <= AT_ONCE);
                let steady = poll || (!direct && !at_once && is_poll(starts, now, 3));
                let sent = match state.goes_on(&target) {
                    // Whose the long poll is, whatever the agent does
                    // meanwhile.
                    Some(last) => Sent { started: now, poll, counted: false, ..last },
                    None => {
                        let by_action = direct
                            || !steady
                                && (soon(state.action_request_ended)
                                    || state.pending.values().any(|s| s.by_action && !s.long()));
                        let page = params.get("documentURL").and_then(Value::as_str).unwrap_or("");
                        let own_site = params.pointer("/request/isSameSite").and_then(Value::as_bool);
                        let own_site = own_site.unwrap_or_else(|| signin::site(page) == signin::site(url));
                        let target = target.clone();
                        let (answered, counted, told) = (None, false, false);
                        Sent { started: now, since: now, target, by_action, own_site, answered, poll, counted, told }
                    }
                };
                let background = steady || state.is_background(&target, sent.by_action);
                if !key.is_empty() {
                    let starts = state.starts.entry(key).or_default();
                    starts.push(now);
                    if starts.len() > SURE_POLL {
                        starts.remove(0);
                    }
                }
                if background {
                    state.background_pending.insert(id.to_string(), sent);
                } else {
                    state.seq += 1;
                    let by_action = sent.by_action;
                    state.pending.entry(id.to_string()).or_insert(sent);
                    state.touch(&target, by_action);
                }
            }
        }
        // No content back (202, 204): a beacon the page doesn't read, so
        // that URL's requests are background traffic. It is the usual answer
        // to a save, too: a PUT, PATCH or DELETE, and what an action sends to
        // the page's own site.
        "Network.responseReceived" => {
            let status = params.pointer("/response/status").and_then(Value::as_u64);
            let Some(id) = params.get("requestId").and_then(Value::as_str) else { return };
            let mut net = shared.net.lock().unwrap();
            let Some(state) = net.get_mut(session) else { return };
            let saves = |s: &Sent| {
                let method = ["PUT ", "PATCH ", "DELETE "].iter().any(|method| s.target.starts_with(method));
                method || (s.by_action && s.own_site)
            };
            let sent = state.pending.get(id).or_else(|| state.background_pending.get(id));
            if !matches!(status, Some(202 | 204)) || sent.is_some_and(saves) {
                let NetState { pending, background_pending, .. } = state;
                if let Some(sent) = pending.get_mut(id).or_else(|| background_pending.get_mut(id)) {
                    sent.answered.get_or_insert_with(std::time::Instant::now);
                }
            } else if let Some(Sent { target, .. }) = state.pending.remove(id) {
                if !target.is_empty() {
                    // It never was data, nor are the same URL's
                    // requests still out: none of them moves the
                    // quiet clock, however the events interleaved.
                    state.pending.retain(|_, s| s.target != target);
                    state.background.insert(target);
                }
                state.recompute_last();
            }
        }
        "Network.loadingFinished" | "Network.loadingFailed" => {
            if let Some(id) = params.get("requestId").and_then(Value::as_str) {
                let mut net = shared.net.lock().unwrap();
                if let Some(state) = net.get_mut(session) {
                    let whole = method == "Network.loadingFinished";
                    state.pictures.remove(id);
                    if let Some(sent) = state.background_pending.remove(id) {
                        state.ended(sent, false, whole);
                    }
                    if let Some(sent) = state.pending.remove(id) {
                        state.ended(sent, true, whole);
                    }
                }
            }
        }
        _ => {}
    }
}

pub(super) fn on_event(client: &CdpClient, shared: &Arc<Shared>, event: &Value) {
    let Some(method) = event.get("method").and_then(Value::as_str) else {
        return;
    };
    let params = event.get("params").cloned().unwrap_or(Value::Null);
    let session = event.get("sessionId").and_then(Value::as_str).unwrap_or("");
    if login_window::helper_event(client, shared, method, &params, session) {
        return;
    }
    login_window::note(client, shared, method, &params, session);
    if shared.is_single_target() {
        if let Some(target) = note_popup(shared, method, &params, session) {
            let client = client.clone();
            tokio::spawn(async move {
                if let Err(e) = client
                    .send("Target.closeTarget", json!({ "targetId": target }), None, Duration::from_secs(10))
                    .await
                {
                    crate::timing::log(&format!("[events] closing a popup outside the allowlist: {e:#}"));
                }
            });
        }
    }
    super::newtab::first_window(client, shared, method, &params, session);
    shared.logs.lock().unwrap().on_event(method, &params, session);
    if method == "Network.loadingFailed" {
        if let Some(list) = shared.allow_policy(&shared.scope_of(session)) {
            shared.logs.lock().unwrap().refused_by(&list, &params, session);
        }
    }
    // Subframes, with the scope of the tab they are in.
    match method {
        "Page.frameAttached" => {
            if let Some(id) = params.get("frameId").and_then(Value::as_str) {
                let scope = shared.scope_of(session);
                shared.frame_scopes.lock().unwrap().insert(id.to_string(), scope);
            }
        }
        "Page.frameDetached" => {
            if let Some(id) = params.get("frameId").and_then(Value::as_str) {
                shared.frame_scopes.lock().unwrap().remove(id);
            }
        }
        _ => {}
    }
    if matches!(method, "Browser.downloadWillBegin" | "Browser.downloadProgress") {
        // Started by a tab's main frame (its frame id is the tab's target
        // id) or one of its subframes: that tab's scope.
        let frame = params.get("frameId").and_then(Value::as_str).unwrap_or("");
        let tab = shared.sessions.lock().unwrap().iter().find(|(_, t)| *t == frame).map(|(s, _)| s.clone());
        let scope = match tab {
            Some(s) => shared.scope_of(&s),
            None => shared.frame_scopes.lock().unwrap().get(frame).cloned().unwrap_or_default(),
        };
        shared.downloads.lock().unwrap().on_event(method, &params, &scope);
    }
    match method {
        "Page.javascriptDialogOpening"
            if shared.dialogs_mode.load(Ordering::Relaxed) == DIALOGS_ASK
                && params.get("message").and_then(Value::as_str) == Some(DIALOG_PROBE) =>
        {
            // The engine announces dialogs (see `page_dialogs`): answered
            // unseen, it is no dialog of the page's.
            shared.dialog_probe_seen.store(true, Ordering::SeqCst);
            let client = client.clone();
            let session = session.to_string();
            tokio::spawn(async move {
                let s = Some(session.as_str()).filter(|s| !s.is_empty());
                let answer = json!({ "accept": false });
                let _ = client.send("Page.handleJavaScriptDialog", answer, s, Duration::from_secs(10)).await;
            });
        }
        "Runtime.bindingCalled" if params.get("name").and_then(Value::as_str) == Some(DIALOG_BINDING) => {
            if let Some(dialog) = params.get("payload").and_then(page_dialog) {
                let mut dialogs = shared.dialogs.lock().unwrap();
                if dialogs.len() < PAGE_DIALOGS_MAX {
                    dialogs.push((shared.scope_of(session), dialog));
                }
            }
        }
        "Page.javascriptDialogOpening" if shared.is_single_target() => {
            // Already answered by the page's engine: report what it got (the
            // armed response, else a dismissal) and arm the next one.
            let kind = params.get("type").and_then(Value::as_str).unwrap_or("alert");
            let armed = shared.armed.lock().unwrap().remove(session);
            shared.dialogs.lock().unwrap().push((
                shared.scope_of(session),
                json!({
                    "type": kind,
                    "message": params.get("message").and_then(Value::as_str).unwrap_or(""),
                    "accepted": armed.as_ref().is_some_and(|p| p.accept),
                }),
            ));
            if !session.is_empty() {
                let client = client.clone();
                let session = session.to_string();
                let shared = Arc::clone(shared);
                tokio::spawn(async move { arm_dialog(&client, &shared, &session).await });
            }
        }
        "WebMCP.toolsAdded" | "WebMCP.toolsRemoved" => {
            let mut w = shared.webmcp.lock().unwrap();
            let tools = w.tools.entry(session.to_string()).or_default();
            for t in params.get("tools").and_then(Value::as_array).into_iter().flatten() {
                // Chrome 159 gives each registration an id: a removal names
                // that one, not whichever tool has the name now.
                let by_id = method == "WebMCP.toolsRemoved" && t.get("toolId").is_some();
                tools.retain(|old| {
                    if by_id && old.get("toolId").is_some() {
                        old["toolId"] != t["toolId"]
                    } else {
                        !(old["name"] == t["name"] && old["frameId"] == t["frameId"])
                    }
                });
                if method == "WebMCP.toolsAdded" {
                    tools.push(t.clone());
                }
            }
        }
        "WebMCP.toolResponded" => {
            if let Some(id) = params.get("invocationId").and_then(Value::as_str) {
                shared.webmcp.lock().unwrap().responses.insert(id.to_string(), params.clone());
            }
        }
        "Page.javascriptDialogOpening" => {
            let scope = shared.scope_of(session);
            let policy = shared.policy_for(&scope);
            let kind = params.get("type").and_then(Value::as_str).unwrap_or("alert");
            // `beforeunload` is always accepted: refusing it would cancel the
            // navigation the agent just asked for.
            let accept = policy.accept || kind == "beforeunload";
            let mut answer = json!({ "accept": accept });
            if accept && kind == "prompt" {
                // Without `dialog --prompt-text`, accept with the page's own
                // default value, as pressing OK would.
                let text = policy
                    .prompt_text
                    .clone()
                    .unwrap_or_else(|| params.get("defaultPrompt").and_then(Value::as_str).unwrap_or("").to_string());
                answer["promptText"] = json!(text);
            }
            shared.dialogs.lock().unwrap().push((
                scope,
                json!({
                    "type": kind,
                    "message": params.get("message").and_then(Value::as_str).unwrap_or(""),
                    "accepted": accept,
                }),
            ));
            let client = client.clone();
            let session = session.to_string();
            tokio::spawn(async move {
                let _ = client
                    .send(
                        "Page.handleJavaScriptDialog",
                        answer,
                        Some(&session).filter(|s| !s.is_empty()).map(|s| s.as_str()),
                        Duration::from_secs(10),
                    )
                    .await;
            });
        }
        "Fetch.requestPaused" => {
            let id = params.get("requestId").and_then(Value::as_str).unwrap_or("").to_string();
            let url = params.pointer("/request/url").and_then(Value::as_str).unwrap_or("");
            let http_method = params.pointer("/request/method").and_then(Value::as_str).unwrap_or("GET");
            // Obscura writes `null` for what isn't there.
            let there = |key: &str| params.get(key).is_some_and(|v| !v.is_null());
            let at_response = there("responseStatusCode") || there("responseErrorReason");
            let frame_id = params.get("frameId").and_then(Value::as_str).unwrap_or("").to_string();
            let resource_type = params.get("resourceType").and_then(Value::as_str).unwrap_or("").to_string();
            let answer = if there("responseErrorReason") {
                // Nothing came back to change: the failure goes on as it is.
                Answer::Send("Fetch.continueRequest", json!({ "requestId": id }))
            } else if session.is_empty() && shared.intercept_all.load(Ordering::Relaxed) != INTERCEPT_OFF {
                // The allowlist's browser-wide pause: the policy only, never
                // a route rule (those are the tabs' own).
                match browser_verdict(shared, url, &frame_id, &resource_type) {
                    Some((host, scopes)) => {
                        for scope in scopes {
                            record_denial(shared, scope, &host);
                        }
                        Answer::Deny { request_id: id.clone(), host }
                    }
                    None => Answer::Send("Fetch.continueRequest", json!({ "requestId": id })),
                }
            } else if shared.empty_pages.lock().unwrap().contains(session) {
                fulfill(&id, 200, &[("Content-Type".into(), "text/html".into())], "")
            } else {
                let mut answer =
                    route_answer(shared, session, &id, http_method, url, at_response, &frame_id, &resource_type);
                if let Answer::Send("Fetch.continueRequest", go_on) = &mut answer {
                    if let Some((key, value)) = (!at_response).then(|| login_for(shared, session, &params)).flatten() {
                        go_on[key] = value;
                    }
                }
                answer
            };
            let client = client.clone();
            let session = session.to_string();
            let params = params.clone();
            tokio::spawn(async move {
                let s = Some(session.as_str()).filter(|s| !s.is_empty());
                // Whether it was done, or is past helping.
                let done = match answer {
                    Answer::Send(method, answer) => {
                        let as_it_is = answer.as_object().is_some_and(|a| a.len() == 1);
                        client.send(method, answer, s, Duration::from_secs(10)).await.is_ok() || as_it_is
                    }
                    Answer::Modify { set_headers, replace } => {
                        modify_response(&client, s, &params, &set_headers, &replace).await.is_ok()
                    }
                    Answer::Deny { request_id, .. } => {
                        // Fail closed, twice: a denial that cannot be
                        // delivered must never fall through to continue.
                        // If both attempts fail the request stays paused:
                        // blocked, not leaked, and the refusal is already
                        // recorded for the session.
                        let fail = || {
                            client.send(
                                "Fetch.failRequest",
                                json!({ "requestId": request_id, "errorReason": "BlockedByClient" }),
                                s,
                                Duration::from_secs(10),
                            )
                        };
                        let _ = fail().await.is_ok() || fail().await.is_ok();
                        true
                    }
                };
                if !done {
                    // A rule or a login the engine can't apply must not hang
                    // the request.
                    let _ = client
                        .send("Fetch.continueRequest", json!({ "requestId": id }), s, Duration::from_secs(10))
                        .await;
                }
            });
        }
        "Fetch.authRequired" => {
            let text = |at: &str| params.pointer(at).and_then(Value::as_str).unwrap_or("");
            let (id, url) = (text("/requestId").to_string(), text("/request/url"));
            // Lightpanda names no origin: it is the request's own.
            let site = match text("/authChallenge/origin") {
                "" => signin::site(url),
                origin => signin::site(origin),
            };
            let site = (text("/authChallenge/source") != "Proxy").then_some(site.as_str());
            let request = shared.asks().request(&id, url);
            let scope = shared.scope_of(session);
            let mut response = match shared.logins.lock().unwrap().get_mut(&scope) {
                Some(logins) => logins.answer(site, request, url),
                None => json!({ "response": "Default" }),
            };
            // Nobody would see the browser's own window: the page gets its
            // 401. A page that is the tab's own says so itself.
            if let Some(site) = site.filter(|_| shared.login_windows.is_nobody_there()) {
                if response["response"] == "Default" {
                    let main = shared.sessions.lock().unwrap().get(session).is_some_and(|t| t == text("/frameId"));
                    let part = !(main && text("/resourceType") == "Document");
                    if part {
                        let what = format!("{} {}", text("/request/method"), signin::bare(url));
                        shared.tell_login(&scope, site, what, false);
                    }
                    shared.site_asks(client, &scope, site);
                    response = json!({ "response": "CancelAuth" });
                }
            }
            let client = client.clone();
            let session = session.to_string();
            tokio::spawn(async move {
                let s = Some(session.as_str()).filter(|s| !s.is_empty());
                let _ = client
                    .send(
                        "Fetch.continueWithAuth",
                        json!({ "requestId": id, "authChallengeResponse": response }),
                        s,
                        Duration::from_secs(10),
                    )
                    .await;
            });
        }
        "Network.requestWillBeSent"
        | "Network.responseReceived"
        | "Network.loadingFinished"
        | "Network.loadingFailed" => {
            note_network(shared, method, &params, session);
            if method == "Network.loadingFailed" && params["type"] == "Document" {
                shared.nav.lock().unwrap().entry(session.to_string()).or_default().document_failed(&params);
            }
        }
        "Network.webSocketCreated" | "Network.webTransportCreated" => note_unpaused(shared, &params, session),
        "Target.targetCreated" => {
            let info = params.get("targetInfo").cloned().unwrap_or(Value::Null);
            let kind = info.get("type").and_then(Value::as_str);
            let is_page = kind == Some("page");
            let opener = if is_page { shared.opener_of(&info) } else { String::new() };
            if !opener.is_empty() {
                if let Some(id) = info.get("targetId").and_then(Value::as_str) {
                    shared.openers.lock().unwrap().insert(id.to_string(), opener.clone());
                }
            }
            let url = info.get("url").and_then(Value::as_str).unwrap_or("");
            let app = shared.adopt_windows.load(std::sync::atomic::Ordering::Relaxed);
            let window = app && !url.starts_with("devtools://");
            // An app's `<webview>`: a tab too, marked as embedded.
            let webview = app && kind == Some("webview");
            if (is_page && (!opener.is_empty() || window)) || webview {
                if let Some(id) = info.get("targetId").and_then(Value::as_str) {
                    if webview {
                        shared.embedded.lock().unwrap().insert(id.to_string());
                    }
                    shared.opened.lock().unwrap().push((id.to_string(), opener));
                }
            }
        }
        // Electron creates a `<webview>`'s guest as a page and says it is a
        // webview a moment later: mark it then.
        "Target.targetInfoChanged" => {
            let info = params.get("targetInfo").cloned().unwrap_or(Value::Null);
            if shared.adopt_windows.load(std::sync::atomic::Ordering::Relaxed)
                && info.get("type").and_then(Value::as_str) == Some("webview")
            {
                if let Some(id) = info.get("targetId").and_then(Value::as_str) {
                    shared.embedded.lock().unwrap().insert(id.to_string());
                }
            }
        }
        "Target.attachedToTarget" => super::newtab::attached(client, shared, &params, session),
        "Target.targetDestroyed" => {
            if let Some(id) = params.get("targetId").and_then(Value::as_str) {
                let held = shared.dressed.lock().unwrap().remove(id);
                if let Some(tab) = held {
                    // It closed before its session took it in.
                    shared.unregister(&tab.session);
                }
                shared.openers.lock().unwrap().remove(id);
                shared.destroyed.lock().unwrap().push(id.to_string());
            }
        }
        "Page.frameStartedLoading"
        | "Page.frameStartedNavigating"
        | "Page.frameStoppedLoading"
        | "Page.domContentEventFired"
        | "Page.frameRequestedNavigation"
        | "Page.navigatedWithinDocument"
        | "Page.frameNavigated" => {
            if session.is_empty() {
                return;
            }
            // domContentEventFired is page-level (main frame) and has no
            // frameId; frameNavigated carries the frame object.
            let frame =
                params.get("frameId").or_else(|| params.get("frame").and_then(|f| f.get("id"))).and_then(Value::as_str);
            let Some((session, main_frame)) = shared.tab_of(session, frame) else { return };
            let session = session.as_str();
            // A link opening a new tab is "requested" by this frame but
            // navigates the other tab.
            if method == "Page.frameRequestedNavigation"
                && params.get("disposition").and_then(Value::as_str).is_some_and(|d| d != "currentTab")
            {
                if params["disposition"] != "download" {
                    shared.asked_tabs.lock().unwrap().push((main_frame, std::time::Instant::now()));
                }
                return;
            }
            let of_a_tab = !shared.empty_pages.lock().unwrap().contains(session);
            if let Some(frame) = params.get("frame").filter(|f| of_a_tab && f["id"] == main_frame.as_str()) {
                let origin = frame["securityOrigin"].as_str().unwrap_or("");
                let scope = shared.scope_of(session);
                shared.is_on(&scope, origin);
                remove_scripts(client, shared.stored_is_back(&scope, origin));
            }
            if let Some(frame) = frame {
                if frame != main_frame {
                    return;
                }
            }
            let mut nav = shared.nav.lock().unwrap();
            let nav = nav.entry(session.to_string()).or_default();
            // Of the first page of a tab that a link opened and the browser
            // held, Chrome says this alone, and not that it loads.
            let method = match method {
                "Page.frameStartedNavigating" if nav.generation > 0 => return,
                "Page.frameStartedNavigating" => "Page.frameStartedLoading",
                other => other,
            };
            if method == "Page.frameStartedLoading" {
                // The old document's requests die with it.
                if let Some(net) = shared.net.lock().unwrap().get_mut(session) {
                    net.new_document();
                }
            }
            nav.saw(method, &params);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(base: std::time::Instant, ms: u64) -> std::time::Instant {
        base + Duration::from_millis(ms)
    }

    /// A tab has left its document once another one is there or on its way.
    /// A request that brings none (a download, a 204) counts for two seconds,
    /// and a page that is there already while its pictures load does not.
    #[test]
    fn a_tab_leaves_its_document_when_the_next_is_asked_for() {
        let ago = |ms| std::time::Instant::now().checked_sub(Duration::from_millis(ms));
        let here = NavState { document: document_id("A"), ..NavState::default() };
        let left = |nav: NavState| nav.left(document_id("A"));
        assert!(!here.left(document_id("A")));
        assert!(left(NavState { document: document_id("B"), ..here.clone() }));
        assert!(left(NavState { requested_at: ago(1000), ..here.clone() }));
        assert!(!left(NavState { requested_at: ago(2100), ..here.clone() }));
        assert!(left(NavState { loading: true, ..here.clone() }));
        assert!(!left(NavState { loading: true, committed_at: ago(10), ..here.clone() }));
    }

    /// A site is noted as one that asks while an event of the helper's tab is
    /// answered on the other thread: neither waits for the other for good.
    #[tokio::test]
    async fn a_site_that_asks_is_noted_while_a_helper_asks() {
        let (ours, _browser) = tokio::io::duplex(1 << 26);
        let (r, w) = tokio::io::split(ours);
        let client = CdpClient::connect_framed(r, w, super::super::client::Codec::Json);
        let shared = Arc::new(Shared::default());
        (0..50).for_each(|n| shared.register(&format!("s{n}"), &format!("t{n}"), "mine"));
        shared.register("h", "tab-h", "mine");
        let _heard = shared.login_windows.helper_for_test("h", "tab-h");
        let (done, both) = std::sync::mpsc::channel();
        for asks in [true, false] {
            let (client, shared, done) = (client.clone(), Arc::clone(&shared), done.clone());
            std::thread::spawn(move || {
                for n in 0..3000 {
                    if asks {
                        shared.site_asks(&client, "mine", &format!("http://{n}.test"));
                        shared.logins.lock().unwrap().clear();
                    } else {
                        let params =
                            json!({ "requestId": "r", "frameId": "f", "request": { "url": "http://a.test/" } });
                        login_window::helper_event(&client, &shared, "Fetch.requestPaused", &params, "h");
                    }
                }
                done.send(()).unwrap();
            });
        }
        for _ in 0..2 {
            both.recv_timeout(Duration::from_secs(20)).expect("each waits for a lock that the other holds");
        }
    }

    /// The page's site asked for a login: it is left once Chrome's error
    /// page is in, and not for any other error.
    #[test]
    fn a_page_that_asks_is_left_when_its_error_page_is_in() {
        for (error, asks) in [("net::ERR_INVALID_AUTH_CREDENTIALS", true), ("net::ERR_CONNECTION_RESET", false)] {
            let mut nav = NavState::default();
            nav.saw("Page.frameStartedLoading", &Value::Null);
            assert!(!nav.asks_still());
            nav.document_failed(&json!({ "requestId": "A", "type": "Document", "errorText": error }));
            assert_eq!(nav.asks_still(), asks, "{error}");
            nav.saw(
                "Page.frameNavigated",
                &json!({ "frame": { "loaderId": "A", "unreachableUrl": "http://a.test/" } }),
            );
            assert_eq!(nav.asks_still(), asks, "{error}");
            nav.saw("Page.frameStoppedLoading", &Value::Null);
            assert!(!nav.asks_still(), "{error}");
        }
    }

    /// What a tab knows of the page it shows and of the one it goes to: a
    /// page that broke off or never came, until the next one is there, and
    /// since when a site has not answered.
    #[test]
    fn a_tab_knows_a_page_that_did_not_come() {
        let mut nav = NavState::default();
        let page = |id: &str| json!({ "frame": { "id": "f", "loaderId": id } });
        let failed = |id: &str, canceled: bool| json!({ "requestId": id, "type": "Document", "errorText": "net::ERR_X", "canceled": canceled });
        let half = Some(Missing { url: None, error: Some("net::ERR_X".into()) });
        nav.saw("Page.frameStartedLoading", &Value::Null);
        assert!(nav.awaited_since().is_some());
        nav.saw("Page.frameNavigated", &page("A"));
        assert!(nav.awaited_since().is_none() && nav.missing.is_none());
        // A frame's document, and a load that the page stopped itself.
        nav.document_failed(&failed("frame", false));
        nav.document_failed(&failed("A", true));
        assert_eq!(nav.missing, None);
        nav.document_failed(&failed("A", false));
        assert_eq!(nav.missing, half);
        nav.saw("Page.frameStoppedLoading", &Value::Null);

        // A link: asked for when it was clicked, awaited from its start.
        nav.saw("Page.frameRequestedNavigation", &Value::Null);
        let asked = nav.asked_at;
        assert!(asked.is_some() && nav.awaited_since().is_none());
        nav.saw("Page.frameStartedLoading", &Value::Null);
        nav.saw("Page.frameStartedLoading", &Value::Null);
        assert_eq!((nav.committed_at, nav.awaited_since()), (None, asked));
        // Its server is gone.
        nav.document_failed(&failed("B", false));
        assert_eq!(nav.missing, half, "that is still the page shown");
        let error_page = json!({ "frame": { "id": "f", "loaderId": "B", "unreachableUrl": "http://x.test/" } });
        nav.saw("Page.frameNavigated", &error_page);
        let gone = Missing { url: Some("http://x.test/".into()), error: Some("net::ERR_X".into()) };
        assert_eq!(nav.missing, Some(gone));
        nav.saw("Page.frameNavigated", &page("C"));
        assert_eq!(nav.missing, None);
    }

    /// An event names its tab by the session navigera has on it, or by the
    /// tab's main frame when it came on another session (Obscura's own). One
    /// about a frame in a page, or about none, says nothing there.
    #[test]
    fn a_page_event_finds_its_tab_by_session_or_by_frame() {
        let shared = Shared::default();
        shared.sessions.lock().unwrap().extend([("s1", "f1"), ("s2", "f2")].map(|(s, f)| (s.into(), f.into())));
        let tab = |session: &str, frame: Option<&str>| shared.tab_of(session, frame);
        let is = |s: &str, f: &str| Some((s.to_string(), f.to_string()));
        for frame in [Some("f1"), Some("inner"), None] {
            assert_eq!(tab("s1", frame), is("s1", "f1"), "{frame:?}");
        }
        assert_eq!(tab("theirs", Some("f2")), is("s2", "f2"));
        assert_eq!((tab("theirs", Some("inner")), tab("theirs", None)), (None, None));
    }

    /// A tab met on its page knows which document that is; what an event
    /// said before counts.
    #[test]
    fn a_tab_is_met_with_its_document() {
        let shared = Shared::default();
        shared.seed_nav("s", "complete", false, Some("A"), None);
        assert_eq!(shared.nav_state("s").document, document_id("A"));
        shared.nav.lock().unwrap().insert("t".into(), NavState { document: document_id("B"), ..NavState::default() });
        shared.seed_nav("t", "complete", false, Some("A"), None);
        assert_eq!(shared.nav_state("t").document, document_id("B"));
    }

    /// A read of a page that has just come waits for what that page fetches,
    /// not for the quiet after the one before it.
    #[test]
    fn a_new_documents_quiet_starts_with_it() {
        let shared = Shared::default();
        let sent = |id: &str| {
            let request = json!({ "url": format!("http://x.test/{id}"), "method": "GET" });
            let sent = json!({ "requestId": id, "type": "Fetch", "request": request });
            note_network(&shared, "Network.requestWillBeSent", &sent, "s");
            note_network(&shared, "Network.loadingFinished", &json!({ "requestId": id }), "s");
        };
        sent("saves");
        shared.quiet_from_commit("s");
        assert!(shared.net_state("s").1.is_some(), "no page has come");
        let committed = Some(std::time::Instant::now());
        shared.nav.lock().unwrap().insert("s".into(), NavState { committed_at: committed, ..NavState::default() });
        shared.quiet_from_commit("s");
        assert!(shared.net_state("s").1.is_none(), "the one before it is over");
        sent("loads");
        shared.quiet_from_commit("s");
        assert!(shared.net_state("s").1.is_some(), "its own counts");
    }

    #[test]
    fn a_steady_repeat_is_a_poll_and_the_first_two_are_not() {
        let t0 = std::time::Instant::now();
        let is_poll = |starts: &[std::time::Instant], now| is_poll(starts, now, 3);
        assert!(!is_poll(&[], at(t0, 300)));
        assert!(!is_poll(&[t0], at(t0, 300)));
        // Third request, 300 ms after a second that came 300 ms after the first.
        assert!(is_poll(&[t0, at(t0, 300)], at(t0, 600)));
        assert!(is_poll(&[t0, at(t0, 300)], at(t0, 750)));
        // A burst after a steady run, or a long silence, is not.
        assert!(!is_poll(&[t0, at(t0, 300)], at(t0, 310)));
        assert!(!is_poll(&[t0, at(t0, 300)], at(t0, 3000)));
        // Too slow to be a poll worth ignoring.
        assert!(!is_poll(&[t0, at(t0, 20_000)], at(t0, 40_000)));
        // A burst to one path is loading: too quick to be a poll.
        assert!(!is_poll(&[t0, at(t0, 1)], at(t0, 2)));
        assert!(!is_poll(&[t0, at(t0, 120)], at(t0, 240)));
        // Six in a row are one for sure, with no other pace among them.
        let six =
            |starts: &[u64]| super::is_poll(&starts.iter().map(|ms| at(t0, *ms)).collect::<Vec<_>>(), at(t0, 1500), 6);
        assert!(six(&[0, 300, 600, 900, 1200]) && six(&[0, 10, 300, 600, 900, 1200]));
        assert!(!six(&[300, 600, 900, 1200]) && !six(&[0, 100, 600, 900, 1200]));
    }

    /// A page's third request to one address at the pace of a poll may be its
    /// next data (one address for all, one query after the other). A read
    /// waits for it when it follows an answer at once, and names it when not.
    /// The sixth is a poll's.
    #[test]
    fn a_steady_chain_of_requests_is_data() {
        let url = "http://x.test/graphql";
        // Whether the `nth` request holds a read, and whether one names it.
        let sent = |nth: u32, at_once: bool| {
            let now = std::time::Instant::now();
            let ago = |ms: u32| now.checked_sub(Duration::from_millis(ms.into())).expect("a clock older than the test");
            let starts = (1..nth).rev().map(|n| ago(300 * n)).collect();
            let ended_at = Some(if at_once { now + Duration::from_secs(1) } else { ago(290) });
            let state = NetState { starts: HashMap::from([(url.into(), starts)]), ended_at, ..NetState::default() };
            let shared = Shared::default();
            shared.net.lock().unwrap().insert("s".into(), state);
            let request = json!({ "requestId": "1", "type": "Fetch", "request": { "url": url, "method": "POST" } });
            note_network(&shared, "Network.requestWillBeSent", &request, "s");
            let named = shared.given_up("s", false, Waited { out: true, answers: true }, true);
            (shared.net_state("s").0 == 1, named.len() == 1)
        };
        let (data, maybe, poll) = ((true, true), (false, true), (false, false));
        assert_eq!([1, 2, 3, 4, 5, 6].map(|nth| sent(nth, true)), [data, data, data, data, data, poll]);
        assert_eq!([1, 2, 3, 4, 5, 6].map(|nth| sent(nth, false)), [data, data, maybe, maybe, maybe, poll]);
    }

    /// An agent pressing "Load more" every few seconds fetches one path at a
    /// poll's pace; a request right after an action is still its own and
    /// holds the snapshot.
    #[test]
    fn a_request_right_after_an_action_is_not_a_poll() {
        let shared = Shared::default();
        let ev = |method: &str, params: Value| note_network(&shared, method, &params, "s");
        let sent = |id: &str| json!({ "requestId": id, "type": "Fetch", "request": { "url": format!("http://x.test/api/items?page={id}"), "method": "GET" } });
        for id in ["0", "1"] {
            ev("Network.requestWillBeSent", sent(id));
            ev("Network.loadingFinished", json!({ "requestId": id }));
            std::thread::sleep(Duration::from_millis(300));
        }
        // A third at the same pace, no action: a poll, not waited for.
        ev("Network.requestWillBeSent", sent("2"));
        assert_eq!(shared.net_state("s").0, 0);
        ev("Network.loadingFinished", json!({ "requestId": "2" }));
        std::thread::sleep(Duration::from_millis(300));
        // The same after an action: the action's own, waited for.
        shared.mark_action("s", 0);
        ev("Network.requestWillBeSent", sent("3"));
        assert_eq!(shared.net_state("s").0, 1);
        assert!(shared.action_traffic_seen("s", 0));
    }

    /// `sent` as if it had been open for `age`.
    fn aged(age: Duration, by_action: bool) -> Sent {
        let started = std::time::Instant::now().checked_sub(age).expect("a clock older than the test");
        let target = "GET http://x.test/api".into();
        let (own_site, answered, poll, counted, told) = (true, None, false, false, false);
        Sent { started, since: started, target, by_action, own_site, answered, poll, counted, told }
    }

    /// An action's own request holds a read past the second one of the
    /// page's does, to three seconds; one whose body keeps coming a second
    /// after its response began is a stream whoever sent it.
    #[test]
    fn an_actions_own_request_holds_a_read_longer_than_the_pages() {
        let s = Duration::from_secs_f64;
        assert!(!aged(s(0.5), false).long() && aged(s(1.1), false).long());
        assert!(!aged(s(1.1), true).long() && !aged(s(2.5), true).long() && aged(s(3.1), true).long());
        let mut stream = aged(s(1.5), true);
        stream.answered = std::time::Instant::now().checked_sub(s(1.2));
        assert!(stream.long(), "a body still coming");
        stream.answered = std::time::Instant::now().checked_sub(s(0.2));
        assert!(!stream.long(), "a slow answer that has just begun");
    }

    /// One slow answer to an action does not make its URL background
    /// traffic: the next action's request there is waited for. A long poll
    /// makes it so for everyone, and the page's own slow request for the
    /// page's own only.
    #[test]
    fn a_slow_answer_is_not_a_long_poll() {
        let s = Duration::from_secs_f64;
        let shared = Shared::default();
        let ev = |method: &str, params: Value| note_network(&shared, method, &params, "s");
        let sent = |id: &str| json!({ "requestId": id, "type": "Fetch", "request": { "url": "http://x.test/api?q=1", "method": "GET" } });
        let put = |id: &str, sent: Sent| {
            shared.net.lock().unwrap().entry("s".into()).or_default().pending.insert(id.into(), sent);
        };
        let ends = |id: &str| ev("Network.loadingFinished", json!({ "requestId": id }));
        // The action's own, 1.5 s: the next one still counts.
        put("a", aged(s(1.5), true));
        assert_eq!(shared.net_state("s").0, 1);
        ends("a");
        shared.mark_action("s", 0);
        ev("Network.requestWillBeSent", sent("b"));
        assert_eq!(shared.net_state("s").0, 1);
        assert!(shared.action_traffic_seen("s", 0));
        ends("b");
        // The page's own, 1.5 s: background from the page, not from an action.
        put("c", aged(s(1.5), false));
        assert_eq!(shared.net_state("s").0, 0);
        assert!(shared.may_bring_data("s"), "slow data or a long poll: the page may be waiting for it");
        ends("c");
        let ago = std::time::Instant::now().checked_sub(s(5.0));
        let at = |t| {
            let mut net = shared.net.lock().unwrap();
            let state = net.get_mut("s").unwrap();
            (state.action_at, state.action_request_ended) = (t, None);
        };
        at(ago);
        ev("Network.requestWillBeSent", sent("d"));
        assert_eq!(shared.net_state("s").0, 0);
        ends("d");
        shared.mark_action("s", 0);
        ev("Network.requestWillBeSent", sent("e"));
        assert_eq!(shared.net_state("s").0, 1);
        ends("e");
        // Open past three seconds, it holds no read any more. The next
        // action's does.
        put("f", aged(s(3.5), true));
        assert_eq!(shared.net_state("s").0, 0);
        assert!(!shared.may_bring_data("s"));
        shared.mark_action("s", 0);
        ev("Network.requestWillBeSent", sent("g"));
        assert_eq!(shared.net_state("s").0, 1);
    }

    /// One address can serve all of a site's data. After a slow answer there
    /// the pages that follow have their own quick ones waited for. A long
    /// poll that a message answered is sent again at once, and holds no read.
    #[test]
    fn a_slow_query_leaves_the_quick_ones_to_its_address_waited_for() {
        let s = Duration::from_secs_f64;
        let shared = Shared::default();
        let ev = |method: &str, params: Value| note_network(&shared, method, &params, "s");
        let sends = |id: &str| {
            let request = json!({ "url": "http://x.test/api?q=1", "method": "GET" });
            ev("Network.requestWillBeSent", json!({ "requestId": id, "type": "Fetch", "request": request }));
            shared.net_state("s").0
        };
        let ends = |id: &str| ev("Network.loadingFinished", json!({ "requestId": id }));
        let next_page = || shared.net.lock().unwrap().get_mut("s").unwrap().new_document();
        let slow = |id: &str| {
            let sent = aged(s(1.5), false);
            shared.net.lock().unwrap().entry("s".into()).or_default().pending.insert(id.into(), sent);
            assert_eq!(shared.net_state("s").0, 0);
        };
        // The page's own long poll, or a slow answer: not known which.
        slow("a");
        next_page();
        assert_eq!(sends("b"), 0);
        // A message, and the poll again; as often as it likes.
        for (one, next) in [("b", "c"), ("c", "d"), ("d", "e")] {
            ends(one);
            assert_eq!(sends(next), 0, "{next}");
        }
        // Also before its answer has ended.
        for (one, next) in [("e", "e2"), ("e2", "e3")] {
            ev("Network.responseReceived", json!({ "requestId": one, "response": { "status": 200 } }));
            assert_eq!(sends(next), 0, "{next}");
            ends(one);
        }
        next_page();
        assert_eq!(sends("f"), 0);
        // An answer that nothing follows was data.
        ends("f");
        std::thread::sleep(ACTION_CHAIN + Duration::from_millis(50));
        assert_eq!(sends("g"), 1);
        ends("g");
        slow("h");
        for id in ["i", "j", "k"] {
            next_page();
            assert_eq!(sends(id), 1, "{id}");
            ends(id);
        }
    }

    /// Data that is slow each time is waited for and said each time. Two in a
    /// row that bring nothing, or that the page sends again at once, are a
    /// long poll's.
    #[test]
    fn a_long_poll_shows_in_two_requests_and_slow_data_never_does() {
        let request = json!({ "url": "http://x.test/api?q=1", "method": "GET" });
        let ev = |shared: &Shared, method: &str, params: Value| note_network(shared, method, &params, "s");
        let open = |shared: &Shared, id: &str, age: f64, by_action: bool| {
            let sent = aged(Duration::from_secs_f64(age), by_action);
            shared.net.lock().unwrap().entry("s".into()).or_default().pending.insert(id.into(), sent);
            shared.net_state("s");
        };
        let ends = |shared: &Shared, id: &str, answered: bool| {
            if answered {
                ev(shared, "Network.responseReceived", json!({ "requestId": id, "response": { "status": 200 } }));
            }
            let end = if answered { "Network.loadingFinished" } else { "Network.loadingFailed" };
            ev(shared, end, json!({ "requestId": id }));
        };
        // Whether the next request there holds a read.
        let holds = |shared: &Shared, id: &str| {
            ev(shared, "Network.requestWillBeSent", json!({ "requestId": id, "type": "Fetch", "request": request }));
            shared.net_state("s").0 == 1
        };
        // A search that takes four seconds every time.
        let search = Shared::default();
        for id in ["1", "2", "3"] {
            open(&search, id, 4.0, true);
            ends(&search, id, true);
            search.mark_action("s", 0);
            assert!(holds(&search, "next"), "after {id}");
            ends(&search, "next", true);
        }
        // Several of a page's own at once, slow as each other.
        for id in ["left", "right", "below"] {
            open(&search, id, 4.0, false);
        }
        search.mark_action("s", 0);
        assert!(holds(&search, "click"));

        // One that a second click drops had its answer near: it says nothing
        // of the URL, and neither do two whose answers come after all.
        let hasty = Shared::default();
        for id in ["1", "2", "3"] {
            open(&hasty, id, 3.5, true);
            ends(&hasty, id, false);
            hasty.mark_action("s", 0);
            assert!(holds(&hasty, "next"), "after {id}, dropped");
            ends(&hasty, "next", false);
        }
        let reports = Shared::default();
        open(&reports, "first", 7.0, true);
        open(&reports, "second", 3.5, true);
        assert!(reports.net.lock().unwrap()["s"].brings_nothing("GET http://x.test/api"), "as far as it shows");
        reports.mark_action("s", 0);
        assert!(!holds(&reports, "third"));
        let said = || reports.given_up("s", false, Waited { out: true, answers: true }, false).len();
        reports.net.lock().unwrap().get_mut("s").unwrap().pending.remove("second");
        ends(&reports, "first", true);
        assert_eq!(said(), 1, "the third is data after all: one was answered with another on its way");
        assert!(holds(&reports, "next"));

        // One that the page draws as its response begins, and the next click
        // before it ends: that click's request is its own, each time.
        let drawn = Shared::default();
        for id in ["1", "2", "3"] {
            open(&drawn, id, 4.0, true);
            ev(&drawn, "Network.responseReceived", json!({ "requestId": id, "response": { "status": 200 } }));
            drawn.mark_action("s", 0);
            ev(&drawn, "Network.loadingFinished", json!({ "requestId": id }));
            assert!(holds(&drawn, "next"), "after {id}, drawn");
            ends(&drawn, "next", true);
        }

        // A chat that each action opens anew: the third is known.
        let chat = Shared::default();
        for (id, age) in [("1", 20.0), ("2", 10.0)] {
            assert!(!chat.net.lock().unwrap().get("s").is_some_and(|n| n.brings_nothing("GET http://x.test/api")));
            open(&chat, id, age, true);
            ends(&chat, id, false);
        }
        chat.mark_action("s", 0);
        assert!(!holds(&chat, "3"));
        assert!(chat.given_up("s", false, Waited { out: true, answers: true }, true).is_empty(), "nor is it said");

        // The page's own long poll, answered because of what the action did:
        // the next one is the page's too, and holds nothing.
        let page = Shared::default();
        open(&page, "poll", 2.0, false);
        page.mark_action("s", 0);
        ends(&page, "poll", true);
        assert!(!holds(&page, "again"));
        ends(&page, "again", true);
        assert!(!holds(&page, "and again"), "a quick answer does not end it");
        // One whose response begins at once brings its message at its end.
        let headers = Shared::default();
        open(&headers, "poll", 2.0, false);
        for (last, next) in [("poll", "2"), ("2", "3")] {
            ev(&headers, "Network.responseReceived", json!({ "requestId": last, "response": { "status": 200 } }));
            if let Some(sent) = headers.net.lock().unwrap().get_mut("s").unwrap().pending.get_mut(last) {
                sent.answered = Some(sent.started);
            }
            std::thread::sleep(Duration::from_millis(5));
            headers.mark_action("s", 0);
            ev(&headers, "Network.loadingFinished", json!({ "requestId": last }));
            assert!(!holds(&headers, next), "sent at the end: {next}");
        }
        // The page can send the next one before the last has ended.
        ev(&page, "Network.responseReceived", json!({ "requestId": "and again", "response": { "status": 200 } }));
        page.mark_action("s", 0);
        std::thread::sleep(Duration::from_millis(5));
        assert!(holds(&page, "pressed"), "answered before the action: not because of it");
        ends(&page, "pressed", true);
        let early = Shared::default();
        open(&early, "poll", 2.0, false);
        for (last, next) in [("poll", "2"), ("2", "3")] {
            early.mark_action("s", 0);
            ev(&early, "Network.responseReceived", json!({ "requestId": last, "response": { "status": 200 } }));
            assert!(!holds(&early, next), "sent at the headers: {next}");
            ends(&early, last, true);
        }
        // Nor does a stream that the page drops and opens again on a click.
        let stream = Shared::default();
        let mut sent = aged(Duration::from_secs(20), false);
        sent.answered = std::time::Instant::now().checked_sub(Duration::from_secs(19));
        stream.net.lock().unwrap().entry("s".into()).or_default().pending.insert("0".into(), sent);
        for (drops, id) in [("0", "1"), ("1", "2"), ("2", "3")] {
            stream.mark_action("s", 0);
            ends(&stream, drops, false);
            assert!(!holds(&stream, id), "opened again: {id}");
            ev(&stream, "Network.responseReceived", json!({ "requestId": id, "response": { "status": 200 } }));
            assert!(!stream.late_answer("s", None).0, "it brings no answer that a read could wait for");
        }
        // Slow data that a second click asks for again is still data.
        let filter = Shared::default();
        open(&filter, "all", 2.0, false);
        filter.mark_action("s", 0);
        ends(&filter, "all", false);
        assert!(holds(&filter, "some"));

        // Not so when the answer brought the button that was pressed.
        let list = Shared::default();
        open(&list, "list", 2.0, false);
        list.mark_action("s", 0);
        ends(&list, "list", true);
        list.action_acts("s");
        assert!(holds(&list, "more"));
    }

    /// A request that follows the action's own is the action's too, a
    /// second after the action or later: a token's fetch, then the data's.
    #[test]
    fn a_request_chained_to_the_actions_is_the_actions() {
        let shared = Shared::default();
        let ev = |method: &str, params: Value| note_network(&shared, method, &params, "s");
        let sent = |id: &str| json!({ "requestId": id, "type": "Fetch", "request": { "url": format!("http://x.test/{id}"), "method": "GET" } });
        let by_action = |id: &str| shared.net.lock().unwrap()["s"].pending[id].by_action;
        ev("Network.requestWillBeSent", sent("page"));
        assert!(!by_action("page"));
        shared
            .net
            .lock()
            .unwrap()
            .get_mut("s")
            .unwrap()
            .pending
            .insert("token".into(), aged(Duration::from_millis(1500), true));
        ev("Network.requestWillBeSent", sent("beside"));
        assert!(by_action("beside"), "sent while the action's own is out");
        for id in ["token", "beside"] {
            ev("Network.loadingFinished", json!({ "requestId": id }));
        }
        ev("Network.requestWillBeSent", sent("data"));
        assert!(by_action("data"), "sent as the action's own ended");
    }

    /// What a read gave up on is said, the oldest first, by each read as long
    /// as it may be data.
    #[test]
    fn a_request_given_up_on_is_said_while_it_may_be_data() {
        let shared = Shared::default();
        let with = |f: &dyn Fn(&mut NetState)| f(shared.net.lock().unwrap().entry("s".into()).or_default());
        let put = |sent: Sent| {
            with(&|state| {
                state.pending.clear();
                state.pending.insert("1".into(), sent.clone());
            })
        };
        let ms = Duration::from_millis;
        let said = |out: bool| {
            let open = shared.given_up("s", false, Waited { out, ..Waited::default() }, true);
            open.first().map_or(0, |(_, age)| age.as_secs())
        };
        let none = 0;
        // Several to one URL are one, as old as the oldest.
        put(aged(ms(1200), false));
        with(&|state| {
            state.pending.insert("2".into(), aged(ms(3200), true));
        });
        let open = shared.given_up("s", false, Waited::default(), true);
        assert!(open.len() == 1 && open[0].1 >= ms(3200), "{open:?}");
        assert_eq!(said(false), 3, "nothing has come since");
        // One that started late in a wait is said when that ran out.
        put(aged(ms(1300), true));
        assert_eq!((said(false), said(true)), (none, 1));
        // The last action's own is said as long as it is open, one before
        // that until it is old.
        put(aged(ms(12_000), true));
        with(&|state| state.action_at = std::time::Instant::now().checked_sub(ms(12_500)));
        assert_eq!((said(false), said(false)), (12, 12));
        shared.mark_action("s", 0);
        assert_eq!(said(false), none);
        put(aged(ms(4000), true));
        assert_eq!((said(false), said(false)), (4, 4));
        // The page's own the same, and a later one to that URL too; not once
        // one there was open for longer than data takes.
        for age in [1200, 1400] {
            put(aged(ms(age), false));
            assert_eq!((said(false), said(false)), (1, 1));
        }
        put(aged(ms(11_000), false));
        assert_eq!((said(false), said(false)), (11, none));
        note_network(&shared, "Network.loadingFailed", &json!({ "requestId": "1" }), "s");
        put(aged(ms(1200), false));
        assert_eq!(said(false), none);
        // In a new document it is said anew. A slow poll is said once.
        with(&NetState::new_document);
        for want in [1, none] {
            put(Sent { poll: true, ..aged(ms(1200), false) });
            assert_eq!(said(false), want);
        }
        // An answer that is still coming in counts once a read waited for it.
        with(&NetState::new_document);
        put(Sent { answered: Some(std::time::Instant::now()), ..aged(ms(3200), true) });
        assert_eq!(said(true), none);
        assert_eq!(shared.given_up("s", false, Waited { answers: true, out: false }, true).len(), 1);
    }

    /// An answer that came as the wait ended, or that no wait counts, is one
    /// the page may still be drawing.
    #[test]
    fn a_read_knows_of_an_answer_that_came_just_now() {
        let shared = Shared::default();
        let now = std::time::Instant::now;
        let with = |f: &dyn Fn(&mut NetState)| f(shared.net.lock().unwrap().entry("s".into()).or_default());
        assert_eq!(shared.late_answer("s", None), (false, None));
        // One that moved the clock: only after the wait was over, or when it
        // ran out.
        with(&|state| state.touch("GET http://x.test/a", true));
        assert!(shared.late_answer("s", None).1.is_some());
        assert!(shared.late_answer("s", Some(now())).1.is_none());
        // The page's own slow one moves no clock.
        let mut slow = aged(Duration::from_millis(1200), false);
        let put = |sent: &Sent| {
            with(&|state| {
                state.pending.insert("slow".into(), sent.clone());
            })
        };
        put(&slow);
        assert_eq!(shared.late_answer("s", Some(now())), (false, None));
        slow.answered = Some(now());
        put(&slow);
        assert!(shared.late_answer("s", Some(now())).0, "coming in");
        note_network(&shared, "Network.loadingFinished", &json!({ "requestId": "slow" }), "s");
        let (coming, ended) = shared.late_answer("s", Some(now()));
        assert!(!coming && ended.is_some_and(|t| t.elapsed() < Duration::from_secs(1)));
    }

    #[test]
    fn a_snapshot_skips_the_quiet_wait_only_after_a_wait_with_no_new_request() {
        // No wait yet: never skip.
        assert!(!skip_quiet_wait(None, 0, 0));
        // Wait succeeded, no new request, none in flight: skip.
        assert!(skip_quiet_wait(Some(3), 3, 0));
        // A request started after the wait: do not skip, even once it lands.
        assert!(!skip_quiet_wait(Some(3), 4, 0));
        // A request still in flight: do not skip.
        assert!(!skip_quiet_wait(Some(3), 3, 1));
    }

    /// A save answered with no content is waited for each time. A POST so
    /// answered is a save if an action sent it to the page's own site, and a
    /// beacon if not.
    #[test]
    fn a_save_with_no_content_back_is_no_beacon() {
        let page = Some("http://x.test/list");
        for (method, by_action, page, same_site, holds) in [
            ("PUT", false, page, None, 1),
            ("PATCH", false, page, None, 1),
            ("DELETE", false, page, None, 1),
            ("POST", false, page, None, 0),
            ("POST", true, page, None, 1),
            ("POST", true, Some("http://shop.test/"), None, 0),
            ("POST", true, Some("http://app.x.test/"), Some(true), 1),
            ("POST", true, page, Some(false), 0),
        ] {
            let shared = Shared::default();
            let ev = |event: &str, params: Value| note_network(&shared, event, &params, "s");
            let sent = |id: &str| {
                let mut request = json!({ "url": "http://x.test/row/1", "method": method });
                if let Some(same) = same_site {
                    request["isSameSite"] = json!(same);
                }
                json!({ "requestId": id, "type": "Fetch", "documentURL": page, "request": request })
            };
            if by_action {
                shared.mark_action("s", 0);
            }
            ev("Network.requestWillBeSent", sent("1"));
            ev("Network.responseReceived", json!({ "requestId": "1", "response": { "status": 204 } }));
            ev("Network.loadingFinished", json!({ "requestId": "1" }));
            shared.mark_action("s", 0);
            ev("Network.requestWillBeSent", sent("2"));
            assert_eq!(
                shared.net_state("s").0,
                holds,
                "{method} by an action: {by_action}, from {page:?} {same_site:?}"
            );
        }
    }

    /// Beacons whose 204s come back after the next beacon started leave
    /// the quiet clock where data left it, in any order of events.
    #[test]
    fn interleaved_beacons_leave_the_quiet_clock_alone() {
        let shared = Shared::default();
        let ev = |method: &str, params: Value| note_network(&shared, method, &params, "s");
        let sent = |id: &str, method: &str, url: &str| json!({ "requestId": id, "type": "Fetch", "request": { "url": url, "method": method } });
        // Data first: it sets the clock.
        ev("Network.requestWillBeSent", sent("d", "GET", "http://x.test/api"));
        ev("Network.loadingFinished", json!({ "requestId": "d" }));
        let (_, after_data) = shared.net_state("s");
        assert!(after_data.is_some());
        // Two beacons out before either answers.
        ev("Network.requestWillBeSent", sent("b1", "POST", "http://x.test/collect"));
        ev("Network.requestWillBeSent", sent("b2", "POST", "http://x.test/collect?e=2"));
        assert_eq!(shared.net_state("s").0, 2);
        ev("Network.responseReceived", json!({ "requestId": "b1", "response": { "status": 204 } }));
        // The second, same URL, no longer counts either.
        let (pending, last) = shared.net_state("s");
        assert_eq!((pending, last), (0, after_data), "the clock is back where the data left it");
        ev("Network.loadingFinished", json!({ "requestId": "b1" }));
        ev("Network.responseReceived", json!({ "requestId": "b2", "response": { "status": 204 } }));
        ev("Network.loadingFinished", json!({ "requestId": "b2" }));
        assert_eq!(shared.net_state("s"), (0, after_data));
        // A later beacon to that URL is background from the start.
        ev("Network.requestWillBeSent", sent("b3", "POST", "http://x.test/collect"));
        assert_eq!(shared.net_state("s"), (0, after_data));
    }

    #[test]
    fn globs() {
        assert!(glob_match("*", "http://a/b"));
        assert!(glob_match("*/api/*", "http://h:1/api/cart?x=1"));
        assert!(glob_match("*.png", "http://h/i/logo.png"));
        assert!(!glob_match("*.png", "http://h/i/logo.png?v=2"));
        assert!(glob_match("http://h/?", "http://h/a"));
        assert!(!glob_match("http://h/?", "http://h/ab"));
        assert!(glob_match("*doubleclick*", "https://ad.doubleclick.net/x"));
    }

    fn method_of(a: Answer) -> &'static str {
        match a {
            Answer::Send(m, _) => m,
            Answer::Modify { .. } => "modify",
            Answer::Deny { .. } => "Fetch.failRequest",
        }
    }

    fn answer_is_deny(a: &Answer) -> bool {
        matches!(a, Answer::Deny { .. })
    }

    fn allowlist(shared: &Shared, scope: &str, list: &str, docs_only: bool) {
        shared.set_allow_policy(scope, Some(crate::domains::DomainPolicy::parse(list, docs_only).unwrap()));
    }

    #[test]
    fn allowlist_runs_before_routes_and_names_the_denied_host() {
        let shared = Shared::default();
        shared.register("s", "t", "");
        // A fulfill rule for the denied host must not win over the policy.
        shared.routes.lock().unwrap().insert(
            "".into(),
            vec![Route {
                pattern: "*".into(),
                action: RouteAction::Fulfill { status: 200, headers: vec![], body_base64: "".into() },
                hits: 0,
            }],
        );
        allowlist(&shared, "", "example.com", false);
        let denied = route_answer(&shared, "s", "1", "GET", "https://evil.example.org/x", false, "", "Script");
        assert!(answer_is_deny(&denied), "a denied host is a Deny, not a route answer");
        assert_eq!(denied, Answer::Deny { request_id: "1".into(), host: "evil.example.org".into() });
        assert_eq!(shared.denied_summary("").as_slice(), &[("evil.example.org".to_string(), 1)]);
        // An allowed host still reaches the route rule.
        let ok = route_answer(&shared, "s", "2", "GET", "https://example.com/x", false, "", "Script");
        assert!(!answer_is_deny(&ok));
        assert_eq!(method_of(ok), "Fetch.fulfillRequest");
        // Removing every route must not disable the policy.
        shared.routes.lock().unwrap().remove("");
        assert!(answer_is_deny(&route_answer(
            &shared,
            "s",
            "3",
            "GET",
            "https://evil.example.org/x",
            false,
            "",
            "Script"
        )));
    }

    /// Stored localStorage is put back once for each site, and again only
    /// in a new browser or when it is loaded again. `reset` drops it.
    #[test]
    fn stored_items_are_put_back_once_for_each_site() {
        let shared = Shared::default();
        let state = |site: &str| json!({ "origin": site, "localStorage": [{ "name": "token", "value": "t" }] });
        let script = |tab: &str, id: &str| (tab.to_string(), id.to_string());
        let sites = |shared: &Shared, scope: &str| -> Vec<(String, bool)> {
            let stored = shared.stored.lock().unwrap();
            stored.get(scope).into_iter().flatten().map(|s| (s.origin.clone(), s.back)).collect()
        };
        let (a, b) = ("http://a.test".to_string(), "http://b.test".to_string());
        shared.store("ctx", &[state(&a), state(&b)]);
        shared.stored.lock().unwrap().get_mut("ctx").unwrap()[0].scripts = vec![script("1", "7"), script("2", "3")];
        assert!(shared.stored_is_back("other", &a).is_empty(), "another session's page of that site");
        assert_eq!(shared.stored_is_back("ctx", &a), [script("1", "7"), script("2", "3")], "in every tab");
        assert!(shared.stored_is_back("ctx", &a).is_empty());
        assert_eq!(sites(&shared, "ctx"), [(a.clone(), true), (b.clone(), false)]);

        // What a tab was read to hold replaces what was loaded, once the
        // site has had it; nothing, and nothing is put back.
        let holds = |shared: &Shared, scope: &str| -> Vec<String> {
            let stored = shared.stored.lock().unwrap();
            stored.get(scope).into_iter().flatten().map(|s| s.items[0]["value"].as_str().unwrap().to_string()).collect()
        };
        let newer = |site: &str| json!({ "origin": site, "localStorage": [{ "name": "token", "value": "newer" }] });
        shared.stored_holds("ctx", &[a.clone(), b.clone()], &[newer(&a), newer(&b)]);
        assert_eq!(holds(&shared, "ctx"), ["newer", "t"], "b had no page yet");
        shared.stored_holds("ctx", &["http://else.test".to_string()], &[]);
        assert_eq!(holds(&shared, "ctx"), ["newer", "t"], "a tab somewhere else says nothing of them");
        let signed_out = Shared::default();
        signed_out.take_settings(&shared, "ctx", "");
        signed_out.stored_is_back("", &a);
        signed_out.stored_holds("", std::slice::from_ref(&a), &[]);
        assert_eq!(sites(&signed_out, ""), [(b.clone(), false)]);

        let new_browser = Shared::default();
        new_browser.take_settings(&shared, "ctx", "");
        assert_eq!(sites(&new_browser, ""), [(a.clone(), false), (b.clone(), false)]);

        shared.stored.lock().unwrap().get_mut("ctx").unwrap()[1].scripts = vec![script("1", "8")];
        assert_eq!(shared.store("ctx", &[state(&a), state(&b)]), [script("1", "8")], "replaced: its scripts go");
        assert_eq!(sites(&shared, "ctx"), [(a, false), (b, false)]);
        shared.move_scope("ctx", "next", true);
        assert_eq!((sites(&shared, "ctx"), sites(&shared, "next")), (vec![], vec![]));
    }

    /// A WebSocket to a host that is not on the list counts as refused where
    /// the context is closed to the list, and only there: elsewhere it got
    /// through, and saying otherwise would hide that.
    #[test]
    fn a_websocket_the_closed_context_fails_is_named() {
        let shared = Shared::default();
        shared.register("s", "t", "ctx");
        let opened = |url: &str| note_unpaused(&shared, &json!({ "requestId": "1", "url": url }), "s");
        allowlist(&shared, "ctx", "example.com", false);
        opened("wss://chat.example.org/live");
        assert!(shared.denied_summary("ctx").is_empty(), "it was not refused");
        let mut list = crate::domains::DomainPolicy::parse("example.com", false).unwrap();
        list.closed = true;
        shared.set_allow_policy("ctx", Some(list));
        opened("wss://example.com/live");
        opened("wss://chat.example.org/live?token=secret");
        assert_eq!(shared.denied_summary("ctx"), [("chat.example.org".to_string(), 1)]);
    }

    #[test]
    fn allowlist_unknown_session_is_denied_not_default_scope() {
        let shared = Shared::default();
        shared.register("known", "t", "");
        allowlist(&shared, "", "example.com", false);
        // Never registered: denied, even though the default scope has a
        // policy that would allow this host for its own tabs.
        assert!(answer_is_deny(&route_answer(
            &shared,
            "ghost",
            "1",
            "GET",
            "https://example.com/x",
            false,
            "",
            "Script"
        )));
        // With no policy anywhere, an unknown session is unaffected.
        let bare = Shared::default();
        assert_eq!(
            method_of(route_answer(&bare, "ghost", "1", "GET", "https://example.com/x", false, "", "Script")),
            "Fetch.continueRequest"
        );
    }

    #[test]
    fn allowlist_docs_only_checks_top_level_navigation_only() {
        let shared = Shared::default();
        shared.register("s", "t-main", "");
        allowlist(&shared, "", "example.com", true);
        // Top-level navigation to another host: denied, on every hop.
        assert!(answer_is_deny(&route_answer(
            &shared,
            "s",
            "1",
            "GET",
            "https://other.org/",
            false,
            "t-main",
            "Document"
        )));
        // A subframe document, a script and a fetch to the same host pass:
        // docs-only is a navigation restriction, not exfiltration protection.
        for (frame, kind) in [("t-sub", "Document"), ("t-main", "Script"), ("t-main", "Fetch")] {
            assert_eq!(
                method_of(route_answer(&shared, "s", "2", "GET", "https://other.org/x", false, frame, kind)),
                "Fetch.continueRequest",
                "{kind} in {frame}"
            );
        }
        // An allowed top-level navigation passes.
        assert_eq!(
            method_of(route_answer(&shared, "s", "3", "GET", "https://example.com/", false, "t-main", "Document")),
            "Fetch.continueRequest"
        );
    }

    #[test]
    fn browser_pause_judges_popups_by_their_opener() {
        let shared = Shared::default();
        shared.intercept_all.store(INTERCEPT_OWN, Ordering::Relaxed);
        shared.register("s", "tab", "a");
        allowlist(&shared, "a", "example.com", false);
        // window.open from the tab, then a popup of that popup: neither is a
        // tab yet, both are the tab's scope, and their documents top-level.
        shared.openers.lock().unwrap().insert("pop".into(), "tab".into());
        shared.openers.lock().unwrap().insert("pop2".into(), "pop".into());
        assert_eq!(frame_owner(&shared, "pop"), Some(("a".into(), true)));
        assert_eq!(frame_owner(&shared, "pop2"), Some(("a".into(), true)));
        let v = browser_verdict(&shared, "https://evil.org/x", "pop", "Document");
        assert_eq!(v, Some(("evil.org".to_string(), vec!["a".to_string()])));
        assert_eq!(browser_verdict(&shared, "https://example.com/", "pop2", "Document"), None);
        // A subframe of a tab is the tab's, not top-level.
        shared.frame_scopes.lock().unwrap().insert("sub".into(), "a".into());
        assert_eq!(frame_owner(&shared, "sub"), Some(("a".into(), false)));
        // Docs-only: the popup's document is checked, its subresources not.
        allowlist(&shared, "a", "example.com", true);
        assert!(browser_verdict(&shared, "https://evil.org/", "pop", "Document").is_some());
        assert_eq!(browser_verdict(&shared, "https://evil.org/i.png", "pop", "Image"), None);
        assert_eq!(browser_verdict(&shared, "https://evil.org/", "sub", "Document"), None);
    }

    #[test]
    fn a_lightpanda_popup_is_followed_from_either_kind_and_closed_when_the_allowlist_refuses_it() {
        let shared = Shared::default();
        shared.single_target.store(true, Ordering::Relaxed);
        shared.register("tab-s", "tab", "");
        let nav = |session: &str, frame: &str, url: &str| {
            note_popup(&shared, "Page.frameStartedNavigating", &json!({ "frameId": frame, "url": url }), session)
        };
        let attach = |target: &str, session: &str, opener: &str| {
            let info = json!({ "targetId": target, "type": "page", "url": "about:blank", "openerId": opener });
            note_popup(&shared, "Target.attachedToTarget", &json!({ "sessionId": session, "targetInfo": info }), "")
        };
        // 1.0.8: a top-level frame in the tab's own session, not a child.
        assert_eq!(nav("tab-s", "tab", "http://a.test/self"), None, "the tab's own navigation");
        assert_eq!(nav("tab-s", "f1", "http://a.test/one"), None);
        assert_eq!(shared.take_popups(), vec!["http://a.test/one".to_string()]);
        // 1.0.10: a target of its own, attached as it opens; its main frame
        // navigates on its session. No allowlist: followed, not closed.
        assert_eq!(attach("p1", "p1-s", "tab"), None);
        assert_eq!(nav("p1-s", "p1", "http://b.test/two"), None);
        assert_eq!(shared.take_popups(), vec!["http://b.test/two".to_string()]);
        // A target opened by no page (none here, but not a popup either).
        assert_eq!(attach("t2", "t2-s", ""), None);
        assert_eq!(shared.popup_targets.lock().unwrap().len(), 1);
        // With the tab's allowlist: an allowed popup stays until followed,
        // a refused one is closed at once and remembered as refused.
        allowlist(&shared, "", "a.test", false);
        assert_eq!(attach("p2", "p2-s", "tab"), None);
        assert_eq!(nav("p2-s", "p2", "http://a.test/ok"), None);
        assert_eq!(attach("p3", "p3-s", "tab"), None);
        assert_eq!(nav("p3-s", "p3", "http://evil.test/?q=secret"), Some("p3".to_string()));
        assert_eq!(*shared.popups_refused.lock().unwrap(), vec!["http://evil.test/?q=secret".to_string()]);
        // Both are still followed: the refused one is refused in the tab.
        assert_eq!(
            shared.take_popups(),
            vec!["http://a.test/ok".to_string(), "http://evil.test/?q=secret".to_string()]
        );
        // The engine's word that a popup went drops it from the list.
        note_popup(&shared, "Target.targetDestroyed", &json!({ "targetId": "p1" }), "");
        note_popup(&shared, "Target.detachedFromTarget", &json!({ "targetId": "p3", "sessionId": "p3-s" }), "");
        let left: Vec<String> = shared.popup_targets.lock().unwrap().iter().map(|(t, _, _)| t.clone()).collect();
        assert_eq!(left, vec!["p2".to_string()]);
    }

    #[test]
    fn browser_pause_fails_closed_only_on_what_this_process_owns() {
        let shared = Shared::default();
        shared.register("s", "tab", "a");
        allowlist(&shared, "a", "example.com", false);
        // A request no tab made (a worker's, frame unknown): refused in a
        // browser of this process's own, when no policy here allows it.
        shared.intercept_all.store(INTERCEPT_OWN, Ordering::Relaxed);
        assert_eq!(
            browser_verdict(&shared, "https://evil.org/x", "", "Fetch"),
            Some(("evil.org".to_string(), vec!["a".to_string()]))
        );
        assert_eq!(browser_verdict(&shared, "https://example.com/x", "", "Fetch"), None);
        assert_eq!(browser_verdict(&shared, "data:text/plain,x", "", "Fetch"), None);
        // A session here without an allowlist may own it: it goes on.
        shared.register("s2", "tab2", "b");
        assert_eq!(browser_verdict(&shared, "https://evil.org/x", "", "Fetch"), None);
        // In a shared browser it may be another process's: it goes on.
        let shared = Shared::default();
        shared.register("s", "tab", "a");
        allowlist(&shared, "a", "example.com", false);
        shared.intercept_all.store(INTERCEPT_SHARED, Ordering::Relaxed);
        assert_eq!(browser_verdict(&shared, "https://evil.org/x", "", "Fetch"), None);
        // A tab of this process is judged by its own policy either way.
        assert!(browser_verdict(&shared, "https://evil.org/x", "tab", "Document").is_some());
    }

    #[test]
    fn allowlist_moves_with_reset_and_drops_with_reset_all() {
        let shared = Shared::default();
        shared.register("s", "t", "ctx");
        allowlist(&shared, "ctx", "example.com", false);
        shared.move_scope("ctx", "ctx2", true);
        assert!(shared.allow_policy("ctx2").is_some());
        assert!(shared.allow_policy("ctx").is_none());
        shared.move_scope("ctx2", "ctx3", false);
        assert!(shared.allow_policy("ctx3").is_none());
    }

    fn entry(method: &str, url: &str, status: u16, body: &str) -> HarEntry {
        HarEntry {
            method: method.into(),
            url: url.into(),
            status,
            headers: vec![],
            body_base64: body.into(),
            used: false,
        }
    }

    #[test]
    fn har_replays_in_order_then_repeats_the_last() {
        let shared = Shared::default();
        shared.register("s", "t", "");
        let entries = vec![
            entry("GET", "http://h/n", 200, "MQ=="),
            entry("POST", "http://h/n", 201, ""),
            entry("GET", "http://h/n", 200, "Mg=="),
            entry("GET", "http://h/gone", 0, ""),
        ];
        shared.routes.lock().unwrap().entry(String::new()).or_default().push(Route {
            pattern: "*".into(),
            action: RouteAction::Har { entries, not_found_continue: false },
            hits: 0,
        });
        let body = |a: Answer| match a {
            Answer::Send(_, p) => p["body"].as_str().unwrap_or("").to_string(),
            _ => panic!(),
        };
        assert_eq!(body(route_answer(&shared, "s", "1", "GET", "http://h/n", false, "", "")), "MQ==");
        assert_eq!(body(route_answer(&shared, "s", "2", "GET", "http://h/n", false, "", "")), "Mg==");
        assert_eq!(body(route_answer(&shared, "s", "3", "GET", "http://h/n", false, "", "")), "Mg==");
        let Answer::Send(_, p) = route_answer(&shared, "s", "4", "POST", "http://h/n", false, "", "") else { panic!() };
        assert_eq!(p["responseCode"], 201);
        assert_eq!(
            method_of(route_answer(&shared, "s", "5", "GET", "http://h/gone", false, "", "")),
            "Fetch.failRequest"
        );
        assert_eq!(
            method_of(route_answer(&shared, "s", "6", "GET", "http://h/other", false, "", "")),
            "Fetch.failRequest"
        );
        if let RouteAction::Har { not_found_continue, .. } =
            &mut shared.routes.lock().unwrap().get_mut("").unwrap()[0].action
        {
            *not_found_continue = true;
        }
        assert_eq!(
            method_of(route_answer(&shared, "s", "7", "GET", "http://h/other", false, "", "")),
            "Fetch.continueRequest"
        );
    }

    #[test]
    fn modify_rules_act_at_the_response_stage_only() {
        let shared = Shared::default();
        shared.register("s", "t", "");
        shared.routes.lock().unwrap().entry(String::new()).or_default().push(Route {
            pattern: "*/api/*".into(),
            action: RouteAction::Modify { set_headers: vec![("x-a".into(), "1".into())], replace: vec![] },
            hits: 0,
        });
        assert_eq!(
            method_of(route_answer(&shared, "s", "1", "GET", "http://h/api/x", false, "", "")),
            "Fetch.continueRequest"
        );
        assert_eq!(method_of(route_answer(&shared, "s", "1", "GET", "http://h/api/x", true, "", "")), "modify");
    }

    #[test]
    fn modified_responses_lose_length_and_encoding() {
        assert_eq!(replace_bytes(b"a-b-a", b"a", b"xy"), b"xy-b-xy");
        assert_eq!(replace_bytes(b"abc", b"", b"z"), b"abc");
        let original = json!([
            { "name": "Content-Type", "value": "text/html" },
            { "name": "Content-Length", "value": "5" },
            { "name": "content-encoding", "value": "gzip" },
            { "name": "X-Drop", "value": "1" },
        ]);
        let set = vec![("x-drop".to_string(), String::new()), ("X-New".to_string(), "2".to_string())];
        assert_eq!(
            modified_headers(&original, &set),
            vec![("Content-Type".to_string(), "text/html".to_string()), ("X-New".to_string(), "2".to_string())]
        );
    }

    #[test]
    fn first_matching_route_answers() {
        let shared = Shared::default();
        shared.register("s1", "t1", "");
        shared.routes.lock().unwrap().entry(String::new()).or_default().extend([
            Route { pattern: "*.png".into(), action: RouteAction::Abort, hits: 0 },
            Route {
                pattern: "*/api/*".into(),
                action: RouteAction::Fulfill {
                    status: 200,
                    headers: vec![("content-type".into(), "application/json".into())],
                    body_base64: "e30=".into(),
                },
                hits: 0,
            },
        ]);
        assert_eq!(
            method_of(route_answer(&shared, "s1", "1", "GET", "http://h/a.png", false, "", "")),
            "Fetch.failRequest"
        );
        let Answer::Send(m, p) = route_answer(&shared, "s1", "2", "GET", "http://h/api/x", false, "", "") else {
            panic!()
        };
        assert_eq!((m, p["responseCode"].as_u64()), ("Fetch.fulfillRequest", Some(200)));
        assert_eq!(
            method_of(route_answer(&shared, "s1", "3", "GET", "http://h/", false, "", "")),
            "Fetch.continueRequest"
        );
        assert_eq!(shared.routes.lock().unwrap()[""][0].hits, 1);
    }

    #[test]
    fn scopes_keep_their_routes_and_dialogs_apart() {
        let shared = Shared::default();
        shared.register("a", "ta", "ctx-a");
        shared.register("b", "tb", "ctx-b");
        shared
            .routes
            .lock()
            .unwrap()
            .insert("ctx-a".into(), vec![Route { pattern: "*".into(), action: RouteAction::Abort, hits: 0 }]);
        assert_eq!(method_of(route_answer(&shared, "a", "1", "GET", "http://h/", false, "", "")), "Fetch.failRequest");
        assert_eq!(
            method_of(route_answer(&shared, "b", "2", "GET", "http://h/", false, "", "")),
            "Fetch.continueRequest"
        );
        shared.policy.lock().unwrap().insert("ctx-b".into(), DialogPolicy { accept: false, prompt_text: None });
        assert!(shared.policy_for("ctx-a").accept);
        assert!(!shared.policy_for("ctx-b").accept);
        shared.dialogs.lock().unwrap().push(("ctx-a".into(), json!({"type": "alert"})));
        assert!(shared.take_dialogs("ctx-b").is_empty());
        // `reset` moves a scope along; `reset --all` drops what it held.
        shared.move_scope("ctx-a", "ctx-a2", true);
        assert_eq!(shared.take_dialogs("ctx-a2").len(), 1);
        assert!(shared.routes.lock().unwrap().contains_key("ctx-a2"));
        shared.move_scope("ctx-b", "ctx-b2", false);
        assert!(shared.policy_for("ctx-b2").accept);
    }

    #[test]
    fn a_page_side_dialog_report_is_read_as_data_with_bounds() {
        let payload = |v: Value| json!(v.to_string());
        let d = page_dialog(&payload(json!({"type": "confirm", "message": "Delete?", "accepted": true}))).unwrap();
        assert_eq!(d, json!({"type": "confirm", "message": "Delete?", "accepted": true}));
        // The page can call the binding too: only the three kinds, and a
        // message clipped on a character boundary.
        assert!(page_dialog(&payload(json!({"type": "beforeunload", "message": ""}))).is_none());
        assert!(page_dialog(&json!("not json")).is_none());
        assert!(page_dialog(&json!(7)).is_none());
        let long = "é".repeat(PAGE_DIALOG_MESSAGE_MAX);
        let d = page_dialog(&payload(json!({"type": "alert", "message": long}))).unwrap();
        let m = d["message"].as_str().unwrap();
        assert!(m.len() <= PAGE_DIALOG_MESSAGE_MAX && m.len() >= PAGE_DIALOG_MESSAGE_MAX - 1, "{}", m.len());
        assert_eq!(d["accepted"], false, "no accepted field reads as dismissed");
    }

    #[test]
    fn the_page_side_script_carries_the_policy_as_literals() {
        let s = page_dialog_script(&DialogPolicy { accept: false, prompt_text: None });
        assert!(s.contains("accept: false, text: null"), "{s}");
        let s = page_dialog_script(&DialogPolicy { accept: true, prompt_text: Some("a'b\"c</script>".into()) });
        assert!(s.contains(r#"accept: true, text: "a'b\"c</script>""#), "{s}");
        assert!(s.contains(DIALOG_BINDING));
        // Asked only where `confirm` is not the browser's own operation.
        assert!(dialog_probe_expression().starts_with("typeof confirm !== 'function' || !('prototype' in confirm)"));
    }
}
