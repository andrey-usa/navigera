//! Chrome's login window, in a browser that nobody sits at.
//!
//! A picture, a frame, a script or a `fetch` of a page may be behind a name
//! and a password (HTTP authentication). Where Chrome has neither, it opens
//! a window over the page for a person to type them, headless too. Until
//! that window is closed the request is open (`load` never comes, a script
//! never gets its 401), and the page gets no click and no key. No command of
//! DevTools closes it, and no event tells of it: the 401 is reported when the
//! window is gone.
//!
//! What closes it: Chrome cancels every window of a browser context that asks
//! the same question as one that is cancelled (`LoginHandler::CancelAuth`),
//! and a window is cancelled when its tab goes to another page. So a tab of
//! navigera's own asks for the same address, gets a window too, and leaves.
//!
//! What tells of it: a page that comes to the front has the focus, unless
//! such a window is over it. A tab with a request that nobody has answered
//! yet has a watcher, which looks at that, at growing intervals. The page
//! notices nothing: it is in front already. Input ends that sign: any that is
//! sent to a page under a window gives it the focus back, though the page
//! never gets it. From then on the release of no key is sent, which the page
//! doesn't see either: under a window it does not come ([`unheard`]). On
//! macOS a page has the focus under a window too: there the key is the only
//! sign, from the start.
//!
//! Chrome's headless shell has no such window: the page gets its 401 at once.
//! There the answer tells what the page went without ([`went_without`]).
//!
//! A site that has asked is remembered ([`crate::signin::SignIn::asks`]):
//! from then on its requests are held, and its questions answered at once.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio::sync::{mpsc, Notify};

use super::client::CdpClient;
use super::events::Shared;
use crate::signin;

/// A request is this old when the page is looked at first. Each gap after
/// that is twice the one before, up to [`LAST_GAP`].
const FIRST_LOOK: Duration = Duration::from_millis(100);
const LAST_GAP: Duration = Duration::from_secs(10);
/// Between two looks, however many requests there are.
const APART: Duration = Duration::from_millis(50);
/// A page without the focus is looked at again after this: it may be
/// getting it.
const AGAIN: Duration = Duration::from_millis(30);
/// A request that has been open for this long without a window is slow: input
/// waits for no more looks at the page because of it.
const SLOW: Duration = Duration::from_millis(300);
/// The longest a look waits for its answer.
const LOOK: Duration = Duration::from_secs(1);
/// A request open for longer is a stream or a long poll.
const FORGOTTEN: Duration = Duration::from_secs(600);
/// The most requests of a tab that are kept.
const OPEN_MAX: usize = 200;
/// The most addresses that are asked for at once.
const AT_ONCE: usize = 6;
/// How long the helper's requests may take to be asked or answered.
const ASKED_BY: Duration = Duration::from_millis(1500);
/// How long the others of them may take once a site has asked.
const OTHERS_BY: Duration = Duration::from_millis(50);
/// The page's requests are let go in this time, or not at all.
const FREE_BY: Duration = Duration::from_millis(600);
/// How long those that waited for a connection may take to ask as well.
const NEXT_BY: Duration = Duration::from_millis(400);
/// The most times a page is helped at one go.
const ROUNDS: usize = 50;
/// How long input waits for the page to be free.
const INPUT_WAITS: Duration = Duration::from_secs(3);
const COMMAND: Duration = Duration::from_secs(5);

/// The windows of one browser: part of [`Shared`].
#[derive(Default)]
pub struct LoginWindows {
    /// Nobody can type into a window of this browser: it is Chrome without
    /// one to see.
    nobody: AtomicBool,
    /// It runs on macOS, where a page keeps its focus under a window.
    mac: AtomicBool,
    tabs: Mutex<HashMap<String, Tab>>,
    /// navigera's own tabs that ask, by session.
    helpers: Mutex<HashMap<String, Asking>>,
    /// The tab a session brought to the front last, and how many before it.
    front: Mutex<(u64, String)>,
}

/// What the tab of a [`Helper`] is about.
struct Asking {
    /// Its target, which its main frame is named after.
    target: String,
    /// Its page: a frame for each address.
    html: String,
    /// How the frames ask.
    method: &'static str,
    tell: mpsc::UnboundedSender<Heard>,
}

/// A tab with requests that nobody has answered.
#[derive(Default)]
struct Tab {
    open: Vec<Open>,
    /// Wakes its watcher, while it has one.
    watcher: Option<Arc<Notify>>,
    /// The watcher's next look.
    due: Option<Instant>,
    /// Input waits: look now.
    now: bool,
    /// Addresses the helper has asked for and not let go, in this document.
    tried: HashSet<String>,
    /// The request that can't be let go.
    stuck: Option<Asked>,
    /// When no window was over the page last.
    clear: Option<Instant>,
    /// When input was sent to the page last, unless it is known to have come.
    input: Option<Instant>,
    /// One was, at the last look.
    over: bool,
    /// How many presses the page did not get, and how many of them the
    /// watcher has seen to.
    lost: (u32, u32),
    /// How many times windows over it were closed.
    freed: u32,
    /// Commands whose input is on its way: see [`Busy`].
    busy: u32,
    /// The watcher left a window alone because of them.
    skipped: bool,
    /// One look by a key at a time: each takes the key away from the others.
    hearing: Arc<tokio::sync::Mutex<()>>,
}

/// While it is there no window over the page is closed, unless the command
/// that holds it asks for that. So all that is sent after a window opened is
/// lost, and nothing in between: what the page got tells where to go on.
pub struct Busy<'a> {
    windows: &'a LoginWindows,
    session: &'a str,
}

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        if let Some(tab) = self.windows.tabs.lock().unwrap().get_mut(self.session) {
            tab.busy = tab.busy.saturating_sub(1);
            if tab.busy == 0 && std::mem::take(&mut tab.skipped) {
                tab.now = true;
                tab.watcher.iter().for_each(|watcher| watcher.notify_one());
            }
        }
    }
}

struct Open {
    id: String,
    /// The document it is for.
    loader: String,
    method: String,
    url: String,
    since: Instant,
    /// A login that the session has for the site would go with it.
    takes_login: bool,
}

/// A request of the page's, as the helper asks for the same.
#[derive(Clone)]
struct Asked {
    method: String,
    url: String,
}

impl std::fmt::Display for Asked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {}", self.method, self.url)
    }
}

/// What came of a request of the helper's.
enum Heard {
    /// Its site asks: which one ("": a proxy does), and the address.
    Asks(String, String),
    Answered,
}

impl LoginWindows {
    /// This browser is Chrome, and no person sees its windows. `mac`: it runs
    /// on macOS.
    pub fn nobody_there(&self, mac: bool) {
        self.mac.store(mac, Ordering::Relaxed);
        self.nobody.store(true, Ordering::Relaxed);
    }

    pub fn is_nobody_there(&self) -> bool {
        self.nobody.load(Ordering::Relaxed)
    }

    pub fn is_helper(&self, session: &str) -> bool {
        self.helpers.lock().unwrap().contains_key(session)
    }

    #[cfg(test)]
    pub(super) fn helper_for_test(&self, session: &str, target: &str) -> impl Sized {
        let (tell, heard) = mpsc::unbounded_channel();
        let asking = Asking { target: target.into(), html: String::new(), method: "HEAD", tell };
        self.helpers.lock().unwrap().insert(session.into(), asking);
        heard
    }

    pub fn forget(&self, session: &str) {
        if let Some(watcher) = self.tabs.lock().unwrap().remove(session).and_then(|tab| tab.watcher) {
            watcher.notify_one();
        }
    }

    /// The request of this tab that waits for a person for good, if any.
    pub fn stuck(&self, session: &str) -> Option<String> {
        let tabs = self.tabs.lock().unwrap();
        let Tab { open, stuck, .. } = tabs.get(session)?;
        stuck.as_ref().filter(|stuck| open.iter().any(|open| open.url == stuck.url)).map(Asked::to_string)
    }

    fn stuck_on(&self, session: &str, asked: &Asked) {
        if let Some(tab) = self.tabs.lock().unwrap().get_mut(session) {
            tab.stuck = Some(asked.clone());
        }
    }

    /// They can be let go: another time as well.
    fn freed(&self, session: &str, asked: &[Asked]) {
        if let Some(tab) = self.tabs.lock().unwrap().get_mut(session) {
            tab.freed += 1;
            tab.tried.retain(|url| asked.iter().all(|freed| freed.url != *url));
        }
    }

    /// A session brings this tab to the front.
    pub fn to_front(&self, target: &str) {
        let mut front = self.front.lock().unwrap();
        *front = (front.0 + 1, target.to_string());
    }

    /// Whether a request of the page is unanswered: no window opens without.
    pub fn may_open(&self, session: &str) -> bool {
        self.is_nobody_there() && self.tabs.lock().unwrap().get(session).is_some_and(|tab| !tab.open.is_empty())
    }

    /// Whether a window may be over the page without the watcher's knowing.
    fn may_cover(&self, session: &str) -> bool {
        let new = |tab: &Tab| tab.open.iter().any(|open| tab.clear.is_none_or(|at| at < open.since + SLOW));
        self.is_nobody_there() && self.tabs.lock().unwrap().get(session).is_some_and(new)
    }

    /// What a look at `at` came to. That the page has the focus says nothing
    /// once input was sent to it (see [`Self::focus_says_nothing`]).
    fn saw(&self, session: &str, over: bool, at: Instant) {
        if let Some(tab) = self.tabs.lock().unwrap().get_mut(session) {
            tab.over = over;
            if over {
                tab.clear = None;
            } else if tab.input.is_none() {
                tab.clear = Some(at);
            }
        }
    }

    /// A command is about to send input, and will see what came of it.
    pub fn busy<'a>(&'a self, session: &'a str) -> Option<Busy<'a>> {
        self.is_nobody_there().then(|| {
            self.tabs.lock().unwrap().entry(session.to_string()).or_default().busy += 1;
            Busy { windows: self, session }
        })
    }

    /// Whether to leave the page alone for now.
    fn is_busy(&self, session: &str) -> bool {
        let mut tabs = self.tabs.lock().unwrap();
        let Some(tab) = tabs.get_mut(session).filter(|tab| tab.busy > 0) else { return false };
        tab.skipped = true;
        true
    }

    /// Whether a page with an unanswered request would have the focus under a
    /// window too: on macOS, and everywhere once input was sent to it that may
    /// not have come. Input from before the request counts as well: Chrome
    /// tells of a request some milliseconds late, and its window can be open
    /// by then.
    fn focus_says_nothing(&self, session: &str) -> bool {
        let mac = self.mac.load(Ordering::Relaxed);
        self.tabs.lock().unwrap().get(session).is_some_and(|tab| (mac || tab.input.is_some()) && !tab.open.is_empty())
    }

    /// A key sent after `at` came, so no window is over the page.
    fn heard(&self, session: &str, at: Instant) {
        if let Some(tab) = self.tabs.lock().unwrap().get_mut(session) {
            tab.over = false;
            if tab.input.is_none_or(|input| input <= at) {
                (tab.input, tab.clear) = (None, Some(at));
            }
        }
    }

    /// Input goes to the page now.
    pub fn input(&self, session: &str) {
        if self.is_nobody_there() {
            self.tabs.lock().unwrap().entry(session.to_string()).or_default().input = Some(Instant::now());
        }
    }

    /// The page got all the input it was sent, so no window is over it.
    pub fn input_came(&self, session: &str) {
        if let Some(tab) = self.tabs.lock().unwrap().get_mut(session) {
            (tab.input, tab.clear, tab.over) = (None, Some(Instant::now()), false);
        }
    }

    /// Why this page gets no input, as far as is known.
    pub fn over(&self, session: &str) -> Option<String> {
        let what = self.stuck(session);
        let over = self.tabs.lock().unwrap().get(session).is_some_and(|tab| tab.over);
        (over || what.is_some()).then(|| crate::docstatus::login_window(what.as_deref()))
    }

    /// A press on this page was lost while a request of it is unanswered:
    /// the watcher is to see to that. Returns which one it is, and how many
    /// times windows were closed before.
    fn press_lost(&self, session: &str) -> Option<(u32, u32)> {
        let mut tabs = self.tabs.lock().unwrap();
        let tab = tabs.get_mut(session).filter(|tab| self.is_nobody_there() && !tab.open.is_empty())?;
        (tab.now, tab.lost.0) = (true, tab.lost.0 + 1);
        tab.watcher.iter().for_each(|watcher| watcher.notify_one());
        Some((tab.lost.0, tab.freed))
    }

    fn lost(&self, session: &str) -> (u32, u32) {
        self.tabs.lock().unwrap().get(session).map_or((0, u32::MAX), |tab| tab.lost)
    }

    fn seen_to(&self, session: &str, lost: u32) {
        if let Some(tab) = self.tabs.lock().unwrap().get_mut(session) {
            tab.lost.1 = lost;
        }
    }

    /// How many requests to `site` from before `since` are unanswered.
    fn waiting(&self, session: &str, site: &str, since: Instant) -> usize {
        let waits = |open: &&Open| open.since < since && signin::site(&open.url) == site;
        self.tabs.lock().unwrap().get(session).map_or(0, |tab| tab.open.iter().filter(waits).count())
    }

    /// When the watcher looks next. None: it has nothing more to do, and is
    /// no longer the tab's.
    fn next(&self, session: &str, looked: Option<Instant>) -> Option<Instant> {
        let mut tabs = self.tabs.lock().unwrap();
        let tab = tabs.get_mut(session)?;
        tab.open.retain(|open| open.since.elapsed() < FORGOTTEN);
        let first = tab.open.iter().map(|open| next_look(open.since, looked)).min();
        tab.due = first.map(|at| if tab.now { Instant::now() } else { at });
        tab.now = false;
        if tab.due.is_none() {
            tab.watcher = None;
            tab.lost.1 = tab.lost.0;
        }
        tab.due
    }

    fn look_now(&self, session: &str) {
        if let Some(tab) = self.tabs.lock().unwrap().get_mut(session) {
            tab.now = true;
            tab.watcher.iter().for_each(|watcher| watcher.notify_one());
        }
    }

    /// What to ask for: the oldest request, and more of its site. Each
    /// address once in a document.
    fn untried(&self, session: &str) -> Vec<Asked> {
        let mut tabs = self.tabs.lock().unwrap();
        let Some(Tab { open, tried, .. }) = tabs.get_mut(session) else { return Vec::new() };
        let mut site = None;
        let mut all = Vec::new();
        for Open { method, url, .. } in open {
            let of = signin::site(url);
            if all.len() < AT_ONCE && site.as_ref().is_none_or(|site| *site == of) && tried.insert(url.clone()) {
                site = Some(of);
                all.push(Asked { method: method.clone(), url: url.clone() });
            }
        }
        all
    }
}

fn next_look(since: Instant, looked: Option<Instant>) -> Instant {
    let (mut gap, mut at) = (FIRST_LOOK, since + FIRST_LOOK);
    let Some(looked) = looked else { return at };
    while at <= looked {
        gap = (gap * 2).min(LAST_GAP);
        at += gap;
    }
    at.max(looked + APART)
}

/// An event of a tab's requests.
pub(super) fn note(client: &CdpClient, shared: &Arc<Shared>, method: &str, params: &Value, session: &str) {
    let windows = &shared.login_windows;
    if !windows.is_nobody_there() {
        return;
    }
    let text = |at: &str| params.pointer(at).and_then(Value::as_str).unwrap_or("");
    match method {
        "Network.requestWillBeSent" => {
            let (url, frame) = (text("/request/url"), text("/frameId"));
            let Some(page) = shared.sessions.lock().unwrap().get(session).cloned() else { return };
            // For the page itself Chrome shows an error first: `goto` says it.
            if !url.starts_with("http") || (text("/type") == "Document" && frame == page) {
                return;
            }
            let now = Instant::now();
            let open = Open {
                id: text("/requestId").into(),
                loader: text("/loaderId").into(),
                method: text("/request/method").into(),
                url: signin::bare(url.split('#').next().unwrap_or(url)).into_owned(),
                since: now,
                takes_login: takes_login(params),
            };
            let mut tabs = windows.tabs.lock().unwrap();
            let tab = tabs.entry(session.to_string()).or_default();
            // A redirect goes on under the same id.
            tab.open.retain(|o| o.id != open.id);
            if tab.open.len() >= OPEN_MAX {
                tab.open.remove(0);
            }
            tab.open.push(open);
            match &tab.watcher {
                Some(watcher) if tab.due.is_some_and(|due| due > now + FIRST_LOOK) => watcher.notify_one(),
                Some(_) => {}
                None => {
                    let news = Arc::new(Notify::new());
                    tab.watcher = Some(Arc::clone(&news));
                    tokio::spawn(watch(client.clone(), Arc::clone(shared), session.to_string(), news));
                }
            }
        }
        "Network.responseReceived" | "Network.loadingFinished" | "Network.loadingFailed" => {
            let ended = windows.tabs.lock().unwrap().get_mut(session).and_then(|tab| {
                let id = text("/requestId");
                let at = tab.open.iter().position(|open| open.id == id)?;
                Some(tab.open.remove(at))
            });
            if let Some((open, site)) = ended.and_then(|open| went_without(&open, params).map(|site| (open, site))) {
                shared.tell_login(&shared.scope_of(session), &site, format!("{} {}", open.method, open.url), false);
            }
        }
        // Chrome says no more of the requests of the document before.
        "Page.frameNavigated" if params.pointer("/frame/parentId").is_none() => {
            if let Some(tab) = windows.tabs.lock().unwrap().get_mut(session) {
                let loader = text("/frame/loaderId");
                tab.open.retain(|open| open.loader == loader);
                (tab.stuck, tab.clear, tab.input, tab.over) = (None, None, None, false);
                tab.tried.clear();
            }
        }
        _ => {}
    }
}

/// Whether a login would go with this request: not where the page's script
/// brings its own, nor with a part that another site's page asks for, unless
/// that is a frame.
fn takes_login(params: &Value) -> bool {
    let text = |at: &str| params.pointer(at).and_then(Value::as_str).unwrap_or("");
    let own = || signin::site(text("/request/url")) == signin::site(text("/documentURL"));
    let headers = params.pointer("/request/headers").and_then(Value::as_object);
    let brought = headers.is_some_and(|all| all.keys().any(|name| name.eq_ignore_ascii_case("authorization")));
    !brought && (text("/type") == "Document" || own())
}

/// The page got the answer that asks for a login: which site asks for it
/// ("": a proxy).
fn went_without(open: &Open, params: &Value) -> Option<String> {
    let (site, header) = match params.pointer("/response/status").and_then(Value::as_u64)? {
        401 if open.takes_login => (signin::site(&open.url), "www-authenticate"),
        407 => (String::new(), "proxy-authenticate"),
        _ => return None,
    };
    let headers = params.pointer("/response/headers")?.as_object()?;
    let asked = headers.iter().find(|(name, _)| name.eq_ignore_ascii_case(header))?.1.as_str()?.to_ascii_lowercase();
    // The others (`Bearer`, `Negotiate`) want something else.
    ["basic", "digest"].iter().any(|scheme| asked.contains(scheme)).then_some(site)
}

/// Looks at a tab while a request of its page is unanswered.
async fn watch(client: CdpClient, shared: Arc<Shared>, session: String, news: Arc<Notify>) {
    let windows = &shared.login_windows;
    let mut looked = None;
    while let Some(at) = windows.next(&session, looked) {
        // Most requests are answered by then: asked again after the sleep.
        if at > Instant::now() {
            tokio::select! {
                _ = tokio::time::sleep_until(at.into()) => {}
                _ = news.notified() => {}
            }
            continue;
        }
        if client.is_closed() {
            windows.forget(&session);
            return;
        }
        looked = Some(Instant::now());
        let (lost, seen_to) = windows.lost(&session);
        if is_over(&client, &shared, &session, lost > seen_to).await {
            free(&client, &shared, &session).await;
            looked = Some(Instant::now());
        }
        windows.seen_to(&session, lost);
    }
}

/// `lost`: a press on the page was, and tells that a window is over it.
async fn is_over(client: &CdpClient, shared: &Shared, session: &str, lost: bool) -> bool {
    // Another page is on its way. Chrome takes the window down for it, and
    // holds back what this one is asked.
    if shared.nav_state(session).awaited_since().is_some() {
        return false;
    }
    let windows = &shared.login_windows;
    if lost {
        // It can have been lost in another way.
        return unheard(client, shared, session).await != Some(false);
    }
    if windows.is_busy(session) || !under(client, shared, session).await {
        return false;
    }
    tokio::time::sleep(AGAIN).await;
    under(client, shared, session).await && !windows.is_busy(session)
}

/// Whether a window is over the page, by the focus or, where that says
/// nothing, by a key.
async fn under(client: &CdpClient, shared: &Shared, session: &str) -> bool {
    let windows = &shared.login_windows;
    if !windows.mac.load(Ordering::Relaxed) && covered(client, shared, session).await {
        return true;
    }
    if !windows.focus_says_nothing(session) {
        return false;
    }
    let at = Instant::now();
    let over = unheard(client, shared, session).await;
    match over {
        Some(true) => windows.saw(session, true, at),
        Some(false) => windows.heard(session, at),
        None => {}
    }
    over == Some(true)
}

/// Whether a key does not reach the page: a window is over it. It is the
/// release of a key that no keyboard has, and is taken away before the page
/// sees it. None: the page can't tell, behind another tab or with the focus
/// in a frame of another site.
async fn unheard(client: &CdpClient, shared: &Shared, session: &str) -> Option<bool> {
    let one = shared.login_windows.tabs.lock().unwrap().get(session).map(|tab| Arc::clone(&tab.hearing))?;
    let _one = one.lock().await;
    let ask = async |expression: &str| {
        let ask = json!({ "expression": expression, "returnByValue": true });
        let said = client.send_harmless("Runtime.evaluate", ask, Some(session), LOOK).await.ok()?;
        said.pointer("/result/value").and_then(Value::as_bool)
    };
    ask(LISTEN).await?;
    let key = json!({ "type": "keyUp", "key": "Unidentified", "windowsVirtualKeyCode": 0 });
    let sent = client.send_harmless("Input.dispatchKeyEvent", key, Some(session), LOOK).await;
    let heard = ask("window.__nvHeard ? window.__nvHeard() : null").await?;
    sent.ok().map(|_| !heard)
}

/// Wait for that key in the frame that has the focus. `__nvHeard()`: whether
/// it came, and no longer. Null where it can't be known. A page may keep every
/// key from who listens after it: the browser counts it all the same.
const LISTEN: &str = r#"(() => {
    if (document.visibilityState !== 'visible') return null;
    let w = window, came = false;
    for (let el; (el = w.document.activeElement) && /^I?FRAME$/i.test(el.tagName);) {
        if (!el.contentDocument) return null;
        w = el.contentWindow;
    }
    const key = (e) => {
        if (e.key !== 'Unidentified' || !e.isTrusted) return;
        e.stopImmediatePropagation();
        came = true;
    };
    key.__nv = true;
    const count = () => { try { return w.performance.eventCounts.get('keyup'); } catch (_) { return 0; } };
    const before = count();
    const heard = () => {
        w.removeEventListener('keyup', key, true);
        if (window.__nvHeard === heard) delete window.__nvHeard;
        return came || count() > before;
    };
    w.addEventListener('keyup', key, true);
    Object.defineProperty(window, '__nvHeard', { value: heard, configurable: true, enumerable: false });
    setTimeout(heard, 3000);
    return true;
})()"#;

/// Whether the page is in front of its window, and whether it has the focus.
async fn focus(client: &CdpClient, session: &str) -> Option<(bool, bool)> {
    let ask = "[document.visibilityState === 'visible', document.hasFocus()]";
    let ask = json!({ "expression": ask, "returnByValue": true });
    let said = client.send_harmless("Runtime.evaluate", ask, Some(session), LOOK).await.ok()?;
    let said = said.pointer("/result/value")?;
    Some((said[0] == true, said[1] == true))
}

/// Whether a window is over the page. Only a page that has just come to the
/// front says so for sure: in a browser window that is not the active one
/// it keeps its focus under a window, or goes without when that is gone. A
/// tab behind another is not looked at.
async fn covered(client: &CdpClient, shared: &Shared, session: &str) -> bool {
    let windows = &shared.login_windows;
    let at = Instant::now();
    let Some(target) = shared.sessions.lock().unwrap().get(session).cloned() else { return false };
    let opened = || -> HashSet<String> {
        shared.openers.lock().unwrap().iter().filter(|(_, by)| **by == target).map(|(tab, _)| tab.clone()).collect()
    };
    let (front, before) = (windows.front.lock().unwrap().0, opened());
    if !matches!(focus(client, session).await, Some((true, _))) {
        return false;
    }
    client.post_harmless("Page.bringToFront", json!({}), Some(session));
    let state = focus(client, session).await;
    // The session went to another tab at that moment, or the page opened
    // one: that is the one in front.
    let now = windows.front.lock().unwrap().clone();
    let own = |tab: &str| {
        let its = shared.sessions.lock().unwrap().iter().find(|(_, t)| *t == tab).map(|(s, _)| s.clone());
        its.is_some_and(|its| shared.scope_of(&its) == shared.scope_of(session))
    };
    let chosen = Some(now.1).filter(|tab| now.0 != front && *tab != target && own(tab));
    if let Some(tab) = chosen.or_else(|| opened().difference(&before).next().cloned()) {
        client.post_harmless("Target.activateTarget", json!({ "targetId": tab }), None);
        return false;
    }
    let over = state == Some((true, false));
    if over || state == Some((true, true)) {
        windows.saw(session, over, at);
    }
    over
}

/// Input is about to go to this page: a window over it would take it all.
/// Waits until it is closed. True when there was one, and it is gone.
pub(super) async fn gone(client: &CdpClient, shared: &Shared, session: &str) -> bool {
    let windows = &shared.login_windows;
    if !windows.may_cover(session) || !under(client, shared, session).await {
        return false;
    }
    windows.look_now(session);
    let end = Instant::now() + INPUT_WAITS;
    while Instant::now() < end && windows.stuck(session).is_none() {
        tokio::time::sleep(Duration::from_millis(10)).await;
        if !under(client, shared, session).await {
            return true;
        }
    }
    false
}

/// The browser did not deliver a press on this page, or its release. Waits
/// until the window that took it is closed; true when there was one.
pub(super) async fn undelivered(shared: &Shared, session: &str) -> bool {
    let windows = &shared.login_windows;
    let Some((lost, freed)) = windows.press_lost(session) else { return false };
    let end = Instant::now() + INPUT_WAITS;
    while Instant::now() < end && windows.lost(session).1 < lost {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    windows.tabs.lock().unwrap().get(session).is_some_and(|tab| tab.freed > freed)
}

/// Close the windows over a page: ask as it does, and take that back.
async fn free(client: &CdpClient, shared: &Arc<Shared>, session: &str) {
    let windows = &shared.login_windows;
    let mut asks = windows.untried(session);
    if asks.is_empty() {
        return;
    }
    let scope = shared.scope_of(session);
    let Some(mut helper) = Helper::open(client, shared, &scope).await else { return };
    for _ in 0..ROUNDS {
        let since = Instant::now();
        let freed = helper.free(session, &scope, &asks).await;
        let site = freed.as_ref().map(|asked| signin::site(&asked.url));
        let more = || site.as_ref().is_some_and(|site| windows.waiting(session, site, since) > 0);
        // Those that waited for a connection get one now, and ask too: most
        // likely the same.
        let end = Instant::now() + NEXT_BY;
        let mut again = under(client, shared, session).await;
        while !again && more() && Instant::now() < end {
            tokio::time::sleep(Duration::from_millis(10)).await;
            again = under(client, shared, session).await;
        }
        if !again {
            break;
        }
        asks = freed.filter(|_| more()).map_or_else(|| windows.untried(session), |same| vec![same]);
        if asks.is_empty() {
            break;
        }
    }
    helper.close().await;
}

/// A tab of navigera's in the background, in the page's browser context. Its
/// page is of the site that is asked, which hears nothing of that, and asks
/// by frames. They are `credentialless`: each has connections of its own (the
/// page's requests may hold all that a site gets), and no cookies. And they
/// are in a sandbox: what comes back runs nothing, and downloads nothing.
struct Helper<'a> {
    client: &'a CdpClient,
    shared: &'a Shared,
    target: String,
    session: String,
    heard: mpsc::UnboundedReceiver<Heard>,
}

impl<'a> Helper<'a> {
    async fn open(client: &'a CdpClient, shared: &'a Shared, scope: &str) -> Option<Helper<'a>> {
        let mut params = json!({ "url": "about:blank", "background": true });
        if !scope.is_empty() {
            params["browserContextId"] = json!(scope);
        }
        let made = client.send_harmless("Target.createTarget", params, None, COMMAND).await.ok()?;
        let target = made["targetId"].as_str()?.to_string();
        let attach = json!({ "targetId": target, "flatten": true });
        let attached = client.send_harmless("Target.attachToTarget", attach, None, COMMAND).await.ok();
        let session = attached.and_then(|a| a["sessionId"].as_str().map(str::to_string));
        let Some(session) = session else {
            client.post_harmless("Target.closeTarget", json!({ "targetId": target }), None);
            return None;
        };
        let (tell, heard) = mpsc::unbounded_channel();
        let asking = Asking { target: target.clone(), html: String::new(), method: "HEAD", tell };
        shared.login_windows.helpers.lock().unwrap().insert(session.clone(), asking);
        shared.register(&session, &target, scope);
        let helper = Helper { client, shared, target, session, heard };
        // What the session set for its tabs: the site may ask only then.
        let settings = shared.new_tabs.lock().unwrap().get(scope).cloned();
        for (method, params) in settings.iter().flat_map(|tab| &tab.calls) {
            if !method.starts_with("Fetch.") {
                helper.post(method, params.clone());
            }
        }
        helper.post("Network.enable", json!({}));
        // A site's own worker would answer in its place.
        helper.post("Network.setBypassServiceWorker", json!({ "bypass": true }));
        let hold = json!({ "patterns": [{ "urlPattern": "*" }], "handleAuthRequests": true });
        if helper.send("Fetch.enable", hold).await.is_none() {
            helper.close().await;
            return None;
        }
        Some(helper)
    }

    fn post(&self, method: &str, params: Value) {
        self.client.post_harmless(method, params, Some(&self.session));
    }

    async fn send(&self, method: &str, params: Value) -> Option<Value> {
        self.client.send_harmless(method, params, Some(&self.session), COMMAND).await.ok()
    }

    /// Let go of what the page of `session` asks for, all of one site.
    /// Returns the request that did it.
    async fn free(&mut self, session: &str, scope: &str, asks: &[Asked]) -> Option<Asked> {
        let windows = &self.shared.login_windows;
        let site = signin::site(&asks.first()?.url);
        let since = Instant::now();
        // Few servers answer another way to `HEAD`, which costs them the
        // least. A `GET` is what the page asked for itself.
        let got: Vec<_> = asks.iter().filter(|asked| asked.method == "GET").cloned().collect();
        // Its window has to be there before it can be cancelled: a longer
        // stay if it was not.
        for (n, (method, asks, stay)) in
            [("HEAD", asks, 30), ("HEAD", asks, 200), ("GET", &got, 200)].iter().enumerate()
        {
            let before = windows.waiting(session, &site, since);
            let (asked, by) = if asks.is_empty() { Default::default() } else { self.ask(&site, method, asks).await };
            let Some(first) = asked.first() else { continue };
            // Told now: a command that waits for the page may answer as soon
            // as it is free.
            for site in &by {
                // A proxy's requests are those of every site: none is held.
                if !site.is_empty() {
                    self.shared.site_asks(self.client, scope, site);
                }
                self.shared.tell_login(scope, site, first.to_string(), false);
            }
            tokio::time::sleep(Duration::from_millis(*stay)).await;
            self.leave().await;
            let end = Instant::now() + FREE_BY;
            while windows.waiting(session, &site, since) >= before && Instant::now() < end {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            let free = windows.waiting(session, &site, since) < before;
            if free || n > 0 {
                // A question that changes each time is never the same one.
                if free {
                    windows.freed(session, &asked);
                    return Some(first.clone());
                }
                windows.stuck_on(session, first);
                by.iter().for_each(|site| self.shared.tell_login(scope, site, first.to_string(), true));
                return None;
            }
        }
        None
    }

    /// Ask as `asks` do, from a page of their `site`. Returns those that are
    /// asked about, and the sites that do ("": a proxy). Chrome has a window
    /// for each of them then.
    async fn ask(&mut self, site: &str, method: &'static str, asks: &[Asked]) -> (Vec<Asked>, HashSet<String>) {
        let escaped = |url: &str| url.replace('&', "&amp;").replace('"', "&quot;");
        let frame = |url: &str| format!("<iframe credentialless sandbox src=\"{}\"></iframe>", escaped(url));
        if let Some(asking) = self.shared.login_windows.helpers.lock().unwrap().get_mut(&self.session) {
            asking.html = asks.iter().map(|asked| frame(&asked.url)).collect();
            asking.method = method;
        }
        while self.heard.try_recv().is_ok() {}
        let (mut asked, mut by, mut answered) = (Vec::new(), HashSet::new(), 0);
        if self.send("Page.navigate", json!({ "url": format!("{site}/") })).await.is_none() {
            return (asked, by);
        }
        let mut end = Instant::now() + ASKED_BY;
        while asked.len() + answered < asks.len() {
            match tokio::time::timeout_at(end.into(), self.heard.recv()).await {
                Ok(Some(Heard::Asks(site, url))) => {
                    by.insert(site);
                    let own = asks.iter().find(|asked| asked.url == url).cloned();
                    asked.push(own.unwrap_or(Asked { method: method.to_string(), url }));
                    end = end.min(Instant::now() + OTHERS_BY);
                }
                Ok(Some(Heard::Answered)) => answered += 1,
                Ok(None) | Err(_) => break,
            }
        }
        (asked, by)
    }

    /// Go to an empty page: Chrome cancels the windows over this one.
    async fn leave(&self) {
        self.send("Page.navigate", json!({ "url": "about:blank" })).await;
    }

    async fn close(self) {
        let close = json!({ "targetId": self.target });
        let _ = self.client.send_harmless("Target.closeTarget", close, None, COMMAND).await;
        self.shared.login_windows.helpers.lock().unwrap().remove(&self.session);
        self.shared.unregister(&self.session);
    }
}

/// An event of a helper's tab, which is nobody else's: true. It is answered
/// here.
pub(super) fn helper_event(client: &CdpClient, shared: &Shared, method: &str, params: &Value, session: &str) -> bool {
    use base64::Engine as _;
    let helpers = shared.login_windows.helpers.lock().unwrap();
    let Some(asking) = helpers.get(session) else { return false };
    let text = |at: &str| params.pointer(at).and_then(Value::as_str).unwrap_or("");
    let post = |method: &str, mut params: Value| {
        params["requestId"] = json!(text("/requestId"));
        client.post_harmless(method, params, Some(session));
    };
    let by_frame = text("/frameId") != asking.target;
    match method {
        "Fetch.requestPaused" if !by_frame => {
            let html = json!([{ "name": "Content-Type", "value": "text/html" }]);
            let body = base64::engine::general_purpose::STANDARD.encode(&asking.html);
            post("Fetch.fulfillRequest", json!({ "responseCode": 200, "responseHeaders": html, "body": body }));
        }
        // No further than the page may go (`--allow-domains`).
        "Fetch.requestPaused"
            if shared.allow_policy(&shared.scope_of(session)).is_some_and(|l| !l.allows_url(text("/request/url"))) =>
        {
            post("Fetch.failRequest", json!({ "errorReason": "BlockedByClient" }));
        }
        "Fetch.requestPaused" => post("Fetch.continueRequest", json!({ "method": asking.method })),
        "Fetch.authRequired" => {
            // By this answer Chrome opens its window.
            post("Fetch.continueWithAuth", json!({ "authChallengeResponse": { "response": "Default" } }));
            let proxy = text("/authChallenge/source") == "Proxy";
            let site = if proxy { String::new() } else { signin::site(text("/authChallenge/origin")) };
            let _ = asking.tell.send(Heard::Asks(site, signin::bare(text("/request/url")).into_owned()));
        }
        // A frame's: the page's own comes before any of them.
        "Network.responseReceived" if by_frame => drop(asking.tell.send(Heard::Answered)),
        "Network.loadingFailed" => drop(asking.tell.send(Heard::Answered)),
        _ => {}
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Which answers tell that the page went without a login, and of whom.
    #[test]
    fn an_answer_tells_what_the_page_went_without() {
        let told = |url: &str, kind: &str, sent: Value, status: u64, header: &str, asks: &str| {
            let request = json!({ "url": url, "headers": sent });
            let takes_login =
                takes_login(&json!({ "request": request, "documentURL": "http://a.test/page", "type": kind }));
            let (id, loader, method) = ("1".into(), "l".into(), "GET".into());
            let open = Open { id, loader, method, url: url.into(), since: Instant::now(), takes_login };
            went_without(&open, &json!({ "response": { "status": status, "headers": { header: asks } } }))
        };
        let (own, other, none) = ("http://a.test/x", "http://b.test/x", || json!({}));
        let site = |site: &str| Some(site.to_string());
        let asks = ("WWW-Authenticate", "Basic realm=\"x\"");
        assert_eq!(told(own, "Fetch", none(), 401, asks.0, asks.1), site("http://a.test"));
        assert_eq!(told(own, "Image", none(), 401, "www-authenticate", "Digest realm=x"), site("http://a.test"));
        assert_eq!(told(other, "Document", none(), 401, asks.0, asks.1), site("http://b.test"));
        assert_eq!(told(other, "Image", none(), 407, "Proxy-Authenticate", asks.1), site(""));
        // No login of the session's would help.
        assert_eq!(told(other, "Image", none(), 401, asks.0, asks.1), None);
        assert_eq!(told(own, "Fetch", json!({ "authorization": "Basic eA==" }), 401, asks.0, asks.1), None);
        assert_eq!(told(own, "Fetch", none(), 401, asks.0, "Bearer"), None);
        assert_eq!(told(own, "Fetch", none(), 401, "Content-Type", "text/html"), None);
        assert_eq!(told(own, "Fetch", none(), 200, asks.0, asks.1), None);
    }

    #[test]
    fn a_page_is_looked_at_less_and_less() {
        let since = Instant::now();
        let ms = |at: Instant| at.duration_since(since).as_millis();
        let (mut looked, mut looks) = (None, Vec::new());
        for _ in 0..9 {
            let at = next_look(since, looked);
            looks.push(ms(at));
            looked = Some(at);
        }
        assert_eq!(looks, [100, 300, 700, 1500, 3100, 6300, 12700, 22700, 32700]);
        // A look that was late, or was for another request.
        let at = |ms| since + Duration::from_millis(ms);
        assert_eq!(ms(next_look(since, Some(at(290)))), 340);
        assert_eq!(ms(next_look(since, Some(at(5000)))), 6300);
    }
}
