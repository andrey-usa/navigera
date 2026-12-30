//! Frames for a tab that nobody sees.
//!
//! Chrome draws nothing of a tab behind another one, or in a window that is
//! minimized or covered. A page's own frames stop there: no
//! `requestAnimationFrame`, no lazy loading, no end of a transition, and a
//! mouse move waits five seconds for a frame before the page hears of it.
//!
//! A capture gives such a tab its frames. While one is out, the page draws
//! as in front, the first frame after 2 to 32 ms (Chrome 159 and 161, behind
//! a tab and in a minimized window), and it goes on to see itself as hidden.
//! `Emulation.setFocusEmulationEnabled` has the tab drawn too, but tells the
//! page that it is visible, so that a mail page in a person's own browser
//! may mark its messages as read; and turned on for each command, it is down
//! to a frame a second from the fourth on, since Chrome slows a tab whose
//! frames nobody takes.
//!
//! The captures go over a session of their own. Chrome emulates a size for a
//! capture of an element or of the full page, and puts back after it what
//! the same session had set before: two of them at once, or one across a
//! `set viewport`, leave the tab with the wrong size (13 of 15 times on
//! Chrome 157). Over two sessions it was right 551 of 551 times on Chrome
//! 157, 159 and 161.
//!
//! A capture's answer waits until something draws the tab again, for seconds
//! in a tab where nothing does. The next capture has it answered. So a
//! screenshot of a hidden tab gets such captures until its picture is there.
//!
//! A page that comes in while a capture is out begins as a visible one, and
//! is told some milliseconds later that it is hidden. So none is asked for
//! while the tab is on its way to another page, and navigera's own `goto`
//! waits for those that are out.
use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use futures_util::stream::{FuturesUnordered, StreamExt as _};
use serde_json::{json, Value};
use tokio::sync::{oneshot, Mutex, Notify};
use tokio::time::Instant;

use super::client::CdpClient;
use super::events::Shared;

/// A command that is still running after this long asks whether its tab is
/// hidden. One that acts mostly knows by then: the page says so with its
/// first answer. So a tab in front gets this one short question, and only
/// from a command that takes its time.
const LATE: Duration = Duration::from_millis(100);

/// A command that may lead to another page (a click on a link) has the tab
/// drawn this long after it has begun: by then the page is on its way.
const SOON: Duration = Duration::from_millis(15);

/// How long a `goto` waits for the frames that have begun, and for Chrome
/// to have the tab hidden again after the last of them.
const LET_GO: Duration = Duration::from_millis(300);
const HIDDEN_AGAIN: Duration = Duration::from_millis(50);

/// A page that has come in has no capture for this long: its first script
/// may not have run yet.
const JUST_IN: Duration = Duration::from_millis(100);

/// From a capture to the next, which has both answered some 30 ms later.
/// With a change to draw the first is answered alone, in 33 ms.
const PAIR: Duration = Duration::from_millis(40);

/// How long the answers of a pair are waited for before the next pair.
const NEXT: Duration = Duration::from_millis(150);

/// How long any one answer is waited for.
const ANSWER: Duration = Duration::from_secs(2);

/// From one frame's last answer to the next frame; from `LONG` on, a
/// command only waits for something, and `LONG_GAP` is enough.
const GAP: Duration = Duration::from_millis(30);
const LONG: Duration = Duration::from_secs(1);
const LONG_GAP: Duration = Duration::from_millis(500);

/// A tab, for its frames.
pub struct Unseen {
    client: CdpClient,
    shared: Arc<Shared>,
    target: String,
    /// navigera's session on the tab.
    session: String,
    /// The one the captures go over, opened for the first of them.
    own: Mutex<Option<String>>,
    /// The tab was hidden when a command last looked.
    hidden: AtomicBool,
    /// Told each time it was.
    known: Notify,
    /// How many commands that act have begun.
    acted: AtomicU64,
    /// How many frames have begun and are not over, and when the last was.
    out: AtomicUsize,
    ended: std::sync::Mutex<Option<Instant>>,
    /// How many commands want none (see [`Unseen::let_go`]).
    held: AtomicUsize,
}

/// Until this is dropped, no capture of a tab is asked for.
pub struct Held<'a>(&'a Unseen);

impl Drop for Held<'_> {
    fn drop(&mut self) {
        self.0.held.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Unseen {
    pub fn new(client: &CdpClient, shared: &Arc<Shared>, target: &str, session: &str) -> Arc<Self> {
        Arc::new(Self {
            client: client.clone(),
            shared: Arc::clone(shared),
            target: target.to_string(),
            session: session.to_string(),
            own: Mutex::default(),
            hidden: AtomicBool::default(),
            known: Notify::default(),
            acted: AtomicU64::default(),
            out: AtomicUsize::default(),
            ended: std::sync::Mutex::default(),
            held: AtomicUsize::default(),
        })
    }

    /// The page has said whether it is hidden.
    pub fn saw(&self, hidden: bool) {
        self.hidden.store(hidden, Ordering::Relaxed);
        if hidden {
            self.known.notify_waiters();
        }
    }

    fn is_hidden(&self) -> bool {
        self.hidden.load(Ordering::Relaxed)
    }

    /// The tab is on its way to another page, or about to be, or that page
    /// has just come in.
    fn leaves(&self) -> bool {
        let nav = self.shared.nav_state(&self.session);
        self.held.load(Ordering::SeqCst) > 0 || nav.leaves() || nav.committed_at.is_some_and(|t| t.elapsed() < JUST_IN)
    }

    /// The last frame has just ended, or is not over.
    fn is_drawn(&self) -> bool {
        self.out.load(Ordering::SeqCst) > 0 || self.ended.lock().unwrap().is_some_and(|t| t.elapsed() < HIDDEN_AGAIN)
    }

    /// Before the tab is sent to another page: no capture is out any more,
    /// and none is asked for until what this gives is dropped.
    pub async fn let_go(&self) -> Held<'_> {
        self.held.fetch_add(1, Ordering::SeqCst);
        let held = Held(self);
        let begun = Instant::now();
        while self.is_drawn() && begun.elapsed() < LET_GO {
            tokio::time::sleep(Duration::from_millis(3)).await;
        }
        held
    }

    /// Whether the page is hidden, asked of the page. None without an answer.
    async fn look(&self) -> Option<bool> {
        let ask = json!({ "expression": "document.visibilityState === 'hidden'", "returnByValue": true });
        let seen = self.client.send_harmless("Runtime.evaluate", ask, Some(&self.session), ANSWER).await.ok()?;
        let hidden = seen.pointer("/result/value")?.as_bool()?;
        self.saw(hidden);
        Some(hidden)
    }

    /// The session for the captures.
    async fn own(&self) -> Option<String> {
        let mut own = self.own.lock().await;
        if own.is_none() {
            let ask = json!({ "targetId": self.target, "flatten": true });
            let attached = self.client.send_harmless("Target.attachToTarget", ask, None, ANSWER).await.ok()?;
            *own = attached.get("sessionId").and_then(Value::as_str).map(str::to_string);
        }
        own.clone()
    }

    /// One capture, the whole viewport as small as it gets, and its answer.
    async fn capture(&self) {
        let Some(own) = self.own().await else { return };
        let least = json!({ "format": "jpeg", "quality": 1, "optimizeForSpeed": true });
        let _ = self.client.send_harmless("Page.captureScreenshot", least, Some(&own), ANSWER).await;
    }

    /// One frame: a capture, and those it takes to have it answered. None
    /// where another page is on its way, but a moment. A frame that has
    /// begun is seen to its end, whether it is still waited for or not.
    async fn frame(self: &Arc<Self>) {
        if self.leaves() {
            return tokio::time::sleep(GAP).await;
        }
        let tab = Arc::clone(self);
        let whole = async move {
            tab.out.fetch_add(1, Ordering::SeqCst);
            // Not if a `goto` has begun since.
            if !tab.leaves() {
                tab.whole_frame().await;
                *tab.ended.lock().unwrap() = Some(Instant::now());
            }
            tab.out.fetch_sub(1, Ordering::SeqCst);
        };
        let _ = tokio::spawn(whole).await;
    }

    async fn whole_frame(&self) {
        let mut out = FuturesUnordered::new();
        let begun = Instant::now();
        while begun.elapsed() < ANSWER {
            for wait in [PAIR, NEXT] {
                out.push(self.capture());
                let all = async { while out.next().await.is_some() {} };
                if tokio::time::timeout(wait, all).await.is_ok() {
                    return;
                }
            }
        }
    }

    /// Frames, one after another, for as long as the tab is hidden.
    async fn draw(self: &Arc<Self>) {
        while self.is_hidden() && self.look().await == Some(true) {
            self.frame().await;
        }
    }

    /// The answer of `screenshot`, a capture of this tab. A hidden tab, where
    /// it could wait for seconds or for ever, is drawn until it comes.
    pub async fn answered<T>(self: &Arc<Self>, screenshot: impl Future<Output = T>) -> T {
        tokio::pin!(screenshot);
        loop {
            tokio::select! {
                biased;
                answer = &mut screenshot => return answer,
                () = self.draw() => {}
            }
            // In front, as far as is known: the command's own look, or that
            // of its frames, may find otherwise.
            tokio::select! {
                biased;
                answer = &mut screenshot => return answer,
                () = self.known.notified() => {}
            }
        }
    }
}

/// A command's frames, until this is dropped: see [`frames`].
pub struct Frames {
    _running: oneshot::Sender<()>,
}

/// What a command does to a page, for its frames.
#[derive(Clone, Copy, PartialEq)]
pub enum Does {
    /// It reads it, or waits for something.
    Reads,
    /// It acts on it, and may lead to another one.
    Acts,
    /// It moves the mouse over it, or scrolls it: at once in a tab that is
    /// drawn, and after five seconds in one that isn't.
    Moves,
}

/// Give a tab its frames while a command runs, if it is hidden. For one that
/// acts, once more after it: what a scroll brings into view loads, and what
/// a click leaves to the next frame happens.
pub fn frames(runtime: &tokio::runtime::Handle, tab: &Arc<Unseen>, does: Does) -> Frames {
    let acts = does != Does::Reads;
    let (running, mut ended) = oneshot::channel::<()>();
    let tab = Arc::clone(tab);
    let mine = if acts { tab.acted.fetch_add(1, Ordering::Relaxed) + 1 } else { 0 };
    let hidden = acts && tab.is_hidden();
    runtime.spawn(async move {
        let mut over = false;
        if !hidden {
            tokio::select! {
                biased;
                _ = &mut ended => {
                    if !acts || !tab.is_hidden() {
                        return;
                    }
                    over = true;
                }
                () = tab.known.notified(), if acts => {}
                () = tokio::time::sleep(LATE) => {}
            }
        }
        if does == Does::Acts && !over {
            tokio::select! {
                biased;
                _ = &mut ended => over = true,
                () = tokio::time::sleep(SOON) => {}
            }
        }
        let begun = Instant::now();
        loop {
            // No answer (a dialog is open, the page is busy): asked again.
            let hidden = tab.look().await;
            // The next command that acts gives the frames now.
            if hidden == Some(false) || over && tab.acted.load(Ordering::Relaxed) != mine {
                return;
            }
            let leaves = tab.leaves();
            if hidden == Some(true) {
                tab.frame().await;
            }
            if over {
                // The page it leads to gets one when it is in.
                if leaves && hidden == Some(true) && begun.elapsed() < ANSWER {
                    continue;
                }
                return;
            }
            tokio::select! {
                biased;
                _ = &mut ended => {
                    if !acts {
                        return;
                    }
                    over = true;
                }
                () = tokio::time::sleep(if begun.elapsed() < LONG { GAP } else { LONG_GAP }) => {}
            }
        }
    });
    Frames { _running: running }
}
