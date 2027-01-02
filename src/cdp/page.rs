//! Tab-level operations, implemented directly on CDP.
//!
//! The key performance decision: `Runtime.evaluate` with
//! `returnByValue: true` returns object results in ONE round trip — no
//! evaluate + callFunctionOn + releaseObject dance. Expressions are wrapped
//! so bare arrows (`() => …`), IIFEs, and plain expressions all evaluate to
//! their value. Element actions by CSS selector or visible text are one
//! `Runtime.evaluate` too (find, auto-wait and act in the page); actions by
//! `ax` ref resolve the node first (`DOM.resolveNode` + `callFunctionOn`).

use std::sync::atomic::AtomicU64;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use base64::Engine as _;
use serde_json::{json, Value};

use super::ax;
use super::client::{CdpClient, RawResult};
use super::domax;
use super::events::{Shared, Waited};
use super::fxhash::{FxMap, FxSet};
use super::logs::Report;
use super::own_time::{KEPT, OWN as OWN_TIME};
use super::snap::{Child, Dirt, NewLayout, NewNode, Op, Snap, SnapDoc, CAPTURE_STYLES, STYLES};

/// Mouse presses the browser acknowledged, in this process. An op that
/// pressed and then lost its tab closed the tab itself (a Close button):
/// it acted, so it succeeded (see `Driver::run_op_inner`).
static PRESSES: AtomicU64 = AtomicU64::new(0);

/// How many mouse presses the browser has acknowledged so far.
pub fn presses() -> u64 {
    PRESSES.load(std::sync::atomic::Ordering::SeqCst)
}

const CMD_TIMEOUT: Duration = Duration::from_secs(30);

/// Chrome draws a tab for as long as its focus is emulated, hidden or not.
const DRAW: &str = "Emulation.setFocusEmulationEnabled";

/// A tab that is drawn, until this is dropped: see [`Page::draw`].
pub struct Drawn {
    client: CdpClient,
    session_id: String,
}

impl Drop for Drawn {
    fn drop(&mut self) {
        self.client.post_harmless(DRAW, json!({ "enabled": false }), Some(&self.session_id));
    }
}

/// How long, after a navigation commits, ops wait for its DOMContentLoaded
/// before working on the partly parsed document.
const POST_COMMIT_WAIT: Duration = Duration::from_secs(5);

/// How often a load wait also looks at the page itself (see `wait_load`).
const LOAD_LOOK: Duration = Duration::from_secs(2);

/// The status of a proxy that wants a login: no page's own.
pub(crate) const PROXY_ASKS: u16 = 407;

/// How long the watcher may take over the events that are in already.
const EVENTS_BY: Duration = Duration::from_millis(250);

/// Which document a load wait is for: the one with this loader id (`""`:
/// any), or any but this one (a reload).
enum Loader<'a> {
    Is(&'a str),
    Not(&'a str),
}

/// The answer was a 204 or a download, so the tab stays on the page it had.
const NO_PAGE: &str =
    "the site answered without a page (`network` lists the answer), so the tab still shows the one before";

/// Why a wait for a page's load ended without it.
enum NotLoaded {
    /// The site sent nothing in all that time.
    NoAnswer,
    TimedOut,
    /// It is not coming: the tab is gone, or the page is.
    Never(anyhow::Error),
}

/// Default auto-wait for an element when the op carries no `timeout_ms`:
/// long enough for SPA rendering, short enough that an agent with a wrong
/// selector hears about it quickly.
pub const DEFAULT_ELEMENT_WAIT: Duration = Duration::from_millis(5000);

/// A control's new state after a check or select, as the change journal
/// saw it (see [`Page::journal_restate`]).
#[derive(Clone, Debug, PartialEq)]
pub enum Restated {
    /// A checkbox or radio, checked or not now.
    Checked(bool),
    /// A select's chosen option, by its label, now and before.
    Chosen { now: String, was: String },
}

/// How many more times a click is pressed when its element moved as it
/// was pressed (see [`Page::click`]).
const MOVED_TRIES: u8 = 3;

/// Where a click stands among the presses one `click` may take: `again`
/// more may follow it once the page wires its element up, `first` is when
/// the first of those pressed, and `moved` presses before it landed on
/// something else (see [`Page::click`]).
#[derive(Clone, Copy)]
struct Tries {
    again: u8,
    first: Option<Instant>,
    moved: u8,
}

/// What an event of a click's release adds to `__nvSeen`; one of its press
/// adds 1.
const RELEASED: u64 = 10;

/// What the page saw of a click's press (see [`Page::press_arrived`]).
struct Arrival {
    /// Some of the press's events reached the page.
    arrived: bool,
    /// And none of its release's.
    half: bool,
    /// What listens for the click, when asked for.
    heard: Option<u64>,
    /// What the press landed on instead of the element, which moved as it
    /// was pressed: the page was kept from that press.
    missed: Option<String>,
    /// What the press's click event went to instead of the element, which
    /// the page moved or replaced during the press: the page saw that one.
    off: Option<String>,
    /// Read in the same round trip, once the press had arrived on the
    /// element: whether the page let the click's navigation go ahead (see
    /// [`Page::nav_planned`]; None: not asked, or not yet).
    nav: Option<NavVerdict>,
    /// And the first look at what the click changed (see
    /// [`Page::click_effect`]).
    effect: Option<Value>,
}

/// What a click's navigation watch said (`armNav` in CLICK_PREP).
#[derive(Debug, Clone, Default, PartialEq)]
struct NavVerdict {
    /// Whether the page let the click's navigation go ahead; None when it
    /// can't be told.
    go: Option<bool>,
    /// When it didn't and fields failed their checks (the browser keeps
    /// such a form from being sent): the first three, as `field: message`.
    invalid: Vec<String>,
    /// How many more fields failed.
    more: u64,
}

/// The page expression that reads [`NavVerdict`] once and stops the watch:
/// true, false or null, or `{ invalid, more }` for a form whose fields
/// failed their checks.
const NAV_READ: &str = "(() => { const n = window.__nvNav; if (!n) return null; delete window.__nvNav; \
    const v = n.verdict(); return v === false && n.bad.length ? { invalid: n.bad, more: n.badN - n.bad.length } : v; })()";

impl NavVerdict {
    fn from_page(v: Option<&Value>) -> Self {
        match v {
            Some(Value::Bool(b)) => Self { go: Some(*b), ..Self::default() },
            Some(o @ Value::Object(_)) => Self {
                go: Some(false),
                invalid: o["invalid"]
                    .as_array()
                    .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
                    .unwrap_or_default(),
                more: o["more"].as_u64().unwrap_or(0),
            },
            _ => Self::default(),
        }
    }
}

/// What a key press did ([`Page::press`]).
#[derive(Debug, Clone, PartialEq)]
pub struct Pressed {
    /// It may load a new document: Enter on a link, a button, or in a form
    /// whose submit the page let go or that can't be told.
    pub may_navigate: bool,
    /// Enter in a form whose fields failed their checks: `{ fields, more }`
    /// (see `protocol::not_submitted`).
    pub invalid: Option<Value>,
    /// The key typed a character of a secret (see [`secret_js`]).
    pub secret: bool,
}

/// What an element op acts on.
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    /// First element matching a CSS selector (auto-waits).
    Selector(String),
    /// A `backendNodeId` from `ax` (`[ref=N]`).
    Ref(u64),
    /// The best element whose visible text / label / value matches (auto-waits).
    Text(String),
    /// By role and accessible name, label, placeholder, test id, and/or
    /// CSS, optionally the nth match (auto-waits).
    Locator(Locator),
    /// The target looked for only inside one frame (`--frame <css>`, or a
    /// chain `#outer >> #inner`): the same element names in two frames no
    /// longer race.
    InFrame(String, Box<Target>),
}

/// `--role/--name/--label/--placeholder/--testid/--nth` (and `--selector`
/// with `--nth`). Text matches are case-insensitive, exact before contains.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize)]
pub struct Locator {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub testid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub css: Option<String>,
    /// The match whose own part of the page shows this text (its card, row
    /// or section: the largest ancestor holding no other match).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub near: Option<String>,
    /// 0-based; negative counts from the end (-1: the last).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nth: Option<i64>,
}

impl Locator {
    pub fn describe(&self) -> String {
        let mut parts = Vec::new();
        for (k, v) in [
            ("role", &self.role),
            ("name", &self.name),
            ("label", &self.label),
            ("placeholder", &self.placeholder),
            ("testid", &self.testid),
            ("selector", &self.css),
            ("near", &self.near),
        ] {
            if let Some(v) = v {
                parts.push(format!("{k}={v:?}"));
            }
        }
        if let Some(n) = self.nth {
            parts.push(format!("nth={n}"));
        }
        parts.join(" ")
    }
}

/// How `click` presses: which button, and whether to skip the checks a
/// user's click passes (`--force`: DOM events on the element, covered or
/// not).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ClickOptions {
    pub button: String,
    pub force: bool,
}

impl Target {
    pub fn label(&self) -> String {
        match self {
            Target::Selector(s) => format!("selector {s:?}"),
            Target::Ref(r) => format!("ref {r}"),
            Target::Text(t) => format!("text {t:?}"),
            Target::Locator(l) => l.describe(),
            Target::InFrame(f, t) => format!("{} in frame {f:?}", t.label()),
        }
    }
}

/// Where element queries look, as a JS expression: the top document first,
/// then its open shadow roots, then the documents of same-origin frames
/// (iframes, framesets, `srcdoc`) and their shadow roots. A plain CSS query
/// stops at a shadow root or a frame; a user's eyes don't. Cross-origin
/// frames are out of reach here (their elements are in `ax` with refs).
/// `host >>> inner` is a path across shadow boundaries: `inner` inside the
/// shadow root of an element `host` matches (or a shadow root under it).
pub const DEEP: &str = crate::page_js!(
    r#"(() => {
    // Where the search starts: the page, or the frame a `--frame` names
    // (`__nvStart`, defined around a scoped finder; null while that frame
    // isn't there yet).
    const start = () => (typeof __nvStart === 'function' ? __nvStart() : document);
    const topDocs = () => { const d = start(); return d ? docs(d, []) : []; };
    const docs = (d, out) => {
        out.push(d);
        for (const f of d.querySelectorAll('iframe, frame')) {
            let cd = null;
            try { cd = f.contentDocument; } catch (e) {}
            if (cd && cd.documentElement) docs(cd, out);
        }
        return out;
    };
    const shadows = (root, out) => {
        const tw = (root.ownerDocument || root).createTreeWalker(root, NodeFilter.SHOW_ELEMENT);
        for (let n = tw.nextNode(); n; n = tw.nextNode()) {
            if (n.shadowRoot) { out.push(n.shadowRoot); shadows(n.shadowRoot, out); }
        }
        return out;
    };
    const roots = () => { const out = []; for (const d of topDocs()) { out.push(d); shadows(d, out); } return out; };
    // Tells what a user can't act on now, though it shows: what is `inert`,
    // as all the page behind an open modal dialog. Null: there is none.
    const inert = () => {
        const ds = topDocs(), modals = [];
        for (const d of ds) try { modals.push(...d.querySelectorAll('dialog:modal')); } catch (_) {}
        if (!modals.length && !ds.some((d) => d.querySelector('[inert]'))) return null;
        return (el) => {
            for (let n = el; n; n = n.parentElement || n.getRootNode().host) {
                if (modals.includes(n)) return false;
                if (n.hasAttribute('inert')) return true;
            }
            return modals.some((m) => m.ownerDocument === el.ownerDocument);
        };
    };
    // A wait's pause: until any of these roots changes, or
    // `ms` at most. A poll alone sees a change half an interval late on
    // average (25 ms of a 50 ms poll, 50 of 100); woken by the change it is
    // under a millisecond. What no observer sees (a stylesheet rule starting
    // to match, a hover, a frame out of reach, a background tab with no
    // frames) still ends the pause at `ms`, so no wait is slower than the
    // poll it replaces. The observer goes at the first change or the time.
    const MIN_GAP = 8;
    let lastEnd = -1e9;
    const wake = (ms) => new Promise((resolve) => {
        let mo = null, timer = 0, eventTimer = 0, done = false;
        const watching = [], events = ['focusin', 'focusout', 'input', 'change'];
        const finish = () => {
            if (done) return;
            done = true;
            lastEnd = performance.now();
            clearTimeout(timer);
            clearTimeout(eventTimer);
            for (const r of watching) for (const type of events) r.removeEventListener(type, onEvent, true);
            if (mo) mo.disconnect();
            resolve();
        };
        // Defer until the page's own handlers finish, including controlled
        // inputs. Silent property writes still use the unchanged timer.
        const onEvent = () => {
            if (done || eventTimer) return;
            const gap = Math.max(0, MIN_GAP - (performance.now() - lastEnd));
            eventTimer = setTimeout(finish, gap);
        };
        timer = setTimeout(finish, ms);
        try {
            // No frame hop: a busy page's frames can lag the change by a
            // frame or more. Wakes are at least `MIN_GAP` ms apart, so a
            // page that mutates constantly is not re-checked on every write.
            mo = new MutationObserver(() => {
                mo.disconnect();
                const gap = MIN_GAP - (performance.now() - lastEnd);
                if (gap > 0) setTimeout(finish, gap); else finish();
            });
            const what = { subtree: true, childList: true, attributes: true, characterData: true };
            for (const r of roots()) {
                mo.observe(r, what);
                watching.push(r);
                for (const type of events) r.addEventListener(type, onEvent, true);
            }
        } catch (_) {}
    });
    const pierced = (sel) => {
        const [head, ...rest] = sel.split('>>>').map((s) => s.trim());
        let at = [];
        for (const r of roots()) at.push(...r.querySelectorAll(head));
        for (const part of rest) {
            const next = new Set();
            for (const host of at) {
                if (!host.shadowRoot) continue;
                for (const r of [host.shadowRoot, ...shadows(host.shadowRoot, [])]) for (const e of r.querySelectorAll(part)) next.add(e);
            }
            at = [...next];
        }
        return at;
    };
    return {
        roots,
        docs: topDocs,
        wake,
        inert,
        // The top document's own answer first: a plain query costs nothing
        // extra when the element is where it usually is.
        first(sel) {
            if (sel.includes('>>>')) return pierced(sel)[0] || null;
            const d = start();
            const el = d && d.querySelector(sel);
            if (el) return el;
            for (const r of roots().slice(1)) { const e = r.querySelector(sel); if (e) return e; }
            return null;
        },
        all(sel) {
            if (sel.includes('>>>')) return pierced(sel);
            const out = []; for (const r of roots()) out.push(...r.querySelectorAll(sel)); return out;
        },
        style: (el) => (el.ownerDocument.defaultView || window).getComputedStyle(el),
        text() {
            let t = '';
            for (const d of topDocs()) {
                if (d.body) t += '\n' + d.body.innerText;
                for (const s of shadows(d, [])) t += '\n' + s.textContent;
            }
            return t;
        },
    };
})()"#
);

/// The `invalid` listener of a navigation watch (`n`, its `on` and window
/// `w` in scope): which fields failed their checks, the first three named
/// as a person reads them (label, else aria-label or placeholder, else a
/// selector) with the browser's own message, what to fix: `"First Name":
/// Please fill out this field`. One copy for CLICK_PREP's `armNav`, Enter's
/// watch ([`ENTER_MAY_NAVIGATE`]) and the WebDriver engines' `ARM_NAV`.
macro_rules! invalid_listener_js {
    () => {
        r#"
    on(w, 'invalid', (e) => {
        n.invalid = true;
        if (n.badN++ >= 3) return;
        try {
            const t = e.target, lab = t.labels && t.labels[0], id = t.getAttribute('name');
            const name = ((lab && lab.innerText) || t.getAttribute('aria-label') || t.getAttribute('placeholder') || '')
                .replace(/\s+/g, ' ').trim().slice(0, 40);
            const who = name ? JSON.stringify(name)
                : t.localName + (t.id ? '#' + t.id : id ? '[name=' + JSON.stringify(id) + ']' : '');
            n.bad.push(who + ': ' + String(t.validationMessage || 'invalid').replace(/\.\s*$/, ''));
        } catch (_) {}
    });
"#
    };
}
pub(crate) use invalid_listener_js;

/// `(el) => …`: the field that takes the keys while `el` has the focus, in a
/// component's shadow root or a frame too; `undefined` when there is none.
/// `null` when it is in a frame of another site, which the page can't look
/// into.
macro_rules! focused_js {
    () => {
        r#"((el) => {
    for (;;) {
        if (el && el.shadowRoot && el.shadowRoot.activeElement) el = el.shadowRoot.activeElement;
        else if (el && (el.tagName === 'IFRAME' || el.tagName === 'FRAME')) {
            let d = null;
            try { d = el.contentDocument; } catch (_) {}
            if (!d) return null;
            el = d.activeElement;
        } else return el || undefined;
    }
})"#
    };
}

/// `(el) => el`: counts the presses and the releases of keys that reach the
/// window of `el`, which has the focus, until the next such count or for ten
/// seconds: `__nvKeys()` on the top window (see [`Page::keys_lost`]). Not the
/// key that only looks for a login window. `__nvKeys.all(n)`: true once `n`
/// of both have come. Where the page keeps presses from who listens after it,
/// `__nvKeys()` is what the browser counted, that key with it.
macro_rules! count_keys_js {
    () => {
        r#"((el) => {
    try {
        if (window.__nvKeys) window.__nvKeys(true);
        if (el === null) return el;
        const w = (el ? el.ownerDocument : document).defaultView;
        const n = { keydown: 0, keyup: 0 };
        const counted = () => { try { return Object.keys(n).map((t) => w.performance.eventCounts.get(t)); } catch (_) { return []; } };
        const before = counted();
        let all = null;
        const key = (e) => { if (e.key !== 'Unidentified') n[e.type]++; if (all) all(); };
        key.__nv = true;
        const keys = (end) => {
            if (end) { for (const t in n) w.removeEventListener(t, key, true); if (window.__nvKeys === keys) delete window.__nvKeys; }
            const [down, up] = counted().map((now, i) => now - before[i]);
            return down > n.keydown ? [down, up] : [n.keydown, n.keyup];
        };
        keys.all = (sent) => new Promise((yes) => {
            all = () => { if (n.keydown >= sent && n.keyup >= sent) { all = null; yes(true); } };
            all();
        });
        for (const t in n) w.addEventListener(t, key, true);
        Object.defineProperty(window, '__nvKeys', { value: keys, configurable: true, enumerable: false });
        setTimeout(keys, 10000, true);
    } catch (_) {}
    return el;
})"#
    };
}

/// `(el) => …`: whether what `el` holds is a secret, a password or a code
/// sent to a phone: `history` leaves it out, and a test writes it as
/// `${secret:…}`. (A component's own `type` and `autocomplete` count too.)
macro_rules! secret_js {
    () => {
        "((el) => !!el && (el.type === 'password' \
         || /(current|new)-password|one-time-code/.test(el.getAttribute('autocomplete') || '')))"
    };
}

/// `nvRoots(d, whole)`: the open shadow roots in document `d` (nested ones
/// too, at most 2000), kept per document between calls (`__nvRoots` on its
/// window). The first call walks every element, by a tree walker: 6.1 ms
/// at 60,000 on a document no script walked before, 2.6 ms on one walked
/// already (Chrome 158; a `getElementsByTagName('*')` loop over the same
/// elements in the same order took 8.5 and 3.2). After that an observer of
/// insertions in the document and in each root keeps what was added, and
/// a call walks only that. When a page inserts too much between two calls,
/// the observer stops and the next call walks the whole document again.
/// A root attached to an element that was already in the page (a late
/// `attachShadow`, or a custom element defined after its elements were
/// parsed) is found only by a whole walk: a caller that needs every root
/// asks for one with `whole`. The change journal's walks are such (see
/// [`JOURNAL_ARM`]), so the click after a read walks only what the page
/// inserted since that read.
macro_rules! shadow_roots_js {
    () => {
        r#"
    const nvRoots = (d, whole) => {
        const MAX = 2000, v = d.defaultView;
        let k = v && v.__nvRoots;
        if (!k || k.d !== d) {
            k = { d, list: [], has: new Set(), added: [], recs: 0, stale: true };
            k.take = (recs) => {
                if (k.stale) return;
                k.recs += recs.length;
                for (const r of recs) for (const n of r.addedNodes) if (n.nodeType === 1) k.added.push(n);
                if (k.recs > 20000 || k.added.length > 5000) { k.stale = true; k.added = []; k.mo.disconnect(); }
            };
            k.mo = new MutationObserver(k.take);
            k.add = (r) => {
                if (k.has.has(r) || k.list.length >= MAX) return;
                k.has.add(r); k.list.push(r);
                k.mo.observe(r, { childList: true, subtree: true });
                k.walk(r);
            };
            k.walk = (scope) => {
                if (scope.shadowRoot) k.add(scope.shadowRoot);
                const w = (scope.ownerDocument || scope).createTreeWalker(scope, 1);
                for (let e = w.nextNode(); e && k.list.length < MAX; e = w.nextNode()) {
                    const r = e.shadowRoot;
                    if (r) k.add(r);
                }
            };
            if (v) Object.defineProperty(v, '__nvRoots', { value: k, configurable: true, enumerable: false, writable: true });
        }
        if (!k.stale && !whole) {
            k.take(k.mo.takeRecords());
        }
        if (k.stale || whole) {
            k.mo.disconnect();
            k.list = []; k.has = new Set(); k.added = []; k.recs = 0; k.stale = false;
            k.mo.observe(d, { childList: true, subtree: true });
            k.walk(d);
            return k.list;
        }
        // Roots whose host left the page are dropped (an engine without
        // `isConnected` keeps them: watched for nothing).
        const added = k.added;
        k.added = [];
        if (k.list.some((r) => r.isConnected === false)) {
            k.list = k.list.filter((r) => r.isConnected !== false);
            k.has = new Set(k.list);
        }
        for (const n of added) if (n.isConnected !== false) k.walk(n);
        return k.list;
    };
"#
    };
}

/// `nvFind(d, g)`: the elements of document `d` (its own tree: not its
/// shadow roots or frames) that group `g` matches, in document order, as
/// `d.querySelectorAll` gives them; `says` is the history entry's heading
/// and status messages, `controls` the form fields a click compares. Kept
/// per document between calls (`__nvIdx` on its window), because each
/// query is a pass over the whole document (about 0.6 ms per selector
/// part at 76,000 elements, Chrome 153) and pages change little between
/// two actions. A group's first call queries the document; after that one
/// observer of the document's insertions and of `role`/`aria-live`
/// changes keeps what changed, and a call re-matches only that: inserted
/// subtrees and changed elements, entries out of the document dropped when
/// an element was removed. A page that changes more than `MAX` elements
/// between two calls is queried whole again (cheaper than re-matching
/// that much). An engine whose observer misses a change made to an element
/// out of the page (asked once per document) is queried every time.
macro_rules! element_index_js {
    () => {
        r#"
    const nvFind = (d, g) => {
        const SEL = {
            says: 'h1,[role=status],[role=alert],[aria-live=polite],[aria-live=assertive],output',
            controls: 'input,textarea,select',
        };
        const v = d.defaultView;
        let k = v && v.__nvIdx;
        if (!v) return [...d.querySelectorAll(SEL[g])];
        if (!k || k.d !== d || k.ver !== 1) {
            const MAX = 300;
            k = { ver: 1, d, groups: {}, added: [], attrd: [], rm: false, live: false, mo: null };
            // The engine's observer, asked on an element out of the page
            // (nothing the page sees): an insertion, an attribute, and
            // `innerHTML` replacing what was inserted.
            try {
                const t = d.createElement('div'), x = d.createElement('div'), o = new v.MutationObserver(() => {});
                o.observe(t, { childList: true, subtree: true, attributes: true, attributeFilter: ['role'] });
                t.appendChild(x);
                x.setAttribute('role', 'status');
                t.innerHTML = '<p></p>';
                const recs = o.takeRecords();
                o.disconnect();
                if (recs.length === 3 && recs[0].addedNodes[0] === x && recs[1].attributeName === 'role'
                    && recs[2].removedNodes[0] === x && recs[2].addedNodes[0] === t.firstChild) {
                    k.mo = new v.MutationObserver((recs) => k.take(recs));
                }
            } catch (_) {}
            k.drop = () => {
                k.live = false; k.groups = {}; k.added = []; k.attrd = []; k.rm = false;
                if (k.mo) k.mo.disconnect();
            };
            k.take = (recs) => {
                if (!k.live) return;
                for (const r of recs) {
                    if (r.type === 'attributes') { k.attrd.push(r.target); continue; }
                    for (const n of r.addedNodes) if (n.nodeType === 1) k.added.push(n);
                    if (!k.rm) for (const n of r.removedNodes) if (n.nodeType === 1) { k.rm = true; break; }
                }
                if (k.added.length + k.attrd.length > MAX) k.drop();
            };
            const order = (a, b) => (a.compareDocumentPosition(b) & 2 ? 1 : -1);
            k.get = (g) => {
                if (k.live) k.take(k.mo.takeRecords());
                let G = k.groups[g];
                if (k.live && (k.added.length || k.attrd.length || k.rm)) {
                    const added = k.added, attrd = k.attrd, rm = k.rm;
                    k.added = []; k.attrd = []; k.rm = false;
                    for (const h in k.groups) {
                        const H = k.groups[h], sel = SEL[h];
                        // An inserted element may have moved: its place is
                        // asked again. An element leaves the document only
                        // with a removed element (it or an ancestor).
                        const put = (e) => { H.set.add(e); H.sort = true; };
                        for (const n of added) {
                            if (n.matches(sel)) put(n);
                            if (n.firstElementChild) for (const e of n.querySelectorAll(sel)) put(e);
                        }
                        for (const t of attrd) {
                            if (!t.matches(sel)) { if (H.set.delete(t)) H.cut = true; } else if (!H.set.has(t)) put(t);
                        }
                        if (rm) for (const e of H.set) if (!d.contains(e)) { H.set.delete(e); H.cut = true; }
                    }
                }
                if (!G) {
                    const all = d.querySelectorAll(SEL[g]);
                    G = { set: new Set(all), list: [...all], sort: false, cut: false };
                    if (!k.mo) return G.list;
                    k.groups[g] = G;
                    if (!k.live) {
                        k.live = true;
                        k.mo.observe(d, { childList: true, subtree: true, attributes: true, attributeFilter: ['role', 'aria-live'] });
                    }
                    return G.list;
                }
                if (G.sort) G.list = [...G.set].sort(order);
                else if (G.cut) G.list = G.list.filter((e) => G.set.has(e));
                G.sort = false; G.cut = false;
                return G.list;
            };
            Object.defineProperty(v, '__nvIdx', { value: k, configurable: true, enumerable: false, writable: true });
        }
        return k.get(g);
    };
"#
    };
}
pub(crate) use element_index_js;

/// Scroll the element into view and, if it is visible and actually receives
/// a pointer event at its centre, return that point for a *trusted* CDP
/// mouse event (`isTrusted: true`, default actions, focus, user activation
/// — what real sites expect).
///
/// First it lets the element settle: CSS animations and transitions running
/// on it or an ancestor (a modal sliding in) are allowed to finish, because
/// a user clicks what has stopped moving, and pages often wire a dialog's
/// buttons only once it has finished opening. Pages with nothing animating
/// pay nothing for this.
///
/// An element under something else (a toast, an overlay, a sticky header)
/// is scrolled to other positions, then waited for. If it stays covered,
/// `strict` returns `{covered}` and nothing is clicked: a user can't reach
/// it either. Without `strict` (`--force`, or an engine with no layout) the
/// element gets DOM-dispatched events, reported as `synthetic`. An element
/// with no box at all always gets those.
///
/// With `effects`, it also starts watching what the click will change (see
/// [`Page::click_effect`]), and on a page younger than `youngMs` keeps the
/// element and its ancestors (`__nvPath`), to tell whether anything
/// listened for the click (see [`Page::wired_later`]); with `gel`
/// (DevTools' `getEventListeners`, or navigera's store holding it: see
/// [`Page::kept_gel`]), counted as the press comes.
const CLICK_PREP: &str = crate::page_js!(concat!(
    r#"async function prep(el, force, settleMs, strict, button, mods, effects, youngMs, gel, enabledMs) {
    if (gel && typeof gel === 'object') gel = gel.gel;
    const deadline = Date.now() + (force ? 0 : settleMs);
    const left = (until) => Math.max(0, until - Date.now());
    // The same for the match a user can see, if this one is hidden.
    const instead = async () => {
        const n = await "#,
    shown_instead_js!(),
    r#"(el, this && this.__nvAgain);
        return n && prep.call(this, n, force, left(deadline), strict, button, mods, effects, youngMs, gel, enabledMs == null ? enabledMs : left(enabledBy));
    };
    // navigera's own listeners, told from the page's by PATH_LISTENERS.
    const ours = (f) => { f.__nv = true; return f; };
    // A frame (true), else 100 ms (false). A hidden page draws no frames,
    // and the user's own browser (no flags of navigera's) runs its timers
    // about once a second: one task of the page's event loop stands in
    // there, which a deferred zero-delay commit has also run by.
    const frameOr100 = () => new Promise((res) => {
        if (el.ownerDocument.visibilityState === 'hidden') {
            const ch = new MessageChannel();
            ch.port1.onmessage = () => res(false);
            ch.port2.postMessage(0);
            return;
        }
        requestAnimationFrame(() => res(true));
        setTimeout(() => res(false), 100);
    });
    // The element's ancestors through shadow hosts: what can move it.
    const chain = new Set();
    for (let n = el; n; n = n.parentElement || (n.getRootNode && n.getRootNode().host) || null) chain.add(n);
    const moving = () => {
        const d = el.ownerDocument;
        if (!d.getAnimations) return [];
        return d.getAnimations().filter((a) => {
            if (a.playState !== 'running' || !a.effect || !chain.has(a.effect.target)) return false;
            const t = a.effect.getComputedTiming ? a.effect.getComputedTiming() : {};
            return Number.isFinite(t.endTime);
        });
    };
    // The end event of a CSS transition or animation (`transitionend`,
    // `animationend`, or its cancel) for one property on its own element:
    // pages wire a dialog's buttons in such a handler, which can run after
    // `finished` resolves. Listening from here, after the page's own
    // listener, means the page's handler has run when this resolves. Web
    // Animations (`el.animate`) have no end event: nothing to wait for.
    const ended = (a) => new Promise((res) => {
        const t = a.effect.target, kind = a.transitionProperty !== undefined ? 'transition'
            : a.animationName !== undefined ? 'animation' : null;
        if (!kind || !t || !t.addEventListener) return res();
        const done = (e) => {
            if (e.target !== t) return;
            if (kind === 'transition' ? e.propertyName !== a.transitionProperty : e.animationName !== a.animationName) return;
            t.removeEventListener(kind + 'end', done);
            t.removeEventListener(kind + 'cancel', done);
            res();
        };
        t.addEventListener(kind + 'end', done);
        t.addEventListener(kind + 'cancel', done);
        // Never held past a moment after `finished` (an event a page stopped).
        a.finished.then(() => setTimeout(() => { t.removeEventListener(kind + 'end', done); t.removeEventListener(kind + 'cancel', done); res(); }, 100), () => res());
    });
    const settle = async () => {
        const anims = moving();
        if (!anims.length) return;
        await Promise.race([
            Promise.all(anims.map((a) => a.finished.catch(() => null).then(() => null)).concat(anims.map(ended))),
            new Promise((res) => setTimeout(res, Math.max(0, deadline - Date.now()))),
        ]);
        // A frame, but not forever: a renderer that paints nothing (a
        // starved or hidden page) must not hold the click up to its timeout.
        await frameOr100();
    };
    // Mouse events are dispatched in top-level viewport coordinates: add the
    // offsets of every iframe on the way up (null if one is cross-origin).
    const topLevel = (doc, x, y) => {
        let w = doc.defaultView;
        while (w && w !== w.top) {
            const fe = w.frameElement;
            if (!fe) return null;
            const fr = fe.getBoundingClientRect();
            x += fr.left + fe.clientLeft; y += fr.top + fe.clientTop;
            w = w.parent;
        }
        return { x, y };
    };
    // Will a click here likely load a new document (link, form submit)?
    // Only a navigation of the tab's own top document is waited for: a
    // link saved (`download`) or opened elsewhere (`_blank`, a named
    // window), or one inside a frame that navigates only the frame, isn't.
    const here = (target, e) => {
        const t = (target || '').toLowerCase();
        if (t === '_top' || t === '_parent') return true;
        if (t && t !== '_self') return false;
        const w = e.ownerDocument.defaultView;
        return !w || w === w.top;
    };
    const mayNavigate = (e) => {
        const a = e.closest('a[href]');
        if (a) {
            const h = a.getAttribute('href') || '';
            if (h.startsWith('#') || h.startsWith('javascript:') || a.hasAttribute('download')) return false;
            return here(a.getAttribute('target'), e);
        }
        const c = e.closest('button, input');
        if (!(c && c.form && (c.type === 'submit' || c.type === 'image'))) return false;
        return here(c.getAttribute('formtarget') || c.form.getAttribute('target'), e);
    };
    // Whether the click then loads a new document is up to the page: a
    // router cancels a link's click and pushes a route instead, a script
    // cancels a submit and sends the form itself, a form fails validation.
    // Watched from before the press, and read after it
    // (`Page::nav_planned`), so a click waits for a navigation only when
    // one was planned. Unknown (null) when a listener ahead of these hid
    // the events: then the click waits, as before.
    const armNav = (w, form) => {
        const n = { click: null, submit: null, invalid: false, planned: false, offs: [], bad: [], badN: 0 };
        const on = (v, t, f) => { v.addEventListener(t, f, true); n.offs.push(() => v.removeEventListener(t, f, true)); };
        on(w, 'click', ours((e) => { if (!n.click) n.click = e; }));
        on(w, 'submit', (e) => { if (!n.submit) n.submit = e; });
        "#,
    invalid_listener_js!(),
    r#"
        // A handler that navigates by script (`location`, `form.submit()`).
        const api = w.navigation;
        if (api && api.addEventListener) {
            on(api, 'navigate', (e) => { if (!(e.destination && e.destination.sameDocument)) n.planned = true; });
        }
        const F = w.HTMLFormElement && w.HTMLFormElement.prototype, submit = F && F.submit;
        if (typeof submit === 'function') {
            // Put back only while ours is there: a method the page put in
            // meanwhile stays.
            const mine = function () { n.planned = true; return submit.apply(this, arguments); };
            F.submit = mine;
            n.offs.push(() => { if (F.submit === mine) F.submit = submit; });
        }
        n.off = () => { for (const off of n.offs.splice(0)) off(); };
        // Never left behind, whatever happens to the click.
        setTimeout(n.off, 10000);
        n.verdict = () => {
            n.off();
            if (n.planned) return true;
            if (!n.click) return null;
            if (n.click.defaultPrevented) return false;
            if (!form) return true;
            if (n.submit) return !n.submit.defaultPrevented;
            return n.invalid ? false : null;
        };
        Object.defineProperty(w.top, '__nvNav', { value: n, configurable: true, enumerable: false, writable: true });
    };
"#,
    shadow_roots_js!(),
    element_index_js!(),
    r#"
    // A styled checkbox/radio is often a hidden or covered <input> inside a
    // visible <label>: clicking the label is what a user does and toggles it.
    const labels = (el.labels ? [...el.labels] : []);
    const onLabel = (hit) => labels.some((l) => l === hit || l.contains(hit));
    // Where to put the element in the viewport: the centre first, then the
    // edges, which is what uncovers it from a sticky header or footer.
    const ALIGN = [
        { block: 'center', inline: 'center' }, { block: 'start', inline: 'nearest' },
        { block: 'end', inline: 'nearest' }, { block: 'nearest', inline: 'nearest' },
    ];
    // A disabled control can't be clicked by a user; wait for it to be
    // enabled (a form that unlocks Submit once valid), else say so.
    // What the click changes, to tell a click that did nothing (a control
    // the page hasn't wired up yet) from one that did something: changes to
    // the DOM of the page, of the element's document and of the shadow roots
    // around the element; events a DOM observer can't see (input, change,
    // submit, toggle, invalid, copy, a scroll, a navigation starting, a
    // clipboard write); focus moving
    // elsewhere; form values, the URL or the scroll position a script set.
    // A field, a <select> and a right or middle click are left out: what
    // they open isn't in the DOM. `Page::click_effect` reads it, removes it.
    const armEffects = (w) => {
        const top = w.top, doc = el.ownerDocument, ctl = el.control || el;
        const tag = ctl.tagName, type = (ctl.type || '').toLowerCase();
        const skip = button === 'right' || button === 'middle' || tag === 'SELECT' || tag === 'TEXTAREA'
            || !!ctl.isContentEditable
            || (tag === 'INPUT' && !['checkbox', 'radio', 'button', 'submit', 'reset', 'image'].includes(type));
        const docs = doc === top.document ? [top.document] : [top.document, doc];
        const fx = { m: 0, e: 0, obs: [], offs: [] };
        // Every open shadow root too (a button in one component often
        // changes another), as the document's list has them (`nvRoots`):
        // walked whole once per document, then only what was inserted.
        const roots = [...docs], seen = new Set(roots);
        const add = (r) => { if (r && !seen.has(r) && roots.length < 1000) { seen.add(r); roots.push(r); } };
        if (!skip) {
            for (let r = el.getRootNode(); r && r.host; r = r.host.getRootNode()) add(r);
            for (const d of docs) for (const r of nvRoots(d, false)) add(r);
        }
        const partial = roots.length >= 1000;
        if (!skip) {
            for (const r of roots) {
                const o = new MutationObserver((recs) => { fx.m += recs.length; });
                o.observe(r, { subtree: true, childList: true, attributes: true, characterData: true });
                fx.obs.push(o);
            }
            const onEvent = (e) => {
                // Scrolling the element into view lands as a scroll event of
                // the document or an ancestor a frame later: not the click's.
                const t = e.target;
                if (e.type === 'scroll' && (t.nodeType === 9 || (t.contains && t.contains(el)))) return;
                // The press takes the focus from the field typed into last,
                // which says `change` then: that typing's, not the click's.
                if (e.type === 'change' && t === focus && t !== ctl) return;
                fx.e++;
            };
            const wins = w === top ? [top] : [top, w];
            for (const v of wins) {
                // A popover opening or closing changes no attribute: its
                // `beforetoggle` says so, fired inside `showPopover()` and
                // the like, so always this click's. Not `toggle`, which is
                // queued as a later task: an earlier action's can land in
                // this click's window. A dialog or a <details> changes its
                // `open` attribute, which the observers see.
                for (const t of ['input', 'change', 'submit', 'reset', 'beforetoggle', 'scroll', 'select', 'invalid', 'hashchange',
                    'play', 'pause', 'copy', 'cut', 'fullscreenchange']) {
                    v.addEventListener(t, onEvent, true);
                    fx.offs.push(() => v.removeEventListener(t, onEvent, true));
                }
            }
            const nav = top.navigation;
            if (nav && nav.addEventListener) {
                nav.addEventListener('navigate', onEvent);
                fx.offs.push(() => nav.removeEventListener('navigate', onEvent));
            }
            // A link to a fragment of this document (a hash-routed page's
            // `#/completed`): the URL changes with the click, and the page
            // learns of it from `hashchange`, a task of its own the browser
            // runs after it, where such a page renders the view. The click
            // is answered once that has run (`__nvHash`, see
            // `Page::click_effect`). Told by the navigation's `hashChange`:
            // a URL a script pushed gets no `hashchange`, and waits for none.
            const wn = w.navigation;
            if (wn && wn.addEventListener) {
                const hash = { want: false, seen: false, end: null };
                const onNav = (e) => { if (e.hashChange) hash.want = true; };
                // On the window, after the page's own listeners there.
                const onHash = ours(() => { hash.seen = true; if (hash.end) hash.end(); });
                wn.addEventListener('navigate', onNav);
                w.addEventListener('hashchange', onHash);
                hash.off = () => {
                    wn.removeEventListener('navigate', onNav);
                    w.removeEventListener('hashchange', onHash);
                    if (top.__nvHash === hash) delete top.__nvHash;
                };
                hash.pending = () => hash.want && !hash.seen;
                hash.wait = (ms) => new Promise((res) => {
                    if (!hash.pending()) { hash.off(); res(true); return; }
                    const t = setTimeout(() => { hash.off(); res(false); }, ms);
                    hash.end = () => { clearTimeout(t); hash.off(); res(true); };
                });
                fx.hash = hash;
                Object.defineProperty(top, '__nvHash', { value: hash, configurable: true, enumerable: false, writable: true });
                setTimeout(hash.off, 10000);
            }
            // A clipboard write ("Copy link") changes nothing a page shows.
            for (const v of wins) {
                const C = v.Clipboard && v.Clipboard.prototype;
                if (!C) continue;
                for (const k of ['writeText', 'write']) {
                    const orig = C[k];
                    if (typeof orig !== 'function') continue;
                    const mine = { [k](...a) { fx.e++; return orig.apply(this, a); } }[k];
                    C[k] = mine;
                    fx.offs.push(() => { if (C[k] === mine) C[k] = orig; });
                }
            }
        }
        const focused = () => {
            let a = top.document.activeElement;
            for (;;) {
                let n = a && a.shadowRoot && a.shadowRoot.activeElement;
                if (!n && a && (a.tagName === 'IFRAME' || a.tagName === 'FRAME')) { try { n = a.contentDocument && a.contentDocument.activeElement; } catch (_) { n = null; } }
                if (!n) return a;
                a = n;
            }
        };
        // The form controls are looked up once, when armed: `state` is read
        // again only while no DOM change was seen, so the same ones are in
        // the page. From the document's index (`nvFind`): a pass over the
        // document is 1.9 ms at 76,000 elements, Chrome 153.
        const controls = [];
        if (!skip) {
            for (const d of docs) {
                const cs = nvFind(d, 'controls');
                for (let i = 0; i < cs.length && i < 300; i++) controls.push(cs[i]);
            }
        }
        const state = () => {
            let s = top.location.href + ' ' + top.history.length + ' ' + top.scrollX + ',' + top.scrollY + ' ' + ctl.checked + ' ' + ctl.value;
            for (const c of controls) s += '\u0001' + c.value + (c.checked ? '+' : '-') + c.selectedIndex;
            return s;
        };
        const before = skip ? '' : state(), focus = focused();
        // Same-origin frames nobody watched, too many shadow roots, or a
        // root the list didn't have (attached to an element already in the
        // page: a whole walk finds it): a change there would go unseen, so
        // "nothing changed" can't be said.
        const unwatched = () => partial || docs.some((d) => [...d.querySelectorAll('iframe, frame')].some((f) => {
            try { const fd = f.contentDocument; return !!(fd && !seen.has(fd) && fd.body && fd.body.childElementCount); } catch (_) { return false; }
        })) || docs.some((d) => nvRoots(d, true).some((r) => !seen.has(r)));
        // The path is kept only after a click that changed nothing: then
        // `Page::wired_later` reads it, and removes it.
        const done = (keepPath) => {
            for (const o of fx.obs) o.disconnect();
            for (const off of fx.offs) off();
            if (fx.hash && !fx.hash.pending()) fx.hash.off();
            try { delete top.__nvFx; delete top.__nvSeen; if (!keepPath && top.__nvPath) top.__nvPath.end(); } catch (_) {}
        };
        fx.check = (last) => {
            for (const o of fx.obs) fx.m += o.takeRecords().length;
            let what = skip ? '' : fx.m ? 'dom' : fx.e ? 'event' : '';
            if (!what && !skip) {
                const f = focused();
                if (f && f !== focus && f !== top.document.body && !(f.contains(el) || el.contains(f))) what = 'focus';
            }
            if (!what && !skip && state() !== before) what = 'state';
            const unsure = !what && !skip && !!last && unwatched();
            if (what || skip || last) done(!what && !skip && !unsure);
            return { what, skip, unsure, hash: !!(fx.hash && fx.hash.pending()) };
        };
        Object.defineProperty(top, '__nvFx', { value: fx, configurable: true, enumerable: false, writable: true });
    };
    const disabled = () => !!(el.disabled || el.closest('fieldset[disabled]'));
    // A disabled element is waited for the element wait, also where nothing
    // moves (no layout: settleMs is 0): a "Load more" that reads "Loading…"
    // got the click while disabled there, which did nothing and counted.
    const enabledBy = Date.now() + (force ? 0 : (enabledMs ?? settleMs));
    while (!force && disabled() && Date.now() < enabledBy) {
        const other = await instead();
        if (other) return other;
        await new Promise((res) => setTimeout(res, 50));
    }
    if (!force && strict && disabled()) return { disabled: true };
    const describe = (n) => {
        if (!n) return null;
        let s = n.tagName.toLowerCase() + (n.id ? '#' + n.id : '') + (n.classList && n.classList.length ? '.' + n.classList[0] : '');
        const t = (n.innerText || n.getAttribute('aria-label') || '').replace(/\s+/g, ' ').trim();
        return t ? s + ' ' + JSON.stringify(t.slice(0, 40)) : s;
    };
    // What a user would click for a hidden control: its label, or the
    // nearest ancestor that looks clickable and has a box.
    const visibleFor = () => {
        const sized = (n) => { const b = n.getBoundingClientRect(); return b.width >= 4 && b.height >= 4; };
        const lab = labels.find(sized);
        if (lab) return lab;
        const CLICKY = 'a[href],button,label,summary,[role=button],[role=radio],[role=checkbox],[role=option],[role=tab],[role=switch],[role=menuitem],[onclick],[tabindex]';
        for (let n = el.parentElement || (el.getRootNode() && el.getRootNode().host); n && n !== el.ownerDocument.body; n = n.parentElement || (n.getRootNode() && n.getRootNode().host)) {
            if (!sized(n)) continue;
            if (n.matches(CLICKY) || (el.ownerDocument.defaultView || window).getComputedStyle(n).cursor === 'pointer') return n;
        }
        return null;
    };
    // Nothing in the page can move the element before the press, so the
    // frame the stable-box read waits for would show the same box: the top
    // document, outside any shadow tree, loaded with its fonts and images;
    // no change to it for 100 ms (the observer the last action armed has
    // watched at least that long); no timer of 100 ms or less queued since
    // this action was armed; nothing animating. After an action that
    // repainted (a field filled just before, in a batch) that frame is a
    // whole refresh interval away: about 9 ms of every such click.
    // Not on macOS: there a browser whose page has been still a while is
    // slow to draw its next frame, and the frame wait took that delay
    // before the press. Without it the delay came after the press and the
    // page's own INP read it (a button with no handler: 304 and 328 ms in
    // 2 of 7 macOS CI runs, never before the skip).
    const still = () => {
        if (/^Mac/.test(navigator.platform)) return false;
        const d = el.ownerDocument, w = d.defaultView;
        if (!w || w !== w.top || el.getRootNode() !== d || d.hidden) return false;
        const c = w.__nvMut;
        if (!c || !(performance.now() - c.t >= 100) || !c.p || c.p.size) return false;
        if (d.readyState !== 'complete' || (d.fonts && d.fonts.status !== 'loaded')) return false;
        if (!d.getAnimations || d.getAnimations().some((a) => a.playState === 'running')) return false;
        for (const i of d.images) if (!i.complete) return false;
        return true;
    };
    // An element whose position never holds still (a perpetual drift)
    // gets this long in all to stop, then is clicked where it was last
    // read, not after the whole element wait.
    let steadyBy = null;
    // A cover that stays put and has controls of its own (a cookie banner,
    // a dialog) waits for the user, not for time: it is reported after
    // COVER_MS, not the whole element wait. One with nothing to click (a
    // loading overlay) or still animating is waited for.
    const COVER_MS = 1000;
    const CONTROLS = 'button, a[href], input:not([type=hidden]), select, textarea, summary, [role=button], [role=link], [role=checkbox], [role=switch], [role=tab], [role=menuitem]';
    const coverOf = (n) => {
        let c = n;
        while (c.parentElement && c.parentElement !== c.ownerDocument.body && !c.parentElement.contains(el)) c = c.parentElement;
        return c;
    };
    const controlsOf = (c) => [c, ...c.querySelectorAll(CONTROLS)].filter((b) => {
        if (!b.matches(CONTROLS)) return false;
        const r = b.getBoundingClientRect();
        return r.width > 0 && r.height > 0;
    });
    const animating = (c) => !!c.getAnimations && c.getAnimations({ subtree: true }).some((a) => {
        const t = a.effect && a.effect.getComputedTiming ? a.effect.getComputedTiming() : {};
        return a.playState === 'running' && Number.isFinite(t.endTime);
    });
    const label = (b) => (b.innerText || b.getAttribute('aria-label') || b.value || b.title || '').replace(/\s+/g, ' ').trim().slice(0, 30);
    const started = Date.now();
    let cover = null, coverSince = 0, persistent = false;
    let hit = null, tries = 0;
    while (!force) {
        // Checked on every pass: an element that just appeared may only now
        // be starting to slide in.
        await settle();
        const align = ALIGN[tries++ % ALIGN.length];
        const r0 = el.getBoundingClientRect();
        el.scrollIntoView(Object.assign({ behavior: 'instant' }, align));
        let box = el, r = el.getBoundingClientRect();
        const scrolled = Math.abs(r.left - r0.left) >= 0.5 || Math.abs(r.top - r0.top) >= 0.5;
        if (!(r.width > 0 && r.height > 0)) {
            const l = labels.find((l) => { const b = l.getBoundingClientRect(); return b.width > 0 && b.height > 0; });
            if (l) { box = l; l.scrollIntoView(Object.assign({ behavior: 'instant' }, align)); r = l.getBoundingClientRect(); }
        }
        // Stable box: re-read across frames until two consecutive reads
        // match - the press must land where the element IS, and a deferred
        // (zero-delay) page commit can move it between one read and the
        // press. Bounded by the settle budget: past it, click the last read.
        // A match counts only with a frame between the reads: on a busy
        // machine the 100 ms timer can win twice before the page's first
        // frame, and two reads with no frame between them see nothing move.
        // A hidden page draws no frames, and one that drew none for 500 ms
        // isn't moving anything by frames either: the timer counts there.
        if (steadyBy === null) steadyBy = Date.now() + Math.min(1000, settleMs);
        for (let idle = 0; !(box === el && !scrolled && still()); ) {
            const framed = await frameOr100();
            idle = framed ? 0 : idle + 1;
            const r2 = box.getBoundingClientRect();
            // The centre is where the press lands, so the centre is what
            // must hold still: an element that spins or pulses in place
            // (an infinite animation the settle step ignores) changes its
            // box every frame but not its middle.
            const same = Math.abs((r2.left + r2.width / 2) - (r.left + r.width / 2)) < 1
                && Math.abs((r2.top + r2.height / 2) - (r.top + r.height / 2)) < 1;
            r = r2;
            if ((same && (framed || idle >= 5 || box.ownerDocument.hidden)) || Date.now() >= Math.min(deadline, steadyBy)) break;
        }
        // The element can appear during those frames and start to slide in:
        // a slide's first frame hasn't moved yet, and the end of an ease-out
        // slide moves less than a pixel a frame, so the box read as still.
        // Settle that slide (and the page's end handler) first, from the
        // same alignment.
        if (moving().length && Date.now() < deadline) {
            tries--;
            continue;
        }
        let x = r.left + r.width / 2, y = r.top + r.height / 2;
        const root = box.getRootNode(), doc = box.ownerDocument;
        const at = (x, y) => root.elementFromPoint ? root.elementFromPoint(x, y) : doc.elementFromPoint(x, y);
        hit = (r.width > 0 && r.height > 0) ? at(x, y) : null;
        // A row's middle can fall between its cells, on the table: try the
        // middles of its own parts before calling it hidden.
        if (hit && box === el && hit !== el && hit.contains(el)) {
            for (const part of Array.from(el.children).slice(0, 8)) {
                const b = part.getBoundingClientRect();
                if (!(b.width > 0 && b.height > 0)) continue;
                const px = b.left + b.width / 2, py = b.top + b.height / 2, h = at(px, py);
                if (h && (h === el || el.contains(h))) { hit = h; x = px; y = py; break; }
            }
        }
        if (hit && (hit === el || el.contains(hit) || (hit.shadowRoot && hit.shadowRoot.contains(el)) || onLabel(hit))) {
            const p = topLevel(doc, x, y);
            if (p) {
                // Count the press reaching this document: Chrome can ack a
                // dispatched mouse event it never delivered (see click()).
                // The browser's own count goes with what is heard: a page
                // can stop every event before anyone else hears of it.
                const w = doc.defaultView;
                const press = [['pointerdown', 1], ['mousedown', 1], ['pointerup', 10], ['mouseup', 10], ['click', 10]];
                const counted = () => {
                    try { return press.reduce((sum, [t, n]) => sum + n * w.performance.eventCounts.get(t), 0); } catch (_) { return 0; }
                };
                const before = counted();
                let came = 0;
                Object.defineProperty(w.top, '__nvSeen', { get: () => Math.max(came, counted() - before || 0), configurable: true });
                // The element can move between this hit test and the press
                // (a page that shifts every frame): a press that lands on
                // something else is kept from the page whole, down to its
                // click, and said in `__nvMissed`, so the caller presses
                // again where the element is now instead of clicking what
                // took its place. First in the window's capture order.
                try { if (w.top.__nvGuard) w.top.__nvGuard(); } catch (_) {}
                delete w.top.__nvMissed;
                const guards = [];
                const unguard = () => { for (const [t, f] of guards.splice(0)) w.removeEventListener(t, f, true); };
                const swallow = ours((e) => {
                    e.preventDefault();
                    e.stopImmediatePropagation();
                    if (e.type === 'click' || e.type === 'auxclick' || e.type === 'contextmenu') unguard();
                });
                const onDown = ours((e) => {
                    unguard();
                    const h = at(e.clientX, e.clientY);
                    if (h && (h === el || el.contains(h) || (h.shadowRoot && h.shadowRoot.contains(el)) || onLabel(h))) return;
                    if (e.composedPath && e.composedPath().includes(el)) return;
                    came++;
                    w.top.__nvMissed = describe(h) || 'nothing';
                    for (const t of ['mousedown', 'pointerup', 'mouseup', 'click', 'auxclick', 'contextmenu']) {
                        guards.push([t, swallow]);
                        w.addEventListener(t, swallow, true);
                    }
                    setTimeout(unguard, 1000);
                    swallow(e);
                });
                guards.push(['pointerdown', onDown]);
                w.addEventListener('pointerdown', onDown, true);
                w.top.__nvGuard = unguard;
                for (const [t, n] of press)
                    w.addEventListener(t, ours(() => { came += n; }), { capture: true, once: true });
                // Where the press's click event goes. A page that replaces
                // the element on mousedown, or moves it on pointerdown (a
                // banner put in above it), has the click sent to what the
                // down and up targets share, an ancestor, or not sent at all
                // when the pressed element left the page (Chrome 153 and 157
                // send none): the page saw the press, but the element's own
                // handler never ran.
                // `__nvOff()`, read with the press's arrival, says where the
                // click went, '' for nowhere. A click through the element's
                // label is the element's. Inside a closed shadow root the
                // window sees only the host: then only the element's own
                // listener tells, and nothing is said when it heard none.
                try { if (w.top.__nvOffEnd) w.top.__nvOffEnd(); } catch (_) {}
                const kind = button === 'right' ? 'contextmenu' : button === 'middle' ? 'auxclick' : 'click';
                let on = false, went = null, seen = false, up = false, outer = el, closed = false;
                for (let r = el.getRootNode(); r && r.host; r = outer.getRootNode()) {
                    if (r.mode === 'closed') closed = true;
                    outer = r.host;
                }
                const onEl = ours(() => { on = true; });
                const onUp = ours(() => { up = true; });
                const onWin = ours((e) => {
                    seen = true;
                    if (on || went) return;
                    const t = e.target;
                    if (closed && t === outer) return;
                    if (t === el || (e.composedPath && e.composedPath().includes(el))
                        || (t && t.nodeType === 1 && (el.contains(t) || onLabel(t)))) { on = true; return; }
                    went = (t && t.nodeType === 1 && describe(t)) || 'the document';
                });
                const off = () => (on || w.top.__nvMissed ? null : went || (up && !seen && !el.isConnected ? '' : null));
                const offEnd = () => {
                    w.removeEventListener(kind, onWin, true);
                    w.removeEventListener('mouseup', onUp, true);
                    el.removeEventListener(kind, onEl, true);
                    if (w.top.__nvOff === off) delete w.top.__nvOff;
                    if (w.top.__nvOffEnd === offEnd) delete w.top.__nvOffEnd;
                };
                w.addEventListener(kind, onWin, true);
                w.addEventListener('mouseup', onUp, true);
                // Only where the window can't tell (its event's path starts at
                // the host): a click listener on the element would make it
                // `clickable` in the next read, and a whole capture of the one
                // after, when it comes off.
                if (closed) el.addEventListener(kind, onEl, { capture: true, once: true });
                w.top.__nvOff = off;
                w.top.__nvOffEnd = offEnd;
                setTimeout(offEnd, 10000);
                if (effects) armEffects(w);
                // A page that loaded a moment ago may not have wired the
                // element up yet: keep what a click on it reaches, the
                // element, its ancestors through shadow hosts, its document
                // and window. In the top document only: DevTools' listener
                // count, read there, doesn't see a frame's nodes.
                const young = !!effects && youngMs > 0 && w === w.top && performance.now() < youngMs;
                if (young) {
                    const nodes = [];
                    for (let n = el; n; n = n.parentNode || (n.nodeType === 11 && n.host) || null) nodes.push(n);
                    nodes.push(w);
                    const path = { nodes };
                    // The page's listeners on the path for a click's events,
                    // with DevTools' getEventListeners (`gel`); navigera's
                    // own don't count.
                    path.count = (gel) => {
                        let n = 0;
                        for (const node of nodes) {
                            const l = gel(node);
                            for (const t of ['click', 'mousedown', 'mouseup', 'pointerdown', 'pointerup', 'touchstart', 'touchend'])
                                for (const x of l[t] || []) if (!(x.listener && x.listener.__nv)) n++;
                        }
                        return n;
                    };
                    // Counted as each event of the press comes (`heard`; all
                    // of it once `done`): read after the press, a listener
                    // the page adds a moment later (a timer that wires the
                    // element, on a loaded machine) passed for one that
                    // heard it, and the click was never sent again. The
                    // press and its release are two tasks of the page: a
                    // listener added between them hears the click.
                    const armed = [];
                    if (typeof gel === 'function') {
                        path.heard = 0;
                        for (const t of ['pointerdown', 'mousedown', 'pointerup', 'mouseup', 'click']) {
                            const f = ours(() => {
                                if (!path.heard) path.heard = path.count(gel);
                                if (t !== 'pointerdown' && t !== 'mousedown') path.done = true;
                            });
                            armed.push([t, f]);
                            w.addEventListener(t, f, { capture: true, once: true });
                        }
                    }
                    path.end = () => {
                        for (const [t, f] of armed.splice(0)) w.removeEventListener(t, f, true);
                        if (w.top.__nvPath === path) delete w.top.__nvPath;
                    };
                    Object.defineProperty(w.top, '__nvPath', { value: path, configurable: true, enumerable: false, writable: true });
                    setTimeout(path.end, 10000);
                }
                const nav = mayNavigate(el);
                if (nav) armNav(w, !el.closest('a[href]'));
                const shadow = !!el.getRootNode && el.getRootNode() !== el.ownerDocument;
                return Object.assign(p, { nav, check: true, effects: !!effects, young, shadow });
            }
            // Inside a cross-origin frame: our coordinates are frame-local;
            // the caller asks CDP for the box instead.
            return { xframe: true, nav: mayNavigate(el) };
        }
        // Covered (a toast, a closing overlay), not laid out yet, or not
        // shown yet (the button of a dialog that is opening): try the other
        // alignments at once, then give it a moment, as long as the element
        // wait, as a user would wait for it. One hidden on purpose is not
        // waited for long: its own ancestor answers the hit test (a styled
        // control's real input, clipped to a pixel), or it has no box and
        // something a user can click stands for it (its label or card).
        // Hidden by `visibility` or `pointer-events`, it is waiting to be
        // shown or enabled: waited for.
        if (hit && tries < ALIGN.length) continue;
        if (hit && strict && !hit.contains(el)) {
            const c = coverOf(hit);
            if (c !== cover) {
                cover = c;
                coverSince = Date.now();
            } else if (Date.now() - coverSince >= COVER_MS && !animating(c) && controlsOf(c).length) {
                persistent = true;
                break;
            }
        } else cover = null;
        const other = await instead();
        if (other) return other;
        const st = (el.ownerDocument.defaultView || window).getComputedStyle(el);
        const pending = st.visibility === 'hidden' || st.pointerEvents === 'none';
        const onPurpose = hit ? hit.contains(el) && !pending : !!visibleFor();
        if (Date.now() >= deadline || (onPurpose && Date.now() >= deadline - settleMs + 300)) break;
        await new Promise((res) => setTimeout(res, 100));
    }
    if (!force && strict && (!hit || hit.contains(el))) {
        // Hidden where it is: zero size, clipped, or under its own wrapper.
        // A user can't click it; they click what stands for it.
        return { hidden: true, at: describe(hit), instead: describe(visibleFor()) };
    }
    if (hit && !force && strict) {
        // Under something else the whole time: a user would hit that
        // instead. Nothing was clicked.
        el.scrollIntoView({ block: 'center', inline: 'center', behavior: 'instant' });
        const c = coverOf(hit);
        const controls = controlsOf(c).map(label).filter((t) => t).slice(0, 4);
        return { covered: true, covered_by: describe(c), controls, persistent, waited: Date.now() - started };
    }
    const view = el.ownerDocument.defaultView;
    const b = button === 'right' ? 2 : button === 'middle' ? 1 : 0;
    const types = b === 2 ? ['pointerdown', 'mousedown', 'pointerup', 'mouseup', 'contextmenu']
        : b === 1 ? ['pointerdown', 'mousedown', 'pointerup', 'mouseup', 'auxclick']
        : ['pointerdown', 'mousedown', 'pointerup', 'mouseup', 'click'];
    const keys = { altKey: !!(mods & 1), ctrlKey: !!(mods & 2), metaKey: !!(mods & 4), shiftKey: !!(mods & 8) };
    for (const type of types) {
        el.dispatchEvent(new MouseEvent(type, { bubbles: true, cancelable: true, composed: true, button: b, view, ...keys }));
    }
    return { synthetic: true, covered: !!hit && !force, covered_by: hit && hit !== el ? describe(hit) : null, nav: mayNavigate(el) };
}"#
));

/// Armed by [`Page::mark_action`] before an action runs: the DOM-change
/// count's baseline for the settle proof (see [`Page::action_settle_wait`]),
/// and a count of the timers the page schedules from then on with a delay
/// up to the after-action window (100 ms). A chained fetch the page defers
/// by such a timer is work the window used to wait for; the proof waits for
/// those timers too (intervals count until cleared), so it never reports
/// before work today's window would have seen start. Timers keep their ids
/// and arguments; the hooks are put back by [`SETTLE_UNHOOK`], when the
/// next action re-arms, or after 10 s, and only while ours are in place.
///
/// The arm is kept in the document as a function (`c.arm`), so the next
/// action there sends [`SETTLE_REARM`] instead: a page compiles a script
/// sent by `Runtime.evaluate` each time it gets one, and this one costs it
/// about 0.1 ms to compile against 4 us to run.
///
/// It also counts (`c.q`) the work the page posts from then on by other
/// means than a timer (a frame callback, an idle callback, a posted
/// message, a scheduler task), and keeps the last action's timer set
/// (`c.pp`): [`TURN_QUIET`] reads both to tell whether anything the action
/// queued is still to run.
const SETTLE_ARM: &str = crate::page_js!(concat!(
    "(() => {
    const real = ",
    super::own_time::real_time!(),
    r#";
    let c = window.__nvMut;
    if (!c) {
        const T = real(), P = T.P;
        c = { n: 0, w: null, w2: null, T, t: P.now() };
        c.o = new MutationObserver((r) => { c.n += r.length; c.t = P.now(); const w = c.w; if (w) { c.w = null; w(); } const w2 = c.w2; if (w2) { c.w2 = null; w2(); } });
        c.o.observe(document, { subtree: true, childList: true, characterData: true, attributes: true });
        Object.defineProperty(window, '__nvMut', { value: c, configurable: true, enumerable: false });
    }
    if (!c.arm) c.arm = () => {
    c.a = c.n;
    if (c.unT) c.unT();
    // The page's timers as they are now, which the hooks call and are put
    // back to: a page may have brought its own since the last action. `c.T`
    // are the browser's, as the first action found them, for navigera's own use.
    const T = { st: window.setTimeout, ct: window.clearTimeout, si: window.setInterval, ci: window.clearInterval };
    if (!c.T) c.T = real();
    const p = new Set();
    c.pp = c.p; c.p = p; c.e = null; c.lim = 100; c.q = 0;
    const done = (id) => { if (p.delete(id) && !p.size && c.p === p && c.e) { const e = c.e; c.e = null; e(); } };
    const short = (f, d) => typeof f === 'function' && (Number(d) || 0) <= c.lim && !(window.__nvClock && window.__nvClock.paused());
    const st = { setTimeout(f, d, ...a) {
        if (!short(f, d)) return T.st.call(window, f, d, ...a);
        const id = T.st.call(window, function () { try { return f.apply(this, a); } finally { done(id); } }, d);
        p.add(id); return id;
    } }.setTimeout;
    const si = { setInterval(f, d, ...a) {
        const id = T.si.call(window, f, d, ...a);
        if (short(f, d)) p.add(id);
        return id;
    } }.setInterval;
    const ct = { clearTimeout(id) { T.ct.call(window, id); done(id); } }.clearTimeout;
    const ci = { clearInterval(id) { T.ci.call(window, id); done(id); } }.clearInterval;
    const ours = { setTimeout: st, setInterval: si, clearTimeout: ct, clearInterval: ci };
    for (const k in ours) window[k] = ours[k];
    const posts = [[window, 'requestAnimationFrame'], [window, 'requestIdleCallback'], [window, 'postMessage'],
        [window.MessagePort && MessagePort.prototype, 'postMessage'], [window.Scheduler && Scheduler.prototype, 'postTask']]
        .filter(([o, k]) => o && typeof o[k] === 'function')
        .map(([o, k]) => { const f = o[k]; return [o, k, f, { [k](...a) { c.q++; return f.apply(this, a); } }[k]]; });
    for (const [o, k, , w] of posts) o[k] = w;
    const g = (c.g || 0) + 1; c.g = g;
    c.unT = () => {
        c.unT = null;
        const orig = { setTimeout: T.st, setInterval: T.si, clearTimeout: T.ct, clearInterval: T.ci };
        for (const k in ours) if (window[k] === ours[k]) window[k] = orig[k];
        for (const [o, k, f, w] of posts) if (o[k] === w) o[k] = f;
    };
    c.T.st.call(window, () => { if (c.g === g && c.unT) c.unT(); }, 10000);
    return 0;
    };
    return c.arm();
})()"#
));

/// The parameters to run [`SETTLE_ARM`] or [`SETTLE_REARM`] with: `[what it
/// answers, whether the tab is hidden]`. An action begins with it, so that
/// its frames (see [`super::frames`]) need no question of their own.
fn arm_and_look(arm: &str) -> Value {
    let expression = format!("[{arm}, document.visibilityState === 'hidden']");
    json!({ "expression": expression, "returnByValue": true })
}

/// `[location.href, document.title, also, doc]`: the state an action's
/// answer reports, what the expression `also` gives (null if it throws),
/// and what the document is ([`crate::docstatus::DOC_JS`]), in one read.
pub fn tail_js(also: &str) -> String {
    format!(
        "(() => {{ let s = null; try {{ s = {also}; }} catch (_) {{}} return [location.href, document.title, s, {}]; }})()",
        crate::docstatus::DOC_JS
    )
}

/// A read made for [`Page::want_tail`]: the connection's command and event
/// counts from before it was written, what it read, and what
/// [`TURN_QUIET`] said with it.
type TailRead = ([u64; 2], Value, bool);

/// What decides whether [`Page::fresh_layout`] lays the page out again:
/// the document (a random id kept in it), its DOM changes so far (a
/// `MutationObserver` count; without one, a new value each time), its
/// scroll and its viewport, and the same of each same-origin frame in it.
/// Changes inside shadow roots aren't counted.
const LAYOUT_TOKEN: &str = "(() => { const tok = (w) => { try { let c = w.__nvLay; if (!c) { c = { n: 0, id: Math.random() }; \
     try { new w.MutationObserver((r) => { c.n += r.length; }).observe(w.document, \
     { subtree: true, childList: true, characterData: true, attributes: true }); } catch (e) { c.n = NaN; } \
     Object.defineProperty(w, '__nvLay', { value: c, configurable: true, enumerable: false }); } \
     let s = [c.id, Number.isNaN(c.n) ? Math.random() : c.n, w.scrollX, w.scrollY, w.innerWidth, w.innerHeight].join(' '); \
     for (let i = 0; i < w.frames.length; i++) s += '|' + tok(w.frames[i]); return s; } catch (e) { return 'x'; } }; \
     return tok(window); })()";

/// [`SETTLE_ARM`] again in a document that has it: the kept function, or
/// -1 when the document has none (a new one, or the counter stopped).
const SETTLE_REARM: &str = "(() => { const c = window.__nvMut; return c && c.arm ? c.arm() : -1; })()";

/// True when nothing the action since [`SETTLE_ARM`] queued is still to
/// run: no short timer of its own or of the action before it, and no work
/// posted another way (see `c.q`). Read with the action's last look at the
/// page (see [`Page::turn_start`]); false wherever the arm's hooks are not
/// in place.
const TURN_QUIET: &str =
    "(() => { const c = window.__nvMut; return !!(c && c.unT && c.p && !c.p.size && !(c.pp && c.pp.size) && !c.q); })()";

/// Words that say a page is between states ("Loading…", "Saving").
pub(crate) const PLACEHOLDER_WORDS: &[&str] = &[
    "loading",
    "please wait",
    "saving",
    "submitting",
    "processing",
    "searching",
    "updating",
    "sending",
    "signing in",
    "logging in",
];

/// Whether the page shows that it is waiting for something: a short line of
/// its text with one of [`PLACEHOLDER_WORDS`], a part marked `aria-busy`,
/// or a progress bar that says no value.
static SHOWS_PLACEHOLDER: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
    format!(
        "(() => {{ const b = document.body; if (!b) return false; \
         for (const e of document.querySelectorAll('[aria-busy=true], [role=progressbar]:not([aria-valuenow]), progress:not([value])')) \
           if (e.getClientRects().length) return true; \
         return /^(?=.{{1,40}}$).*(?<![\\p{{L}}\\p{{N}}])(?:{})(?![\\p{{L}}\\p{{N}}])/imu.test(b.innerText); }})()",
        PLACEHOLDER_WORDS.join("|")
    )
});

/// How long after its last answer a page may still show the placeholder
/// that answer replaces (see [`Page::placeholder_wait`]).
const PLACEHOLDER_DRAW: Duration = Duration::from_millis(100);

/// When nothing moved for a while: the machine or the browser stood still. A
/// wait for silence must not count that time: what the browser has to say,
/// and the page's next request, come after it. A wait looks every few ms, and
/// a look ([`Page::look_again`]) that takes much longer is such a time.
#[derive(Default)]
struct StoodStill(std::sync::Mutex<std::collections::VecDeque<(Instant, Instant)>>);

impl StoodStill {
    /// What a look takes at most on a page and a machine with little to do.
    const LOOK: Duration = Duration::from_millis(20);
    /// A page that is busy in every frame answers late each time, and a read
    /// must not wait longer there. A look this long is no frame any more.
    const LONG: Duration = Duration::from_millis(200);
    /// The most a wait leaves out, for a page that is never free.
    const MOST: Duration = Duration::from_secs(1);

    /// A look went from `from` to `to`.
    fn looked(&self, from: Instant, to: Instant) {
        if to.duration_since(from) > Self::LOOK {
            let mut times = self.0.lock().unwrap();
            times.truncate(63);
            times.push_front((from, to));
        }
    }

    /// How long it was since `start`, in looks of over `least`.
    fn since(&self, start: Instant, least: Duration) -> Duration {
        let times = self.0.lock().unwrap();
        let long = times.iter().filter(|(from, to)| to.duration_since(*from) > least);
        long.map(|(from, to)| to.saturating_duration_since(start.max(*from + Self::LOOK)))
            .sum::<Duration>()
            .min(Self::MOST)
    }
}

/// The settle proof's minimum span after the last response (see
/// [`Page::action_settle_wait`]): half the window.
fn settle_floor(quiet: Duration) -> Duration {
    quiet / 2
}

/// `expression`, wrapped so that a function it evaluates to is called:
/// `() => …`, `(() => …)()` and a plain `document.title` all give a value.
pub(crate) fn call_if_function(expression: &str) -> String {
    format!("(() => {{ const __r = ({expression}\n); return (typeof __r === 'function') ? __r() : __r; }})()")
}

/// What [`promise_marked`] gives in place of a promise.
const PROMISE_MARK: &str = "\u{0}nv:promise";

/// [`call_if_function`], but a value that is a promise (of any frame's
/// realm) comes back as [`PROMISE_MARK`]: by value a promise is `{}`, which
/// an empty object is too.
fn promise_marked(expression: &str) -> String {
    format!(
        "(() => {{ const __r = ({expression}\n); const __v = (typeof __r === 'function') ? __r() : __r; \
         return Object.prototype.toString.call(__v) === '[object Promise]' ? {} : __v; }})()",
        serde_json::to_string(PROMISE_MARK).unwrap_or_default()
    )
}

/// Puts back the timer functions [`SETTLE_ARM`] wrapped.
const SETTLE_UNHOOK: &str = "(() => { const c = window.__nvMut; if (c && c.unT) c.unT(); return 0; })()";

/// What starts every string [`ascii_safe`] marked; a page's own string
/// that starts with it is always marked, so none is taken for one.
const SAFE_TAG: &str = "\u{1}nv:";

/// The mark on a string a page sent as the base64 of its UTF-8.
const B64_MARK: &str = "\u{1}nv:b64:";

/// The mark on a string a page sent as it was, because it starts with
/// [`SAFE_TAG`] or could not be encoded (Chrome before 140 has no
/// `Uint8Array.prototype.toBase64`; a page may have replaced it or
/// `TextEncoder`).
const RAW_MARK: &str = "\u{1}nv:raw:";

/// Below this many UTF-16 units a string comes back as it is.
const B64_MIN: usize = 16 * 1024;

/// `expression` (a string's), sent back so Chrome keeps to its fast path.
/// Chrome writes every non-ASCII character of a result as a six-byte
/// `\uXXXX` escape and leaves its ASCII fast path for the whole string, so
/// one curly quote or `é` makes a page's text several times slower to come
/// back (2.8 MB, local Chrome 153, raw CDP, medians of 12: ASCII 53 ms, one
/// `é` in 20 143 ms, all `é` 302 ms, all CJK 318 ms). Above [`B64_MIN`] a
/// string with any non-ASCII character comes as the base64 of its UTF-8
/// instead (94, 172 and 278 ms there, the encoding included); the ASCII
/// test costs 1.9 ms on 2.8 MB of ASCII and stops at the first character
/// that isn't. A string that starts with [`SAFE_TAG`] is always marked, and
/// one the page cannot encode, or anything in the test that throws (the
/// page's own globals are used), sends it as it was behind [`RAW_MARK`]:
/// every string comes back as the page had it, except that a lone UTF-16
/// surrogate, which UTF-8 cannot hold, comes back as U+FFFD.
fn ascii_safe(expression: &str) -> String {
    format!(
        "(() => {{ const s = ({expression}); \
         if (typeof s !== 'string') return s; \
         try {{ \
         if (!s.startsWith({tag}) && (s.length < {min} || !/[^\\x00-\\x7f]/.test(s))) return s; \
         const b = new TextEncoder().encode(s).toBase64(); \
         if (typeof b === 'string') return {b64} + b; \
         }} catch {{}} \
         return {raw} + s; }})()",
        tag = json!(SAFE_TAG),
        b64 = json!(B64_MARK),
        raw = json!(RAW_MARK),
        min = B64_MIN,
    )
}

/// A value [`ascii_safe`] sent, as the page had it.
fn from_ascii_safe(value: Value) -> Result<Value> {
    match value {
        Value::String(s) if s.starts_with(B64_MARK) => {
            let bytes = base64::engine::general_purpose::STANDARD.decode(&s[B64_MARK.len()..]).context(
                "the page's text came back marked as base64 and is not: has the page replaced \
                 Uint8Array.prototype.toBase64? Read it with `eval` instead",
            )?;
            // TextEncoder writes UTF-8 (a lone surrogate becomes U+FFFD).
            Ok(Value::String(String::from_utf8(bytes).context("the page's text, UTF-8")?))
        }
        Value::String(mut s) if s.starts_with(RAW_MARK) => {
            s.replace_range(..RAW_MARK.len(), "");
            Ok(Value::String(s))
        }
        other => Ok(other),
    }
}

/// The change journal, armed in the top document just before a tree read
/// so that a later text entry can be shown to have changed nothing else
/// the tree shows, and the read need not be taken again (see
/// [`Page::journal_unchanged`]). What can change the tree: the DOM of every
/// document and open shadow root (observed from the read on), events that
/// change no DOM (a popover's toggle, a hash change, media play/pause),
/// and, from just before the entry ([`JOURNAL_PRIME`]), form values and
/// states a script sets and styles that follow an element's state:
/// `:focus`, `:hover`, `:invalid`, `:has()` and the like. Each such rule
/// that sets a property the tree reads (display, visibility, opacity,
/// content, cursor, pointer-events, or a custom property) has its selector
/// kept with what it matched. What can't be watched (a style sheet of
/// another origin, `:host` rules, nested selectors, more than the caps)
/// leaves the journal broken: the page is read again. Arming costs a walk
/// for shadow roots, by `nvRoots`, whose list it leaves fresh: the next
/// click's change watch then walks only what was inserted since. After a
/// delta read (`known`: see [`delta_fn`]) it takes what that read found or
/// checked in the same task just before (the documents and roots, the
/// controls' state, the sheets, what is animated), and walks nothing. The
/// rest is paid only before an entry.
const JOURNAL_ARM: &str = crate::page_js!(concat!(
    r#"(id, known) => {
    const W = window, ROOTS_MAX = 2000, CONTROLS_MAX = 5000, RECORDS_MAX = 5000;
    const old = W.__nvJournal;
    if (old) { try { old.stop(); } catch (_) {} }
    // `recs`, `toggled`, `e2`, `controls0`, `inv0`, `view0` and `anim0`
    // serve a read after an action (see JOURNAL_DELTA); the rest a text entry.
    const j = { id, m: 0, e: 0, e2: 0, broken: '', obs: [], offs: [], typedAttr: [], inputs: [], primed: false, recs: [], over: false, toggled: [] };
    j.unhook = () => false;
    j.stop = () => { for (const o of j.obs) o.disconnect(); for (const off of j.offs) off(); j.unhook(); };
    j.docsOf = () => {
        const out = [];
        const visit = (d) => {
            if (!d || out.includes(d)) return;
            out.push(d);
            for (const f of d.querySelectorAll('iframe, frame')) {
                let fd = null;
                try { fd = f.contentDocument; } catch (_) {}
                if (fd) visit(fd);
            }
        };
        visit(document);
        return out;
    };
"#,
    shadow_roots_js!(),
    r#"
    // Every open shadow root of the documents, nested ones after their
    // host, by a whole walk of each. `capped` when they are too many to
    // watch: `nvRoots` keeps at most ROOTS_MAX a document, so a document
    // with that many may have more.
    j.rootsOf = (docs) => {
        const roots = [];
        for (const d of docs) {
            const list = nvRoots(d, true);
            for (const r of list) roots.push(r);
            if (list.length >= ROOTS_MAX || roots.length > ROOTS_MAX) { roots.capped = true; break; }
        }
        return roots;
    };
    // A scope's sheets, and the sheets they @import (which `styleSheets`
    // leaves out). Imports come first in a sheet: the walk stops at the
    // first rule that is none of @charset, @import or a @layer statement.
    j.sheetsOf = (scope) => {
        const out = [];
        const add = (sh) => {
            if (!sh || out.includes(sh)) return;
            out.push(sh);
            let rules = null;
            try { rules = sh.cssRules; } catch (_) {}
            for (const r of rules || []) {
                if (r.type === 3) add(r.styleSheet);
                else if (r.type !== 2 && r.type !== 0) break;
            }
        };
        for (const sh of [...(scope.styleSheets || []), ...(scope.adoptedStyleSheets || [])]) add(sh);
        return out;
    };
    j.docs = (known && known.docs) || j.docsOf();
    j.roots = (known && known.roots) || j.rootsOf(j.docs);
    if (j.roots.capped) j.broken = 'shadow roots';
    j.scopes = [...j.docs, ...j.roots];
    // Form values and states: a script that sets one changes no DOM, so
    // what the read shows of them is kept here, and an entry is judged
    // against it (null past the cap: no entry is judged).
    j.sig = (c) => {
        let s = c.value + '\u0001' + c.checked + '\u0001' + c.indeterminate + '\u0001' + c.selectedIndex;
        if (c.multiple && c.selectedOptions) for (const o of c.selectedOptions) s += ',' + o.index;
        return s;
    };
    j.formOf = () => {
        const out = [];
        for (const scope of j.scopes) {
            const cs = scope.querySelectorAll('input, textarea, select');
            for (let i = 0; i < cs.length; i++) out.push([cs[i], j.sig(cs[i])]);
            if (out.length > CONTROLS_MAX) return null;
        }
        return out;
    };
    j.controls = (known && known.form) || j.formOf();
    j.controls0 = j.controls;
    // Per sheet: its rule count and whether it is switched off; a sheet a
    // script builds (adopted) can be rewritten whole, so its text too.
    // `sheets`: the scope's, from `sheetsOf`.
    j.sheetCount = (scope, sheets) => {
        const own = new Set(scope.adoptedStyleSheets || []);
        return sheets.map((sh) => {
            let n = -1;
            try { n = sh.cssRules.length; } catch (_) {}
            let text = '';
            if (own.has(sh)) { try { for (const r of sh.cssRules) text += r.cssText; } catch (_) {} }
            return n + (sh.disabled ? 'off' : 'on') + text;
        });
    };
    j.inventoryOf = () => j.scopes.map((scope) => {
        const sheets = j.sheetsOf(scope);
        return [scope, sheets, j.sheetCount(scope, sheets)];
    });
    j.inv0 = (known && known.inv) || j.inventoryOf();
    j.view = () => innerWidth + 'x' + innerHeight + 'x' + devicePixelRatio;
    j.view0 = j.view();
    // Elements whose animation or transition moves what the tree reads.
    const ANIMATED = new Set(['opacity', 'visibility', 'display', 'content', 'cursor', 'pointerEvents', 'textTransform', 'contentVisibility']);
    j.animated = () => {
        const out = [];
        for (const d of j.docs) {
            let list = [];
            try { list = d.getAnimations(); } catch (_) {}
            for (const a of list) {
                const ef = a.effect;
                if (!ef || !ef.target) continue;
                let keys = [];
                try { keys = ef.getKeyframes().flatMap((k) => Object.keys(k)); } catch (_) {}
                if (keys.some((k) => ANIMATED.has(k))) out.push(ef.target);
            }
        }
        return out;
    };
    j.anim0 = (known && known.anim) || j.animated();
    const counted = (r) => {
        if (j.recs.length < RECORDS_MAX) j.recs.push(r); else j.over = true;
        // A framework writing a field's value attribute as it is typed.
        if (r.type === 'attributes' && r.attributeName === 'value' && r.target.tagName === 'INPUT') j.typedAttr.push(r.target);
        else j.m++;
    };
    j.flush = () => { for (const o of j.obs) for (const r of o.takeRecords()) counted(r); };
    for (const scope of j.scopes) {
        const o = new MutationObserver((recs) => { for (const r of recs) counted(r); });
        o.observe(scope, { subtree: true, childList: true, attributes: true, characterData: true });
        j.obs.push(o);
    }
    for (const d of j.docs) {
        const v = d.defaultView;
        if (!v) continue;
        const onEvent = () => { j.e++; j.e2++; };
        const onToggle = (e) => { j.e++; if (j.toggled.length < 64) j.toggled.push(e.target); else j.e2++; };
        const onInput = (e) => { if (j.inputs.length < 64) j.inputs.push(e.target); else j.e++; };
        for (const t of ['hashchange', 'play', 'pause', 'fullscreenchange']) {
            v.addEventListener(t, onEvent, true);
            j.offs.push(() => v.removeEventListener(t, onEvent, true));
        }
        for (const t of ['toggle', 'beforetoggle']) {
            v.addEventListener(t, onToggle, true);
            j.offs.push(() => v.removeEventListener(t, onToggle, true));
        }
        for (const t of ['input', 'change']) {
            v.addEventListener(t, onInput, true);
            j.offs.push(() => v.removeEventListener(t, onInput, true));
        }
    }
    Object.defineProperty(W, '__nvJournal', { value: j, configurable: true, enumerable: false, writable: true });
    return { id, docs: j.docs.length, broken: j.broken };
}"#
));

/// Just before a text entry, what the journal (see [`JOURNAL_ARM`]) needs
/// to judge it by: the state-dependent style rules and what each matches,
/// and every form control's value and state. "" when primed, else why not.
///
/// `rest`: with the arming, in the same evaluation, so the next read can
/// be patched whether an action comes first or not. Its matches and its
/// watch on style rule writes then stand until that read: another
/// action keeps them (what changed since the read is the read's to
/// show), and a text entry is judged from the read only if nothing a
/// rule styles changed in between. No timer takes these hooks off. Not
/// when the style rules it would walk first outnumber twice the page's
/// elements: walking one costs about half what capturing an element does
/// (2.8 us a rule, GitHub's 42,000), so the walk would cost more than the
/// capture it saves; the first action's prime walks them then, as before.
///
/// The walk stops once the state-dependent selectors pass the cap (the
/// prime fails then, whatever comes after), and a sheet it stopped in
/// remembers how many it had, so a later prime in the document fails
/// without walking it again.
///
/// `known`: given with the arming, in the same task. The sheets are then
/// the arming's, and after a delta read (see [`delta_fn`]) the selectors
/// and what they match are that read's, and the watch on style rule writes
/// is the last journal's, left in place where it still is.
const JOURNAL_PRIME: &str = crate::page_js!(
    r#"(id, entry, rest, known) => {
    const W = window, SELECTORS_MAX = 400, MATCHED_MAX = 20000;
    const j = W.__nvJournal;
    if (!j || j.id !== id) return 'gone';
    if (j.broken) return j.broken;
    if (!j.controls) return 'form controls';
    if (j.primed && !rest) {
        // Primed at the read: its matches and watch speak for everything
        // since, the action included.
        if (!entry) return '';
        if (j.watch.hit) return 'changed before the entry';
        for (let i = 0; i < j.tracked.length; i++) {
            const m = j.matches(j.tracked[i][0], j.tracked[i][1]);
            const was = j.matched[i];
            if (!m || m.length !== was.length || m.some((e, k) => e !== was[k])) return 'changed before the entry';
        }
    }
    // What happened before a text entry is the read's to show, not the
    // entry's: the DOM, an event, or a value or state a script set since
    // the read. Before any other action, the records since the read are
    // what the next read is patched from (see JOURNAL_DELTA).
    j.flush();
    if (entry) {
        if (j.m || j.e || j.typedAttr.length || j.inputs.length) return 'changed before the entry';
        const form = j.formOf();
        if (!form || form.length !== j.controls.length || form.some((x, i) => x[0] !== j.controls[i][0] || x[1] !== j.controls[i][1])) {
            return 'changed before the entry';
        }
    }
    const DYN = /:(focus|focus-within|focus-visible|hover|active|checked|indeterminate|invalid|valid|user-invalid|user-valid|placeholder-shown|blank|in-range|out-of-range|autofill|has|defined|popover-open|open|modal|state|target|default|read-write|read-only|enabled|disabled|required|optional|playing|paused|fullscreen|picture-in-picture|empty)\b/;
    // Rules that reach past the changed element's subtree: through a
    // sibling, a child's place among its siblings, or `:has()`. Kept like
    // the state-dependent ones, so a read after an action knows which
    // elements they now style (see JOURNAL_DELTA).
    const REACH = /[+~]|:nth-|:(first|last|only)-(child|of-type)|:empty\b|:has\(/;
    const PROPS = ['display', 'visibility', 'opacity', 'content', 'cursor', 'pointer-events', 'text-transform', 'list-style-type', 'list-style-image', 'content-visibility', '-webkit-text-security'];
    // Pseudo-elements, which querySelectorAll can't match (`:placeholder-shown`
    // is a state, not `::placeholder`: a name ends at neither a letter nor a dash).
    const ELEMENT_PSEUDO = /::(before|after|marker|placeholder|selection|backdrop|file-selector-button|first-line|first-letter|cue|spelling-error|grammar-error|target-text)(?![\w-])|:(before|after|first-line|first-letter)(?![\w-])/g;
    const cache = W.__nvJournalSheets || new WeakMap();
    try { Object.defineProperty(W, '__nvJournalSheets', { value: cache, configurable: true, enumerable: false, writable: true }); } catch (_) {}
    // A sheet's selectors (null: one this can't track), or false when it
    // has more than `room` (it is not walked past that).
    const sheetSelectors = (sheet, room) => {
        let rules;
        try { rules = sheet.cssRules; } catch (_) { return null; }
        if (!rules) return [];
        const hit = cache.get(sheet);
        if (hit && hit.n === rules.length) {
            if (hit.over === undefined) return hit.sel;
            if (hit.over > room) return false;
        }
        const sel = [];
        let bad = false, over = false;
        const walk = (list) => {
            for (const r of list) {
                if (over) return;
                const text = r.selectorText;
                if (text !== undefined && (DYN.test(text) || REACH.test(text))) {
                    const st = r.style;
                    let relevant = PROPS.some((p) => st.getPropertyValue(p));
                    for (let i = 0; !relevant && i < st.length; i++) if (st[i].startsWith('--')) relevant = true;
                    if (relevant) {
                        if (/&|:host|::part|::slotted|:scope/.test(text)) bad = true;
                        else if (sel.push(text.replace(ELEMENT_PSEUDO, '')) > room) over = true;
                    }
                }
                if (r.cssRules && r.cssRules.length) walk(r.cssRules);
            }
        };
        walk(rules);
        if (over) {
            cache.set(sheet, { n: rules.length, over: sel.length });
            return false;
        }
        const out = bad ? null : sel;
        cache.set(sheet, { n: rules.length, sel: out });
        return out;
    };
    j.matches = (scope, sel) => { try { return [...scope.querySelectorAll(sel)]; } catch (_) { return null; } };
    // The state-dependent selectors and what each matches now; why not.
    const select = () => {
        j.tracked = [];
        const sheets = [];
        for (const [scope, list] of j.inventory) for (const sheet of list) sheets.push([scope, sheet]);
        if (rest) {
            let rules = 0;
            for (const [, sheet] of sheets) {
                const hit = cache.get(sheet);
                try { if (!hit || hit.n !== sheet.cssRules.length) rules += sheet.cssRules.length; } catch (_) {}
            }
            // More than twice the page's elements? Counted only as far as
            // that (a count of every element is a walk of the page).
            let need = Math.ceil(rules / 2);
            for (const d of j.docs) {
                if (need <= 0) break;
                const all = d.getElementsByTagName('*');
                need = all.item(need - 1) ? 0 : need - all.length;
            }
            if (need > 0) return 'style rules';
        }
        for (const [scope, sheet] of sheets) {
            const sel = sheetSelectors(sheet, SELECTORS_MAX - j.tracked.length);
            if (sel === null) return 'style sheet';
            if (sel === false) return 'state styles';
            for (const x of sel) j.tracked.push([scope, x]);
            if (j.tracked.length > SELECTORS_MAX) return 'state styles';
        }
        j.matched = [];
        let total = 0;
        for (const [scope, sel] of j.tracked) {
            const m = j.matches(scope, sel);
            if (m === null) return 'selector';
            total += m.length;
            if (total > MATCHED_MAX) return 'state styles';
            j.matched.push(m);
        }
        return '';
    };
    j.inventory = known ? j.inv0 : j.inventoryOf();
    if (known && known.matched) {
        j.tracked = known.tracked;
        j.matched = known.matched;
        if (j.matched.reduce((n, m) => n + m.length, 0) > MATCHED_MAX) return 'state styles';
    } else {
        const why = select();
        if (why) return why;
    }
    // A script that writes a style rule (its declarations, its selector, a
    // media list, a rule inserted into a group) changes no DOM and may
    // change no rule count, and reading every rule's text costs ms per
    // thousand rules: the ways in are watched instead, in every document's
    // realm, from here to the check, which takes them off (as does the
    // next arming, or a timer for an entry that never comes back; primed
    // with the read, until the next read). Not seen: a declaration a
    // script kept from before and writes by property name (`st.display =
    // ...`, which no prototype carries in Chrome), now or while no command
    // runs.
    j.unhook();
    const watchRules = () => {
        // `hit`: one was written. `whole`: the documents are these, and
        // every way in is still ours.
        const w = { hit: false, on: true, hooks: [] };
        const flag = () => { w.hit = true; };
        const ours = (h) => {
            const now = Object.getOwnPropertyDescriptor(h.proto, h.k);
            return !!now && now.value === h.w.value && now.get === h.w.get && now.set === h.w.set;
        };
        const wrap = (proto, k, when) => {
            const d = proto && Object.getOwnPropertyDescriptor(proto, k);
            if (!d || !d.configurable) return;
            const w1 = { ...d };
            if (typeof d.value === 'function') {
                const f = d.value;
                w1.value = { [k](...a) { if (!when || when(this)) flag(); return f.apply(this, a); } }[k];
            } else {
                if (d.get) { const g = d.get; w1.get = function () { if (!when || when(this)) flag(); return g.call(this); }; }
                if (d.set) { const st = d.set; w1.set = function (v) { if (!when || when(this)) flag(); return st.call(this, v); }; }
            }
            Object.defineProperty(proto, k, w1);
            w.hooks.push({ proto, k, d, w: w1 });
        };
        const ofRule = (st) => !!st.parentRule;
        const docs = j.docs;
        for (const d of docs) {
            const v = d.defaultView;
            if (!v) continue;
            for (const C of [v.CSSStyleRule, v.CSSNestedDeclarations, v.CSSKeyframeRule]) {
                if (C) for (const k of ['style', 'styleMap', 'selectorText']) wrap(C.prototype, k);
            }
            if (v.CSSStyleDeclaration) {
                const P = v.CSSStyleDeclaration.prototype;
                wrap(P, 'setProperty', ofRule); wrap(P, 'removeProperty', ofRule); wrap(P, 'cssText', ofRule);
            }
            if (v.MediaList) for (const k of ['mediaText', 'appendMedium', 'deleteMedium']) wrap(v.MediaList.prototype, k);
            if (v.CSSGroupingRule) for (const k of ['insertRule', 'deleteRule']) wrap(v.CSSGroupingRule.prototype, k);
            if (v.CSSStyleSheet) for (const k of ['insertRule', 'deleteRule', 'addRule', 'removeRule', 'replace', 'replaceSync']) wrap(v.CSSStyleSheet.prototype, k);
        }
        w.whole = (now) => w.on && now.length === docs.length && now.every((d, i) => d === docs[i]) && w.hooks.every(ours);
        // Put back only while ours is in place: a script that put its own
        // there meanwhile keeps it.
        w.off = () => {
            w.on = false;
            for (const h of w.hooks.splice(0)) { try { if (ours(h)) Object.defineProperty(h.proto, h.k, h.d); } catch (_) {} }
        };
        return w;
    };
    // The last journal's, still in place: kept, from here on this one's
    // (nothing ran since it was handed over but this task's own reads).
    let watch = known && known.watch;
    if (watch && watch.whole(j.docs)) {
        known.watch = null;
        watch.hit = false;
    } else {
        if (watch) { watch.off(); known.watch = null; }
        watch = watchRules();
    }
    j.watch = watch;
    j.unhook = () => { watch.off(); return watch.hit; };
    if (!rest) setTimeout(() => { if (watch.on && j.watch === watch) { watch.off(); watch.hit = true; } }, 10000);
    j.primed = true;
    return '';
}"#
);

/// What changed since the journal (see [`JOURNAL_ARM`]) was armed with a
/// tree read, for patching that read's snapshot instead of capturing the
/// page again (see [`Page::read_delta`]). Run just before the next
/// arming, in the same task, so nothing happens in between. The journal
/// must have been primed before the action (see [`JOURNAL_PRIME`]), which
/// keeps the state-dependent style rules' matches and watches style rule
/// writes. Returns why not as a string, or `{ ops, n }`: `ops` are
/// `{ k: 'r', f }` (a node and its subtree, read again as facts `f`) and
/// `{ k: 'c', ch, gone }` (a node's children are now `ch`: `{ f }` for a
/// new one, `{ f, own }` for whitespace text of the read's read again in
/// its place, its neighbour having changed, and a run length for the
/// read's own, kept in order; `gone` are the ones taken away), `n` the
/// facts in all and `ps` the places of the nodes with pseudo-elements. The
/// nodes themselves are left in `window.__nvDeltaNodes`
/// for their ids ([`DELTA_NODES`]): one per fact, in the ops' order, with
/// the parent of a `c` op before its children's; then the ones taken away,
/// which `gone` names by their place there. The list holds no node twice:
/// a second mention would come back without its id.
///
/// Which subtrees: the target of each attribute change, each changed text
/// node, each parent whose children changed (its whole subtree when small;
/// a numbered list whole, its markers count its items), each control whose
/// value or state a script set, each element a state-dependent rule or one
/// reaching past its subtree (a sibling, a child's place, `:has()`) now
/// matches or no longer does, each popover or `<details>` that toggled, and
/// each element animated in what the tree reads (a listener added or taken
/// off is told apart by [`Page::read_delta`]). Why not: a container query
/// or a first letter or line in any sheet, a new style sheet, a style rule
/// a script wrote, a new or gone frame or shadow root, a changed viewport,
/// a change inside `<head>`, a shadow tree or a frame, content under
/// `content-visibility: auto`, or more than `max` nodes to read. Content a
/// display lock skips (a closed `<details>`) is listed without a box and
/// its style is never read: reading it would lay it out, and the next
/// capture would show it. A capture drops the boxes Chrome keeps for such
/// content by the same rule ([`Snap::from_value`]), so the two agree.
///
/// Not seen, as a capture would: a box outside the subtrees read that
/// grows from nothing or shrinks to it with no DOM change (an image that
/// finishes loading; only whether a box has an area is read, for the
/// clickable elements), and whitespace text whose neighbour's style, not
/// its DOM, changed (whether it has a box follows what comes before it).
///
/// The facts per node, in preorder (`p` its parent's place, -1 for the
/// root): type `t`, name `n`, value `v`, laid out `l`, layout text `lt`,
/// the six styles `s` (a text node has its parent's), box `b`, clickable
/// `c` (by Chrome's rules but listeners, which `getEventListeners` gives;
/// the attributes come with the ids, see [`given_attributes`]), form
/// state `iv`/`tv`/`ck`/`sel`, and pseudo-elements `ps` (before, after,
/// marker: each `{ pt, s, lt }`). Anything this can't state as the
/// snapshot would (generated content from counters, a marker other than
/// disc, circle, square, decimal or a disclosure triangle, a text
/// transform but upper or lower case, text security, a frame, a slot, a
/// shadow root) is why not.
const JOURNAL_DELTA: &str = crate::page_js!(
    r#"(id, max, known) => {
    const j = window.__nvJournal;
    if (!j || j.id !== id) return 'gone';
    if (j.broken) return j.broken;
    let cssom;
    if (j.primed && known) {
        // Left in place for the next journal, which takes it over at the
        // end of this task (see delta_fn).
        cssom = j.watch.hit;
        known.watch = j.watch;
        j.watch = null;
        j.unhook = () => false;
        j.primed = false;
    } else if (j.primed) { cssom = j.unhook(); j.primed = false; }
    else if (j.used) cssom = j.used.cssom || j.unhook();
    else return 'not primed';
    j.used = null;
    if (cssom) return 'style rule';
    if (!j.controls0 || !j.tracked) return 'form controls';
    j.flush();
    if (j.over) return 'records';
    if (j.e2) return 'event';
    // The arming after this read, in the same task, takes what is found or
    // checked here (see delta_fn).
    const docs = j.docsOf();
    if (known) known.docs = docs;
    if (docs.length !== j.docs.length || docs.some((d, i) => d !== j.docs[i])) return 'frames';
    const roots = j.rootsOf(docs);
    if (known) known.roots = roots;
    if (roots.capped || roots.length !== j.roots.length) return 'shadow roots';
    for (const [scope, sheets, counts] of j.inv0) {
        const now = j.sheetsOf(scope);
        if (now.length !== sheets.length || now.some((sh, i) => sh !== sheets[i])) return 'style sheet';
        const n = j.sheetCount(scope, now);
        if (n.some((c, i) => c !== counts[i])) return 'style sheet';
    }
    // The same scopes, in the same order, with the same sheets: the next
    // journal's are this one's.
    const same = roots.every((r, i) => r === j.roots[i]);
    if (known && same) known.inv = j.inv0;
    if (j.view() !== j.view0) return 'viewport';
    // Container queries follow a box's size, which no record shows.
    const W = window;
    const PROPS = ['display', 'visibility', 'opacity', 'content', 'cursor', 'pointer-events', 'text-transform', 'list-style-type', 'list-style-image', 'content-visibility', '-webkit-text-security', 'white-space'];
    const shapes = W.__nvDeltaShapes || new WeakMap();
    try { Object.defineProperty(W, '__nvDeltaShapes', { value: shapes, configurable: true, enumerable: false, writable: true }); } catch (_) {}
    const shapeOf = (sheet) => {
        let rules;
        try { rules = sheet.cssRules; } catch (_) { return null; }
        if (!rules) return { container: false, letter: false, generated: false };
        const hit = shapes.get(sheet);
        if (hit && hit.n === rules.length) return hit.v;
        const v = { container: false, letter: false, generated: false };
        const walk = (list, inContainer) => {
            for (const r of list) {
                const text = r.selectorText;
                if (text !== undefined) {
                    // A first letter or line is a layout object of its own.
                    if (/:first-(letter|line)/.test(text)) v.letter = true;
                    if (/:(before|after)\b/.test(text)) v.generated = true;
                }
                if (inContainer && r.style) {
                    const st = r.style;
                    let relevant = PROPS.some((p) => st.getPropertyValue(p));
                    for (let i = 0; !relevant && i < st.length; i++) if (st[i].startsWith('--')) relevant = true;
                    if (relevant) v.container = true;
                }
                if (r.cssRules && r.cssRules.length) walk(r.cssRules, inContainer || r.type === 17 || (r.constructor && r.constructor.name === 'CSSContainerRule'));
            }
        };
        walk(rules, false);
        shapes.set(sheet, { n: rules.length, v });
        return v;
    };
    // Generated content is looked for only where a sheet could set it
    // (and in <q>, whose quotes are the browser's own).
    let anyGenerated = false;
    for (const [, sheets] of j.inv0) {
        for (const sheet of sheets) {
            const v = shapeOf(sheet);
            if (!v) return 'style sheet';
            if (v.container) return 'container';
            if (v.letter) return 'first letter';
            anyGenerated = anyGenerated || v.generated;
        }
    }
    const WS = /^[\t\n\v\f\r \u1680\u2000-\u200a\u2028\u2029\u205f\u3000]*$/;
    const holds = (n, sel) => n.nodeType === 1 && (n.matches(sel) || !!n.querySelector(sel));
    const styling = (n) => holds(n, 'style, link');
    // Whether a form control came, went or moved.
    let controls = false;
    const control = (n) => { controls = controls || holds(n, 'input, textarea, select'); };
    const rep = new Set(), kids = new Set(), added = new Set(), lost = new Map(), touched = new Set();
    for (const r of j.recs) {
        const t = r.target;
        if (t.nodeType !== 9 && t.ownerDocument !== document) return 'frame';
        if (r.type === 'childList') {
            for (const a of r.addedNodes) { added.add(a); if (styling(a)) return 'style sheet'; control(a); }
            for (const a of r.removedNodes) {
                if (styling(a)) return 'style sheet';
                control(a);
                if (!lost.has(t)) lost.set(t, new Set());
                lost.get(t).add(a);
            }
            if (r.nextSibling) touched.add(r.nextSibling);
            kids.add(t);
        } else if (r.type === 'attributes') {
            if (t.tagName === 'STYLE' || t.tagName === 'LINK') return 'style sheet';
            rep.add(t);
        } else {
            const p = t.parentNode;
            if (p && p.nodeName === 'STYLE') return 'style sheet';
            rep.add(WS.test(t.data) || !p ? p : t);
        }
    }
    const form = [], matched = [];
    for (const [c, sig] of j.controls0) {
        const now = j.sig(c);
        if (now !== sig) rep.add(c);
        form.push([c, now]);
    }
    if (known && same && !controls && form.every(([c]) => c.isConnected)) known.form = form;
    for (let i = 0; i < j.tracked.length; i++) {
        const m = j.matches(j.tracked[i][0], j.tracked[i][1]);
        if (!m) return 'selector';
        matched.push(m);
        const was = new Set(j.matched[i]), now = new Set(m);
        for (const e of m) if (!was.has(e)) rep.add(e);
        for (const e of j.matched[i]) if (!now.has(e)) rep.add(e);
    }
    if (known && same) { known.tracked = j.tracked; known.matched = matched; }
    for (const t of j.toggled) rep.add(t);
    for (const t of j.anim0) rep.add(t);
    const animated = j.animated();
    if (known) known.anim = animated;
    for (const t of animated) rep.add(t);
    const head = document.head;
    const placed = (n) => {
        if (n.nodeType === 9 || n.nodeType === 11) return 'document';
        if (n.getRootNode() !== document) return 'shadow';
        if (head && head.contains(n)) return 'head';
        return '';
    };
    // A list's markers count its items: a change to one renumbers the rest.
    const widen = (n) => {
        const p = n.parentElement;
        return p && p.tagName === 'OL' ? p : n;
    };
    const all = new Set();
    for (const n0 of rep) {
        if (!n0 || !n0.isConnected) continue;
        const n = widen(n0);
        const why = placed(n);
        if (why) return why;
        all.add(n);
    }
    const parents = [];
    for (const p0 of kids) {
        if (!p0.isConnected) continue;
        const why = placed(p0);
        if (why) return why;
        const p = widen(p0);
        if (p !== p0 || p.tagName === 'OL' || p.getElementsByTagName('*').length <= 200) all.add(p);
        else parents.push(p);
    }
    const isNew = (n) => added.has(n) && n.isConnected;
    const under = (n, set) => { for (let a = n.parentNode; a; a = a.parentNode) if (set.has(a)) return true; return false; };
    const inNew = (n) => { for (let a = n; a; a = a.parentNode) if (isNew(a)) return true; return false; };
    const reps = [...all].filter((n) => !inNew(n) && !under(n, all));
    const repSet = new Set(reps);
    const lists = parents.filter((p) => !inNew(p) && !under(p, repSet) && !repSet.has(p));
    // The facts.
    const STY = ['cursor', 'pointer-events', 'opacity', 'visibility', 'display', 'content'];
    const styleOf = (cs) => STY.map((p) => cs.getPropertyValue(p));
    const REPLACED = new Set(['INPUT', 'IMG', 'SELECT', 'TEXTAREA', 'VIDEO', 'AUDIO', 'CANVAS', 'IFRAME', 'OBJECT', 'EMBED', 'FRAME', 'METER', 'PROGRESS', 'HR', 'BR', 'WBR']);
    const FRAMED = new Set(['IFRAME', 'FRAME', 'OBJECT', 'EMBED', 'PORTAL', 'FENCEDFRAME', 'SLOT']);
    const csOf = new Map(), box = new Map(), wsLaid = new Map();
    // Content a display lock skips (a closed <details>' body,
    // `content-visibility: hidden`, `hidden=until-found`) has no box in a
    // snapshot, and reading its style or box from script lays it out:
    // the next snapshot would show it. Told from the parent's style only.
    const skips = (p, child) => {
        const c = getComputedStyle(p);
        if (c.contentVisibility === 'auto') return null;
        if (c.contentVisibility === 'hidden') return true;
        if (p.tagName === 'DETAILS' && !p.open) return !(child.nodeType === 1 && child.tagName === 'SUMMARY' && p.querySelector(':scope > summary') === child);
        return false;
    };
    const skippedAt = (n) => {
        const up = [];
        for (let a = n.parentElement; a; a = a.parentElement) up.push(a);
        up.reverse();
        for (let i = 0; i < up.length; i++) {
            const v = skips(up[i], up[i + 1] || n);
            if (v === null) return null;
            if (v) return true;
            if (getComputedStyle(up[i]).display === 'none') return false;
        }
        return false;
    };
    const cs = (el) => { let c = csOf.get(el); if (!c) { c = getComputedStyle(el); csOf.set(el, c); } return c; };
    const elLayout = (el) => {
        let v = box.get(el);
        if (v !== undefined) return v;
        const c = cs(el);
        v = c.display !== 'none' && c.display !== 'contents'
            && (el.tagName === 'WBR' ? !!layoutParent(el) : el.checkVisibility() && el.getClientRects().length > 0);
        box.set(el, v);
        return v;
    };
    const layoutParent = (n) => {
        for (let p = n.parentElement; p; p = p.parentElement) {
            if (elLayout(p)) return p;
            if (cs(p).display !== 'contents') return null;
        }
        return null;
    };
    const preserves = (c) => /pre|break-spaces/.test(c.whiteSpace) || /preserve|break-spaces/.test(c.whiteSpaceCollapse || '');
    const inlineLevel = (c) => c.display.startsWith('inline') || c.display === 'ruby';
    // The in-flow box before `n` among its siblings, through
    // `display: contents` parents: a text node, an element, or null.
    const before = (n) => {
        for (let at = n; at; at = at.parentNode) {
            for (let s = at.previousSibling; s; s = s.previousSibling) {
                if (s.nodeType === 3) { if (textLayout(s)) return s; continue; }
                if (s.nodeType !== 1) continue;
                const c = cs(s);
                if (c.display === 'contents') { const last = lastIn(s); if (last) return last; continue; }
                if (!elLayout(s) || c.position === 'absolute' || c.position === 'fixed') continue;
                return s;
            }
            const p = at.parentNode;
            if (!p || p.nodeType !== 1 || cs(p).display !== 'contents') return null;
        }
        return null;
    };
    const lastIn = (el) => {
        for (let s = el.lastChild; s; s = s.previousSibling) {
            if (s.nodeType === 3) { if (textLayout(s)) return s; continue; }
            if (s.nodeType !== 1) continue;
            const c = cs(s);
            if (c.display === 'contents') { const last = lastIn(s); if (last) return last; continue; }
            if (elLayout(s) && c.position !== 'absolute' && c.position !== 'fixed') return s;
        }
        return null;
    };
    const textLayout = (t) => {
        let v = wsLaid.get(t);
        if (v !== undefined) return v;
        v = textLaid(t);
        wsLaid.set(t, v);
        return v;
    };
    const textLaid = (t) => {
        const p = t.parentElement;
        if (!p || !t.data.length) return false;
        const lp = layoutParent(t);
        if (!lp || REPLACED.has(lp.tagName) || p.closest('option, optgroup')) return false;
        if (cs(p).contentVisibility === 'hidden' || (p.tagName === 'DETAILS' && !p.open)) return false;
        if (p !== lp && !p.checkVisibility() && cs(p).display !== 'contents') return false;
        if (!WS.test(t.data)) return true;
        const pd = cs(lp).display;
        if (/table|flex|grid/.test(pd) && !/table-cell|table-caption/.test(pd)) return false;
        if (preserves(cs(p))) return true;
        const b = before(t);
        if (!b) return inlineLevel(cs(lp));
        if (b.nodeType === 3) return !/[ \t\n\r\f]$/.test(b.data);
        if (b.tagName === 'BR') return false;
        const bc = cs(b);
        return inlineLevel(bc) && bc.float === 'none';
    };
    const clickable = (n) => {
        if (n.nodeType === 3) return !!(n.parentElement && n.parentElement.isContentEditable);
        if (n.nodeType !== 1) return false;
        if (n.isContentEditable) return true;
        if ((n.localName === 'a' || n.localName === 'area') && (n.hasAttribute('href') || n.hasAttributeNS('http://www.w3.org/1999/xlink', 'href'))) return true;
        if (n.tagName === 'INPUT') return !n.matches(':disabled');
        if (n.tagName === 'LABEL') return !!(n.control && n.control !== n && clickable(n.control));
        const d = n.parentElement;
        return n.tagName === 'SUMMARY' && !!d && d.tagName === 'DETAILS' && d.querySelector(':scope > summary') === n;
    };
    const rect = (r) => [r.left + scrollX, r.top + scrollY, r.width, r.height];
    const marker = (li, pc) => {
        if (pc.content !== 'normal') return null;
        const t = pc.listStyleType;
        const glyphs = { disc: '\u2022 ', circle: '\u25e6 ', square: '\u25a0 ', 'disclosure-closed': '\u25b8 ', 'disclosure-open': '\u25be ' };
        if (glyphs[t]) return glyphs[t];
        if (t !== 'decimal') return null;
        const list = li.parentElement;
        const items = list ? [...list.children].filter((e) => cs(e).display === 'list-item') : [li];
        const ol = list && list.tagName === 'OL' ? list : null;
        const rev = !!(ol && ol.reversed);
        let v = ol && ol.hasAttribute('start') ? ol.start : (rev ? items.length : 1);
        for (const e of items) {
            if (e.tagName === 'LI' && e.hasAttribute('value') && !isNaN(parseInt(e.getAttribute('value')))) v = parseInt(e.getAttribute('value'));
            if (e === li) return v + '. ';
            v += rev ? -1 : 1;
        }
        return null;
    };
    // Generated content made of quoted strings only (before any "/ alt").
    const generated = (c) => {
        let out = '', i = 0;
        while (i < c.length) {
            if (c[i] === ' ') { i++; continue; }
            if (c[i] === '/') return out;
            if (c[i] !== '"') return null;
            let k = i + 1;
            while (k < c.length && c[k] !== '"') { if (c[k] === '\\') k++; out += c[k]; k++; }
            if (k >= c.length) return null;
            i = k + 1;
        }
        return out;
    };
    let total = 0, why = '';
    const nodes = [], pseudos = [];
    const facts = (root) => {
        const list = [];
        const top = skippedAt(root);
        if (top === null) { why = 'content visibility'; return null; }
        const stack = [[root, -1, top]];
        while (stack.length) {
            const [n, p, skipped] = stack.pop();
            if (++total > max) { why = 'large'; return null; }
            const f = { t: n.nodeType, n: n.nodeName, p };
            if (skipped) {
                // As the snapshot has it: no box, no style.
                if (n.nodeType === 1 && (FRAMED.has(n.tagName) || n.shadowRoot)) { why = 'frame or shadow root'; return null; }
                if (n.nodeType === 3 || n.nodeType === 8) f.v = n.data;
                if (n.nodeType === 1) {
                    if (n.closest('[contenteditable]:not([contenteditable=false])')) { why = 'editable'; return null; }
                    f.c = (n.localName === 'a' || n.localName === 'area') ? n.hasAttribute('href') : n.tagName === 'INPUT' ? !n.matches(':disabled') : false;
                    if (n.tagName === 'INPUT') { if (n.value !== '') f.iv = n.value; if (n.checked) f.ck = 1; }
                    if (n.tagName === 'TEXTAREA' && n.value !== '') f.tv = n.value;
                    if (n.tagName === 'OPTION' && n.selected) f.sel = 1;
                }
                const at = list.length;
                list.push(f);
                nodes.push(n);
                if (n.nodeName !== 'TEMPLATE') {
                    const ks = n.childNodes;
                    for (let i = ks.length - 1; i >= 0; i--) stack.push([ks[i], at, true]);
                }
                continue;
            }
            if (n.nodeType === 1) {
                if (FRAMED.has(n.tagName) || n.shadowRoot) { why = 'frame or shadow root'; return null; }
                if (n.tagName === 'SELECT' && cs(n).appearance === 'base-select') { why = 'customizable select'; return null; }
                f.l = elLayout(n);
                if (f.l) { f.s = styleOf(cs(n)); f.b = rect(n.getBoundingClientRect()); }
                f.c = clickable(n);
                if (n.tagName === 'INPUT') { if (n.value !== '') f.iv = n.value; if (n.checked) f.ck = 1; }
                if (n.tagName === 'TEXTAREA' && n.value !== '') f.tv = n.value;
                if (n.tagName === 'OPTION' && n.selected) f.sel = 1;
                if (f.l) {
                    const ps = [];
                    for (const pt of ['before', 'after', 'marker']) {
                        if (pt !== 'marker' && !anyGenerated && n.tagName !== 'Q') continue;
                        if (pt === 'marker' && cs(n).display !== 'list-item') continue;
                        const pc = getComputedStyle(n, '::' + pt);
                        if (pt === 'marker') {
                            if (cs(n).display !== 'list-item' || (pc.listStyleType === 'none' && cs(n).listStyleImage === 'none' && pc.content === 'normal')) continue;
                        } else if (pc.content === 'none' || pc.content === 'normal' || pc.display === 'none') continue;
                        const lt = pt === 'marker' ? marker(n, pc) : generated(pc.content);
                        if (lt === null) { why = 'generated content'; return null; }
                        ps.push({ pt, s: styleOf(pc), lt });
                    }
                    // A modal dialog's or an open popover's backdrop, in the top layer.
                    if (n.matches(':modal, :popover-open')) ps.push({ pt: 'backdrop', s: styleOf(getComputedStyle(n, '::backdrop')), lt: null });
                    if (ps.length) { f.ps = ps; pseudos.push(nodes.length); }
                }
            } else if (n.nodeType === 3) {
                f.v = n.data;
                f.l = textLayout(n);
                const pe = n.parentElement;
                if (f.l) {
                    const pc = cs(pe);
                    const tt = pc.textTransform;
                    if (!/^(none|uppercase|lowercase)$/.test(tt) || (pc.webkitTextSecurity && pc.webkitTextSecurity !== 'none')) { why = 'text transform'; return null; }
                    const lang = (pe.closest('[lang]') || {}).lang || undefined;
                    f.lt = tt === 'uppercase' ? n.data.toLocaleUpperCase(lang) : tt === 'lowercase' ? n.data.toLocaleLowerCase(lang) : n.data;
                    f.s = styleOf(pc);
                    const r = document.createRange();
                    r.selectNodeContents(n);
                    f.b = rect(r.getBoundingClientRect());
                }
                f.c = clickable(n);
            } else if (n.nodeType === 8) {
                f.v = n.data;
            }
            const at = list.length;
            list.push(f);
            nodes.push(n);
            if (n.nodeName !== 'TEMPLATE') {
                const ks = n.childNodes;
                for (let i = ks.length - 1; i >= 0; i--) {
                    const k = ks[i];
                    let sk = false;
                    if (n.nodeType === 1) {
                        sk = skips(n, k);
                        if (sk === null) { why = 'content visibility'; return null; }
                    }
                    stack.push([k, at, sk]);
                }
            }
        }
        return list;
    };
    // What reading would cost, counted cheaply first (elements and about
    // as many text nodes): a change past `max` is captured whole without
    // reading any of it.
    let guess = 0;
    for (const r of reps) guess += r.nodeType === 1 ? 2 * r.getElementsByTagName('*').length + 1 : 1;
    for (const p of lists) for (const c of p.childNodes) if (added.has(c)) guess += c.nodeType === 1 ? 2 * c.getElementsByTagName('*').length + 1 : 1;
    if (guess > max) return 'large';
    const ops = [];
    for (const r of reps) {
        const f = facts(r);
        if (!f) return why;
        ops.push({ k: 'r', f });
    }
    // A parent's children: new ones read; the rest are the read's own, less
    // the ones taken away, in order: given as run lengths.
    const taken = [];
    for (const p of lists) {
        if (p.shadowRoot) return 'shadow root';
        nodes.push(p);
        const ch = [];
        let run = 0;
        for (const c of p.childNodes) {
            const fresh = added.has(c);
            // Whether whitespace has a box follows what comes before it.
            if (!fresh && !(c.nodeType === 3 && WS.test(c.data) && (touched.has(c) || (c.previousSibling && added.has(c.previousSibling))))) {
                run++;
                continue;
            }
            if (run) { ch.push(run); run = 0; }
            const f = facts(c);
            if (!f) return why;
            ch.push(fresh ? { f } : { f, own: 1 });
        }
        if (run) ch.push(run);
        const op = { k: 'c', ch };
        ops.push(op);
        if (lost.has(p)) taken.push([op, lost.get(p)]);
    }
    if (taken.length) {
        // One taken from here may have been read there.
        const at = new Map(nodes.map((n, i) => [n, i]));
        for (const [op, list] of taken) {
            op.gone = [...list].map((n) => {
                if (!at.has(n)) at.set(n, nodes.push(n) - 1);
                return at.get(n);
            });
        }
    }
    Object.defineProperty(W, '__nvDeltaNodes', { value: nodes, configurable: true, enumerable: false, writable: true });
    return { ops, n: total, ps: pseudos };
}"#
);

/// Asks the journal (see [`JOURNAL_ARM`]) whether anything the tree shows
/// changed since it was armed, other than what the entry itself did: with
/// `typed`, that text entered into the focused text field ("" for nothing
/// else, else what did, or "gone"); with `typed` null, a state entry
/// (check, select), whose own change is the checked state or the chosen
/// option of the controls it moved: `{ changes }`, one per control, the
/// controls themselves left in `changed` for their node ids ("" when it
/// moved none).
const JOURNAL_CHECK: &str = crate::page_js!(
    r#"(id, typed) => {
    const j = window.__nvJournal;
    if (!j || j.id !== id) return 'gone';
    if (j.broken) return j.broken;
    const cssom = j.unhook();
    if (!j.primed) return 'not primed';
    j.primed = false;
    // A read follows a check that can't answer: it is patched from the
    // records (see JOURNAL_DELTA), and the style rules seen written count.
    j.used = { cssom };
    j.flush();
    if (j.m) return 'dom';
    if (cssom) return 'style rule';
    if (j.e) return 'event';
    // An element named by its content shows what a control in it holds too.
    const NAMED = 'td, th, button, a[href], summary, option, h1, h2, h3, h4, h5, h6, '
        + ['button', 'cell', 'gridcell', 'link', 'heading', 'option', 'tab', 'menuitem', 'menuitemcheckbox', 'menuitemradio',
            'treeitem', 'checkbox', 'radio', 'switch', 'columnheader', 'rowheader', 'tooltip', 'row', 'term']
            .map((r) => `[role="${r}"]`).join(', ');
    const named = (t) => {
        for (let e = t; e; e = e.getRootNode().host) {
            if (e.parentElement && e.parentElement.closest(NAMED)) return true;
        }
        return false;
    };
    const own = new Set();
    const changes = [];
    if (typed === null) {
        const sq = (s) => String(s).split(/\s+/).filter(Boolean).join(' ');
        const label = (o) => (o ? sq(o.getAttribute('label') || '') || sq(o.textContent) : null);
        // A select's choice is part of a name wherever its text is: a label
        // that names another control, an element that names another by
        // its id (aria-labelledby).
        const quoted = (t) => {
            const l = t.closest('label');
            if (l && l.control !== t) return true;
            for (const scope of j.scopes) {
                for (const e of scope.querySelectorAll('[aria-labelledby], [aria-describedby]')) {
                    const ids = ((e.getAttribute('aria-labelledby') || '') + ' ' + (e.getAttribute('aria-describedby') || '')).split(/\s+/);
                    for (const x of ids) {
                        const r = x && e.getRootNode().getElementById && e.getRootNode().getElementById(x);
                        if (r && r.contains(t)) return true;
                    }
                }
            }
            return false;
        };
        const moved = j.controls.filter((x) => j.sig(x[0]) !== x[1]);
        if (moved.length > 8) return 'form state';
        for (const [c, before] of moved) {
            const type = c.tagName === 'INPUT' ? (c.getAttribute('type') || 'text').toLowerCase() : '';
            if (type === 'checkbox' || type === 'radio') {
                // A required radio group shows as invalid until one is checked.
                if (type === 'radio') {
                    const scope = c.form || c.getRootNode();
                    for (const r of scope.querySelectorAll('input[type=radio]')) if (r.name === c.name && r.required) return 'radio group';
                }
                changes.push({ checked: !!c.checked });
            } else if (c.tagName === 'SELECT' && !c.multiple && !(c.size > 1)) {
                const was = Number(before.split('\u0001')[3]);
                if (was < 0 || c.selectedIndex < 0 || named(c) || quoted(c)) return 'named';
                changes.push({ value: label(c.options[c.selectedIndex]), was: label(c.options[was]) });
            } else {
                return 'form state';
            }
            own.add(c);
        }
    } else {
        let t = document.activeElement;
        for (;;) {
            let n = t && t.shadowRoot && t.shadowRoot.activeElement;
            if (!n && t && (t.tagName === 'IFRAME' || t.tagName === 'FRAME')) { try { n = t.contentDocument && t.contentDocument.activeElement; } catch (_) { n = null; } }
            if (!n) break;
            t = n;
        }
        const type = t && t.tagName === 'INPUT' ? (t.getAttribute('type') || 'text').toLowerCase() : '';
        const text = t && (t.tagName === 'TEXTAREA' || ['text', 'search', 'email', 'url', 'tel'].includes(type));
        if (!text || !String(t.value).includes(typed)) return 'target';
        // The diff leaves out a field that shows the typed text and did not
        // before; one that showed it already is reported as changed.
        const mine = j.controls.find((x) => x[0] === t);
        if (!mine) return 'target';
        const before = mine[1].slice(0, mine[1].indexOf('\u0001'));
        if (before !== String(t.value) && before.includes(typed)) return 'target';
        if (named(t)) return 'named';
        own.add(t);
    }
    if (j.typedAttr.some((x) => !own.has(x)) || j.inputs.some((x) => !own.has(x))) return 'event';
    const docs = j.docsOf();
    if (docs.length !== j.docs.length || docs.some((d, i) => d !== j.docs[i])) return 'frames';
    const roots = j.rootsOf(docs);
    if (roots.capped || roots.length !== j.roots.length) return 'shadow roots';
    for (const [scope, sheets, counts] of j.inventory) {
        const now = j.sheetsOf(scope);
        if (now.length !== sheets.length || now.some((sh, i) => sh !== sheets[i])) return 'style sheet';
        const n = j.sheetCount(scope, now);
        if (n.some((c, i) => c !== counts[i])) return 'style sheet';
    }
    for (let i = 0; i < j.tracked.length; i++) {
        const m = j.matches(j.tracked[i][0], j.tracked[i][1]);
        const was = j.matched[i];
        if (!m || m.length !== was.length || m.some((e, k) => e !== was[k])) return 'state style';
    }
    for (const [c, s] of j.controls) if (!own.has(c) && j.sig(c) !== s) return 'form state';
    // The entry is the read's now: the next one is judged from here.
    j.used = null;
    j.inputs = [];
    j.typedAttr = [];
    j.controls = j.formOf();
    if (!changes.length) return '';
    j.changed = [...own];
    return { changes };
}"#
);

/// A script sent to a document that a navigation then replaced gets this
/// long after the new document commits to answer (see `Page::send`).
const ABANDON_AFTER_COMMIT: Duration = Duration::from_secs(1);

/// How long after the last key's answer the page's word that all of them came
/// may take. It is there by then, unless one was lost: the page is asked.
const ALL_CAME: Duration = Duration::from_millis(5);

/// How long a command waits on a tab whose last command went unanswered
/// for its whole timeout (a script holding the page's thread, a hung
/// renderer): the rest of the op, its clean-up and the next op fail in
/// seconds instead of each waiting the full timeout again (three in a row
/// made one click take 105 s on a loaded macOS runner). The first command
/// that is answered lifts it.
pub(crate) const STALLED_WAIT: Duration = Duration::from_secs(3);

/// Chrome holds back what a page is asked while the next one is awaited. A
/// click's own quick looks at the page it left end after this long then: the
/// site is slow, and the wait for the new page is another step's.
const HELD_BACK: Duration = Duration::from_secs(1);

/// What a command fails with that would be held back so, after a whole wait
/// for the next page was in vain.
pub(crate) const NOT_ANSWERED: &str = "the site this tab goes to has not answered";

/// Whether the page itself answers `method`, not the browser: a page that
/// can't answer keeps such a command waiting.
fn asks_the_page(method: &str) -> bool {
    matches!(
        method,
        "Runtime.evaluate"
            | "Runtime.callFunctionOn"
            | "Memory.getDOMCounters"
            | "Page.getFrameTree"
            | "Page.getLayoutMetrics"
            | "Page.createIsolatedWorld"
    ) || method.starts_with("Accessibility.")
        || method.starts_with("CSS.")
        || method.starts_with("DOM")
}

/// The browser says what it knows itself (see [`Page::shown`]) within a
/// millisecond or so, unless it hangs too.
const KNOWN_BY: Duration = Duration::from_secs(1);

/// How long [`Page::aside`] waits.
const ASIDE: Duration = Duration::from_secs(1);

thread_local! {
    /// When the op under way has to be over, whatever its own limits are
    /// (see [`crate::protocol::Driver::run_op_until`]). An op runs on the
    /// thread that called it. So this holds for every tab it asks, one that
    /// opens meanwhile too, and for no other session of the same browser.
    pub(crate) static UNTIL: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
    /// When the op under way began, for one with a limit of its own.
    pub(crate) static BEGAN: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
}

/// `limit`, or what the op under way has left if that is less.
pub(crate) fn within(limit: Duration) -> Duration {
    // Not zero, which some calls take for no limit.
    let left = |until: Instant| until.saturating_duration_since(Instant::now()).max(Duration::from_millis(1));
    UNTIL.get().map_or(limit, |until| limit.min(left(until)))
}

/// How long a click that changed nothing yet is watched before `click`
/// says so (`no_effect`). Effects of a click almost always show within a
/// frame or two.
const EFFECT_WINDOW: Duration = Duration::from_millis(200);

/// A click whose only sign is requests that read like reporting
/// (`/event/…`, `/log`) waits for them to finish, up to this long, then
/// watches the page for [`AFTER_RESPONSE`] more.
const REQUEST_WAIT: Duration = Duration::from_millis(1500);
const AFTER_RESPONSE: Duration = Duration::from_millis(150);

/// A click on a page whose document started loading less than this long
/// ago checks whether anything on the element or its ancestors listened
/// for it: a page often wires its controls a moment after load (hydration,
/// a script it loads then), and a click before that reaches nothing (see
/// [`Page::wired_later`]).
const YOUNG_PAGE: Duration = Duration::from_secs(10);

/// After a click that changed nothing and that nothing on the element or
/// its ancestors listened for: the page is believed not to wire the
/// element up once it has had no script or data request in flight for
/// this long since the click, or after [`WIRING_MAX`] in all (and never
/// past the element wait).
const WIRING_QUIET: Duration = Duration::from_millis(500);
/// The most that one look adds to it. On a machine that stands still for a
/// moment, a look can come before the page's timer that was due meanwhile: the
/// time was up, and the click was never sent again.
const WIRING_LOOK: Duration = Duration::from_millis(100);

/// How long a page has been quiet, as far as looks at it can tell.
struct Quiet {
    counted: Duration,
    looked: Instant,
}

impl Quiet {
    /// From a click on, whose effect was looked for until `now`.
    fn since(pressed_at: Instant, now: Instant) -> Self {
        Quiet { counted: now.duration_since(pressed_at).min(EFFECT_WINDOW + WIRING_LOOK), looked: now }
    }

    fn look(&mut self, now: Instant) -> Duration {
        self.counted += now.duration_since(self.looked).min(WIRING_LOOK);
        self.looked = now;
        self.counted
    }

    fn broken(&mut self) {
        (self.counted, self.looked) = (Duration::ZERO, Instant::now());
    }
}
const WIRING_MAX: Duration = Duration::from_secs(5);

/// How long a click that went to a fragment of its document waits for the
/// page's `hashchange` (it came 1-16 ms after the URL changed in a report
/// on 0.15.0).
const HASH_WAIT: Duration = Duration::from_millis(250);

/// `NAVIGERA_NO_CLICK_CHECK` (a diagnostic knob): no check of what a click
/// reached. Read once, as the process's other knobs are.
fn click_check_off() -> bool {
    static OFF: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *OFF.get_or_init(|| std::env::var_os("NAVIGERA_NO_CLICK_CHECK").is_some())
}

/// `NAVIGERA_AX_SOURCE=chrome|dom|both`: which tree a read prints (for
/// comparing them), read once.
fn ax_source() -> Option<&'static str> {
    static SOURCE: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    SOURCE.get_or_init(|| std::env::var("NAVIGERA_AX_SOURCE").ok()).as_deref()
}

/// Tests only: how long after a press its arrival is read
/// (`NAVIGERA_TEST_CLICK_READ_DELAY_MS`), as on a loaded machine, so that a
/// page's timer lands between the two.
fn click_read_delay() -> Option<Duration> {
    static LATE: std::sync::OnceLock<Option<Duration>> = std::sync::OnceLock::new();
    *LATE.get_or_init(|| {
        let ms = std::env::var("NAVIGERA_TEST_CLICK_READ_DELAY_MS").ok()?.trim().parse().ok()?;
        Some(Duration::from_millis(ms))
    })
}

/// How many times a click nothing listened for is sent again. The second
/// click is heard by whatever the page wired, so it is never sent again.
const CLICK_AGAIN: u8 = 1;

/// Whether a click nothing listened for is sent again once the page wires
/// the element up (`NAVIGERA_CLICK_AGAIN=0` turns it off, to compare).
fn wiring_check() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("NAVIGERA_CLICK_AGAIN").map_or(true, |v| v.trim() != "0"))
}

/// How many listeners for the events a click sends are on the path a young
/// page's click kept (`__nvPath`, see CLICK_PREP): the element, its
/// ancestors, its document and its window. Counted with DevTools'
/// `getEventListeners` (needs `includeCommandLineAPI`), so a handler set as
/// a property or an attribute counts too, and navigera's own don't. Null
/// when there is no path, its element left the page, or the page has a
/// `getEventListeners` of its own. `PRESS`: what listened as the press
/// came, when the page counted all of it (CLICK_PREP's `gel`), else what
/// listens now; and the path ends when anything did: a click something
/// heard is never sent again. Without it: what listens now.
const PATH_LISTENERS: &str = crate::page_js!(
    r#"((press) => {
    const p = window.__nvPath;
    if (!p) return null;
    // A page's own global of that name hides DevTools' one: no count then.
    if (typeof getEventListeners !== 'function' || !String(getEventListeners).includes('[Command Line API]')) { p.end(); return null; }
    if (!p.nodes[0].isConnected) { p.end(); return null; }
    const n = press && p.done ? p.heard : p.count(getEventListeners);
    if (press && n) p.end();
    return n;
})(PRESS)"#
);

/// [`PATH_LISTENERS`] with its flag.
fn path_listeners(press: bool) -> String {
    PATH_LISTENERS.replace("PRESS", &press.to_string())
}

/// DevTools' `getEventListeners` as an object of the document: CLICK_PREP
/// takes it as an argument, so that a young page's path counts what
/// listens as each event of the press comes. Null where a page's own
/// global of that name hides it.
macro_rules! gel_js {
    () => {
        "(typeof getEventListeners === 'function' && String(getEventListeners).includes('[Command Line API]')) ? getEventListeners : null"
    };
}

/// [`gel_js`] asked for on its own, in a document whose store was made
/// without it (see [`Page::kept_gel`]).
const GEL: &str = gel_js!();

/// [`GEL`]'s object, if the page gave one, with the navigation generation
/// it was asked for in.
type KeptGel = Option<(u64, Option<String>)>;

/// The request for [`GEL`].
fn gel_params() -> Value {
    json!({ "expression": GEL, "includeCommandLineAPI": true, "objectGroup": "nv-global" })
}

/// The object an evaluation answered with, if any.
fn object_id(answer: Result<Value>) -> Option<String> {
    answer.ok().and_then(|r| r.pointer("/result/objectId").and_then(Value::as_str).map(str::to_string))
}

/// A call argument that is a page object navigera holds (its id), not a
/// value (see [`call_arg`]): passed by reference to a call on the
/// document's global or a function object of it, null anywhere else.
const OBJECT_ARG: &str = "\u{0}nv-object";

fn object_arg(id: &str) -> Value {
    json!({ OBJECT_ARG: id })
}

/// An argument of `Runtime.callFunctionOn` on the top document's main
/// world: a value, or an object of it ([`object_arg`]).
fn call_arg(v: &Value) -> Value {
    match v.get(OBJECT_ARG).and_then(Value::as_str) {
        Some(id) => json!({ "objectId": id }),
        None => json!({ "value": v }),
    }
}

/// An argument written as text, or sent to another world: an object
/// argument is null there.
fn plain_arg(v: &Value) -> Value {
    if v.get(OBJECT_ARG).is_some() {
        Value::Null
    } else {
        v.clone()
    }
}

/// What [`Page::wired_later`] watches for after a click: since the press,
/// until when, and the browser's activity counters at the press (see
/// `Shared::activity`).
struct Wiring {
    pressed_at: Instant,
    until: Instant,
    activity: [u64; 5],
}

/// What a delivered click did, as far as navigera can see.
#[derive(Debug, PartialEq)]
enum Effect {
    /// Something changed (the usual case, seen in one round trip): what.
    Changed(String),
    /// Nothing changed in the page; `requests` it sent, if any (analytics).
    Nothing { watched_ms: u64, requests: Vec<String> },
    /// Can't tell: a field, a `<select>`, a right click, frames it didn't
    /// watch, a request still running, the page gone.
    Unknown,
    /// The tab's session ended after the press: the click closed its tab.
    Gone,
}

/// The second half of a DOM-event double click (the first click's events
/// were sent by CLICK_PREP).
const DBLCLICK_REST: &str = r#"function (el, mods) {
    const view = el.ownerDocument.defaultView;
    const keys = { altKey: !!(mods & 1), ctrlKey: !!(mods & 2), metaKey: !!(mods & 4), shiftKey: !!(mods & 8) };
    for (const type of ['pointerdown', 'mousedown', 'pointerup', 'mouseup', 'click']) {
        el.dispatchEvent(new MouseEvent(type, { bubbles: true, cancelable: true, composed: true, detail: 2, view, ...keys }));
    }
    el.dispatchEvent(new MouseEvent('dblclick', { bubbles: true, cancelable: true, composed: true, detail: 2, view, ...keys }));
    return true;
}"#;

/// What `get` reads from an element.
/// `mouse … <target>`: the point `dx`,`dy` from the element's top-left
/// corner (its center when `dx` is null), in top-level viewport pixels.
/// Scrolled into view first when the point isn't in the viewport, as a
/// click would be. `{ outside }` when it still isn't (an offset beyond the
/// page), `{ xframe }` inside a cross-origin frame.
pub const MOUSE_AT: &str = r#"function (el, dx, dy) {
    const at = () => {
        const r = el.getBoundingClientRect();
        let x = r.left + (dx == null ? r.width / 2 : dx), y = r.top + (dy == null ? r.height / 2 : dy);
        let w = el.ownerDocument.defaultView;
        while (w && w !== w.top) {
            const fe = w.frameElement;
            if (!fe) return null;
            const fr = fe.getBoundingClientRect();
            x += fr.left + fe.clientLeft; y += fr.top + fe.clientTop;
            w = w.parent;
        }
        const top = w || window;
        return { x, y, inside: x >= 0 && y >= 0 && x < top.innerWidth && y < top.innerHeight };
    };
    let p = at();
    if (!p) return { xframe: true };
    if (!p.inside) {
        el.scrollIntoView({ block: 'center', inline: 'center', behavior: 'instant' });
        p = at();
    }
    return p.inside ? { x: p.x, y: p.y } : { outside: true, x: p.x, y: p.y, width: (window.top || window).innerWidth, height: (window.top || window).innerHeight };
}"#;

/// Attributes pages put an icon button's tooltip in, most specific first
/// (`title` names the element in Chrome's tree already, unless a label or
/// text does: then it is the tooltip shown here).
const TOOLTIP_ATTRS: [&str; 10] = [
    "data-tooltip",
    "data-tip",
    "data-title",
    "data-bs-title",
    "data-bs-original-title",
    "data-original-title",
    "mattooltip",
    "data-hint",
    "aria-description",
    "title",
];

/// An icon font's class for one glyph (`fa-trash`, `bi-x-lg`,
/// `icon-close`, `mdi-delete`), not a family or a size (`fa`, `fa-solid`,
/// `fa-lg`, `material-icons`).
fn icon_class(class: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "fa-",
        "bi-",
        "icon-",
        "glyphicon-",
        "mdi-",
        "ti-",
        "la-",
        "ri-",
        "codicon-",
        "octicon-",
        "lucide-",
        "feather-",
        "ion-",
        "bx-",
        "bxs-",
        "ph-",
        "tabler-",
        "heroicon-",
        "gg-",
        "iconoir-",
    ];
    const NOT_A_GLYPH: &[&str] = &[
        "fa-solid",
        "fa-regular",
        "fa-light",
        "fa-thin",
        "fa-duotone",
        "fa-brands",
        "fa-sharp",
        "fa-fw",
        "fa-lg",
        "fa-sm",
        "fa-xs",
        "fa-xl",
        "fa-spin",
        "fa-pulse",
        "fa-inverse",
        "fa-border",
        "fa-pull-left",
        "fa-pull-right",
        "fa-stack",
        "fa-stack-1x",
        "fa-stack-2x",
        "fa-li",
        "fa-ul",
        "fa-flip",
        "fa-beat",
        "icon-button",
        "icon-btn",
        "icon-only",
        "icon-small",
        "icon-large",
        "icon-sm",
        "icon-lg",
    ];
    let lower = class.to_ascii_lowercase();
    PREFIXES.iter().any(|p| lower.len() > p.len() && lower.starts_with(p))
        && !NOT_A_GLYPH.contains(&lower.as_str())
        && !(lower.starts_with("fa-") && lower[3..].trim_end_matches('x').chars().all(|c| c.is_ascii_digit()))
}

pub const GET_EL: &str = r#"function (el, what, name) {
    switch (what) {
        case 'text': return (el.innerText ?? el.textContent ?? '').trim();
        case 'value': return el.value ?? null;
        case 'attr': return el.getAttribute(name);
        case 'html': return el.innerHTML;
        case 'outer': return el.outerHTML;
        case 'box': {
            // In top-level viewport pixels, as `mouse` takes them: plus the
            // offset of each frame on the way up (a cross-origin one's own).
            const r = el.getBoundingClientRect();
            let x = r.x, y = r.y, w = el.ownerDocument.defaultView;
            while (w && w !== w.top && w.frameElement) {
                const fe = w.frameElement, fr = fe.getBoundingClientRect();
                x += fr.left + fe.clientLeft; y += fr.top + fe.clientTop;
                w = w.parent;
            }
            return { x, y, width: r.width, height: r.height };
        }
        case 'style': return (el.ownerDocument.defaultView || window).getComputedStyle(el).getPropertyValue(name);
        case 'checked': return !!el.checked;
        default: throw new Error('get: unknown property ' + what);
    }
}"#;

/// The states `is` answers.
pub const IS_EL: &str = r#"function (el, state) {
    const visible = () => el.getClientRects().length > 0 && (el.ownerDocument.defaultView || window).getComputedStyle(el).visibility !== 'hidden';
    const disabled = () => !!(el.disabled || el.closest('fieldset[disabled]') || el.getAttribute('aria-disabled') === 'true');
    switch (state) {
        case 'visible': return visible();
        case 'hidden': return !visible();
        case 'enabled': return !disabled();
        case 'disabled': return disabled();
        case 'checked': return !!(el.checked || el.getAttribute('aria-checked') === 'true');
        case 'editable': return !disabled() && !el.readOnly && (el.isContentEditable || /^(INPUT|TEXTAREA|SELECT)$/.test(el.tagName));
        case 'focused': { const a = el.getRootNode().activeElement || el.ownerDocument.activeElement; return el === a || el.contains(a); }
        default: throw new Error('is: unknown state ' + state + ' (visible, hidden, enabled, disabled, checked, editable, focused)');
    }
}"#;

/// Another match of the same target, when a user can't see `el` (or it left
/// the page) and can see that one: what an action waits for may come as a
/// second element beside a hidden first one. `again` finds the target anew,
/// without a wait (see [`Page::on_element`]); null where there is none.
macro_rules! shown_instead_js {
    () => {
        r#"(async (el, again) => {
        const seen = (e) => {
            const r = e.getBoundingClientRect();
            return r.width > 0 && r.height > 0 && (e.ownerDocument.defaultView || window).getComputedStyle(e).visibility !== 'hidden';
        };
        if (!again || seen(el)) return null;
        const n = await again(0).catch(() => null);
        return n && n !== el && seen(n) ? n : null;
    })"#
    };
}
use shown_instead_js;

/// Hover: like CLICK_PREP but the fallback only fires enter/over events.
const HOVER_PREP: &str = concat!(
    r#"async function (el, settleMs, mods) {
    const deadline = Date.now() + settleMs;
    const shownInstead = "#,
    shown_instead_js!(),
    r#";
    for (;;) {
        el.scrollIntoView({ block: 'center', inline: 'center', behavior: 'instant' });
        const r = el.getBoundingClientRect();
        const x = r.left + r.width / 2, y = r.top + r.height / 2;
        const doc = el.ownerDocument, root = el.getRootNode();
        const hit = (r.width > 0 && r.height > 0) ? (root.elementFromPoint ? root.elementFromPoint(x, y) : doc.elementFromPoint(x, y)) : null;
        if (hit && (hit === el || el.contains(hit) || (hit.shadowRoot && hit.shadowRoot.contains(el)))) {
            let ox = 0, oy = 0, w = doc.defaultView;
            while (w && w !== w.top) {
                const fe = w.frameElement;
                if (!fe) { ox = NaN; break; }
                const fr = fe.getBoundingClientRect();
                ox += fr.left + fe.clientLeft; oy += fr.top + fe.clientTop;
                w = w.parent;
            }
            if (!Number.isNaN(ox)) return { x: x + ox, y: y + oy, w: r.width, h: r.height };
            return { xframe: true };
        }
        const other = await shownInstead(el, this && this.__nvAgain);
        if (other) { el = other; continue; }
        if (Date.now() >= deadline) break;
        await new Promise((res) => setTimeout(res, 100));
    }
    const keys = { altKey: !!(mods & 1), ctrlKey: !!(mods & 2), metaKey: !!(mods & 4), shiftKey: !!(mods & 8) };
    for (const type of ['pointerover', 'pointerenter', 'mouseover', 'mouseenter']) {
        el.dispatchEvent(new MouseEvent(type, { bubbles: true, composed: true, view: window, ...keys }));
    }
    return { synthetic: true };
}"#
);

/// What a user needs to type into a field: visible (a box, and not
/// `visibility: hidden`; `opacity: 0` or a one-pixel box still count, as in
/// Playwright), enabled and editable. Waits up to `settleMs` for all three,
/// then throws naming the first that fails. `checkBox` is false where the
/// engine has no layout (Lightpanda), so visibility can't be judged there.
pub const FIELD_READY: &str = concat!(
    r#"async function (el, settleMs, checkBox) {
    const shownInstead = "#,
    shown_instead_js!(),
    r#";
    const why = () => {
        if (checkBox) {
            const r = el.getBoundingClientRect();
            const v = (el.ownerDocument.defaultView || window).getComputedStyle(el).visibility;
            if (!(r.width > 0 && r.height > 0) || v === 'hidden' || v === 'collapse') return 'not visible';
        }
        if (el.disabled || el.closest('fieldset[disabled]')) return 'disabled';
        if (el.readOnly) return 'read-only (not editable)';
        return '';
    };
    const end = Date.now() + (settleMs || 0);
    while (why() && Date.now() < end) {
        const other = await shownInstead(el, this && this.__nvAgain);
        if (other) { el = other; continue; }
        await new Promise((res) => setTimeout(res, 50));
    }
    const bad = why();
    if (bad) throw new Error('fill: the field is ' + bad + "; a user can't type into it (waited " + (settleMs || 0) + ' ms; --force fills it anyway)');
    return true;
}"#
);

/// Fill `el` with `value`: native value setter (so React & co. see it) plus
/// `input`/`change` events. Contenteditable hosts get their text replaced.
/// A field whose centre is under something else (a sticky bar, an
/// overlapping panel) is scrolled until it isn't, as a user would before
/// typing; some pages check.
/// Answers whether the field holds a secret.
const FILL_EL: &str = concat!(
    r#"async function (el, value) {
    const covered = () => {
        const r = el.getBoundingClientRect();
        if (!(r.width > 0 && r.height > 0)) return false;
        const hit = (el.getRootNode().elementFromPoint ? el.getRootNode() : el.ownerDocument).elementFromPoint(r.left + r.width / 2, r.top + r.height / 2);
        return !!hit && hit !== el && !el.contains(hit);
    };
    if (covered()) {
        for (const block of ['center', 'start', 'end', 'nearest']) {
            el.scrollIntoView({ block, inline: 'nearest', behavior: 'instant' });
            if (!covered()) break;
        }
    }
    el.focus();
    // Asked before the page hears of the value and moves the focus on.
    const secret = "#,
    secret_js!(),
    "(",
    focused_js!(),
    r#"(el));
    if (el.isContentEditable) {
        el.textContent = value;
        el.dispatchEvent(new InputEvent('input', { bubbles: true, composed: true }));
        return secret;
    }
    if (el.tagName === 'SELECT') throw new Error('fill: this is a <select>; use `select --value`');
    if (el.tagName === 'INPUT' && /^(checkbox|radio)$/.test(el.type)) throw new Error('fill: this is a ' + el.type + '; use `check` or `uncheck`');
    // A button has a value too, which nobody sees. A custom element's own
    // `value` is its text.
    const holds = el.tagName === 'INPUT' ? !/^(button|submit|reset|image)$/.test(el.type)
        : el.tagName === 'TEXTAREA' || (el.tagName.includes('-') && 'value' in el);
    if (!holds) throw new Error('fill: element is not an input, textarea or contenteditable (' + el.tagName.toLowerCase() + ')');
    // The setter of the element's own window: an element in a frame is
    // not an instance of this window's classes.
    const view = el.ownerDocument.defaultView || window;
    const proto = el.tagName === 'TEXTAREA' ? view.HTMLTextAreaElement.prototype
        : el.tagName === 'INPUT' ? view.HTMLInputElement.prototype : null;
    const desc = proto ? Object.getOwnPropertyDescriptor(proto, 'value') : null;
    if (desc && desc.set) { desc.set.call(el, value); } else { el.value = value; }
    el.dispatchEvent(new Event('input', { bubbles: true, composed: true }));
    el.dispatchEvent(new Event('change', { bubbles: true }));
    return secret;
}"#
);

/// What [`FILL_READY_EL`] answers for a field that is not ready yet.
const NOT_READY: &str = "nv:not-ready";

/// [`FIELD_READY`] without its wait, then [`FILL_EL`], in one call: fills a
/// field that is ready now, else answers [`NOT_READY`] and changes nothing.
static FILL_READY_EL: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
    format!(
        "async function (el, value, checkBox) {{ \
         try {{ await ({FIELD_READY})(el, 0, checkBox); }} catch (_) {{ return {}; }} \
         return await ({FILL_EL})(el, value); }}",
        json!(NOT_READY)
    )
});

/// Choose `<select>` options by value or visible label (exact first, then
/// with whitespace collapsed -- non-breaking spaces count as spaces -- then
/// case-insensitive), firing input/change like a user would. The chosen
/// options replace the selection, or join it with `add` (a multiple
/// select, a user holding Ctrl).
const SELECT_EL: &str = r#"function (el, wanted, add) {
    if (el.tagName !== 'SELECT') {
        throw new Error('select: element is ' + el.tagName.toLowerCase() + ', not a <select>; for a custom dropdown, click it and then click the option by ref');
    }
    const opts = Array.from(el.options);
    const norm = (s) => s.replace(/\s+/g, ' ').trim();
    const pick = (w) => opts.find(o => o.value === w) || opts.find(o => o.label.trim() === w)
        || opts.find(o => norm(o.label) === norm(w)) || opts.find(o => norm(o.value) === norm(w))
        || opts.find(o => norm(o.label).toLowerCase() === norm(w).toLowerCase());
    const chosen = wanted.map(w => { const o = pick(w); if (!o) throw new Error('select: no option ' + JSON.stringify(w) + ' (have: ' + opts.map(o => JSON.stringify(o.label.trim())).slice(0, 30).join(', ') + ')'); return o; });
    if (!el.multiple && chosen.length > 1) throw new Error('select: single-choice <select>, got ' + chosen.length + ' values');
    if (add && !el.multiple) throw new Error('select --add: this <select> takes one option');
    for (const o of opts) o.selected = chosen.includes(o) || (add && o.selected);
    el.focus();
    el.dispatchEvent(new Event('input', { bubbles: true, composed: true }));
    el.dispatchEvent(new Event('change', { bubbles: true }));
    return opts.filter(o => o.selected).map(o => norm(o.label));
}"#;

/// A custom dropdown's parts: whether `el` is (or holds, or sits in) an
/// ARIA combobox, which element takes keys (it gets focus), whether it is
/// open, and the listbox it controls.
pub const COMBO_FOCUS: &str = r#"function (el) {
    const isCombo = (n) => !!n && n.nodeType === 1 && (n.getAttribute('role') === 'combobox'
        || n.getAttribute('aria-haspopup') === 'listbox' || n.hasAttribute('aria-expanded'));
    let box = isCombo(el) ? el : (el.closest('[role=combobox],[aria-haspopup=listbox]') || el.querySelector('[role=combobox],[aria-haspopup=listbox]'));
    if (!box) return { combobox: false, tag: el.tagName.toLowerCase() };
    const field = box.matches('input,textarea,[contenteditable=""],[contenteditable=true]') ? box
        : box.querySelector('input:not([type=hidden]),textarea,[contenteditable=""],[contenteditable=true]');
    const keys = !!field || box.tabIndex >= 0;
    (field || box).focus();
    const expandedOf = (n) => n && n.getAttribute && n.getAttribute('aria-expanded');
    const expanded = [box, field].some((n) => expandedOf(n) === 'true');
    const ids = [box, field].map((n) => n && (n.getAttribute('aria-controls') || n.getAttribute('aria-owns'))).filter(Boolean);
    return { combobox: true, keys, expanded, listbox: ids[0] ? ids[0].split(/\s+/)[0] : null };
}"#;

/// Find `want` among the options of the open listbox (the one the
/// combobox names, else any visible one): exact text, then the start, then
/// anywhere, ignoring case and whitespace. A match is marked with a
/// one-off attribute so it can be clicked by a trusted click.
pub const COMBO_PICK: &str = r#"function (want, listboxId, typed, deep) {
    const norm = (s) => (s || '').replace(/\s+/g, ' ').trim().toLowerCase();
    const w = norm(want);
    const shown = (n) => { const r = n.getBoundingClientRect(); return r.width > 0 && r.height > 0 && deep.style(n).visibility !== 'hidden'; };
    let boxes = [];
    if (listboxId) for (const r of deep.roots()) { const b = r.getElementById ? r.getElementById(listboxId) : null; if (b) boxes.push(b); }
    if (!boxes.some(shown)) boxes = deep.all('[role=listbox]');
    boxes = boxes.filter(shown);
    const opts = [];
    for (const b of boxes) opts.push(...b.querySelectorAll('[role=option]'));
    const live = opts.filter(shown);
    const label = (o) => norm(o.getAttribute('aria-label') || o.innerText || o.textContent);
    const hit = live.find((o) => label(o) === w) || live.find((o) => label(o).startsWith(w)) || live.find((o) => label(o).includes(w))
        || live.find((o) => norm(o.getAttribute('data-value') || o.getAttribute('value')) === w);
    const options = live.slice(0, 20).map((o) => (o.innerText || o.textContent || '').trim());
    if (!hit) return { open: boxes.length > 0, picked: false, options };
    const token = Math.random().toString(36).slice(2, 10);
    hit.setAttribute('data-nv-pick', token);
    hit.scrollIntoView({ block: 'nearest', behavior: 'instant' });
    return { open: true, picked: true, token, label: (hit.innerText || hit.textContent || '').trim(), options };
}"#;

/// Focus a field and select everything in it, so typing replaces it.
pub const FOCUS_SELECT_ALL: &str = r#"function (el) {
    el.scrollIntoView({ block: 'center', behavior: 'instant' });
    el.focus();
    if (typeof el.select === 'function') el.select();
    else if (el.isContentEditable) {
        const r = el.ownerDocument.createRange();
        r.selectNodeContents(el);
        const sel = (el.ownerDocument.defaultView || window).getSelection();
        sel.removeAllRanges();
        sel.addRange(r);
    }
    const a = el.getRootNode().activeElement || el.ownerDocument.activeElement;
    return a === el || el.contains(a);
}"#;

/// Focus an element (for `press`/`type` with a target): whether it `took`
/// the focus, and whether what is typed now is a `secret` (`null` when that
/// can't be told from here, see [`focused_js`]).
pub const FOCUS_EL: &str = concat!(
    r#"function (el) {
    el.scrollIntoView({ block: 'center', behavior: 'instant' });
    el.focus();
    const a = el.getRootNode().activeElement || el.ownerDocument.activeElement;
    const f = "#,
    count_keys_js!(),
    "(",
    focused_js!(),
    r#"(el.ownerDocument.activeElement));
    return { took: a === el || el.contains(a), secret: f === null ? f : "#,
    secret_js!(),
    r#"(f) };
}"#
);

/// Whether what is typed now is a secret (`null`: see [`FOCUS_EL`]).
const TYPES_SECRET: &str =
    concat!("((f) => f === null ? f : ", secret_js!(), "(f))(", focused_js!(), "(document.activeElement))");

/// The same, and count the keys from now on.
const TYPES_SECRET_COUNTED: &str = concat!(
    "((f) => f === null ? f : ",
    secret_js!(),
    "(f))(",
    count_keys_js!(),
    "(",
    focused_js!(),
    "(document.activeElement)))"
);

/// How long `scroll --to bottom` at the end already waits for more to load.
const LAZY_GROW: Duration = Duration::from_millis(2000);

/// Scroll an element into view (or scroll inside it by `dy`).
/// With `to` (`top`/`bottom`) the element's own content scrolls there: a
/// list that loads more as it reaches its end.
const SCROLL_EL: &str = r#"async function (el, dy, to, grow) {
    // Already at its end: a list that loads more is still loading; wait
    // (at most `grow` ms) for it to get longer, then go to the new end.
    const end = () => el.scrollTop + el.clientHeight >= el.scrollHeight - 2;
    if (to === 'bottom' && end()) {
        const h = el.scrollHeight, until = Date.now() + grow;
        while (el.scrollHeight <= h && Date.now() < until) await new Promise((r) => setTimeout(r, 50));
    }
    if (to === 'bottom') { el.scrollTo({ top: el.scrollHeight, behavior: 'instant' }); }
    else if (to === 'top') { el.scrollTo({ top: 0, behavior: 'instant' }); }
    else if (dy) { el.scrollBy({ top: dy, behavior: 'instant' }); }
    else { el.scrollIntoView({ block: 'center', behavior: 'instant' }); }
    const out = { scrollY: Math.round(window.scrollY), scrollHeight: document.documentElement.scrollHeight };
    if (to || dy) { out.scrollTop = Math.round(el.scrollTop); out.elementScrollHeight = el.scrollHeight; }
    return out;
}"#;

/// The element itself (for ops that need its remote object, like upload).
/// Is the element (or an ancestor) an HTML5 drag source?
pub(crate) const DRAG_IS_HTML5: &str = "function (el) { return !!el.closest('[draggable=true]'); }";

/// dragstart on the drag source, with a DataTransfer kept for the drop. False
/// when the page cancelled it: then there is no drag.
pub(crate) const DRAG_START: &str = r#"function (el, mods) {
  const keys = { altKey: !!(mods & 1), ctrlKey: !!(mods & 2), metaKey: !!(mods & 4), shiftKey: !!(mods & 8) };
  const fire = (t, type, dt) => {
    const r = t.getBoundingClientRect();
    const o = { bubbles: true, cancelable: true, composed: true, clientX: r.x + r.width / 2, clientY: r.y + r.height / 2, ...keys };
    const real = typeof DataTransfer !== 'undefined' && dt instanceof DataTransfer;
    let ev = null;
    try { ev = new DragEvent(type, Object.assign({ dataTransfer: real ? dt : null }, o)); } catch (e) {}
    if (!ev || ev.dataTransfer !== dt) {
      ev = ev || new Event(type, o);
      Object.defineProperty(ev, 'dataTransfer', { value: dt });
    }
    return t.dispatchEvent(ev);
  };
  const src = el.closest('[draggable=true]') || el;
  let dt;
  try { dt = new DataTransfer(); } catch (e) {
    const data = {};
    dt = { dropEffect: 'move', effectAllowed: 'all', files: [], items: [], types: [],
           setData(k, v) { data[k] = String(v); if (!this.types.includes(k)) this.types.push(k); },
           getData(k) { return data[k] ?? ''; }, clearData(k) { if (k) delete data[k]; else for (const x in data) delete data[x]; },
           setDragImage() {} };
  }
  if (!fire(src, 'dragstart', dt)) return false;
  window.__nvDrag = { src, dt };
  return true;
}"#;

/// dragenter, dragover and (when the page allows it) drop on the target,
/// then dragend on the source. True when the drop happened.
pub(crate) const DRAG_DROP: &str = r#"function (el, mods) {
  const keys = { altKey: !!(mods & 1), ctrlKey: !!(mods & 2), metaKey: !!(mods & 4), shiftKey: !!(mods & 8) };
  const fire = (t, type, dt) => {
    const r = t.getBoundingClientRect();
    const o = { bubbles: true, cancelable: true, composed: true, clientX: r.x + r.width / 2, clientY: r.y + r.height / 2, ...keys };
    const real = typeof DataTransfer !== 'undefined' && dt instanceof DataTransfer;
    let ev = null;
    try { ev = new DragEvent(type, Object.assign({ dataTransfer: real ? dt : null }, o)); } catch (e) {}
    if (!ev || ev.dataTransfer !== dt) {
      ev = ev || new Event(type, o);
      Object.defineProperty(ev, 'dataTransfer', { value: dt });
    }
    return t.dispatchEvent(ev);
  };
  const d = window.__nvDrag;
  if (!d) throw new Error('drag: the drag did not start');
  delete window.__nvDrag;
  fire(el, 'dragenter', d.dt);
  const allowed = !fire(el, 'dragover', d.dt);
  if (allowed) fire(el, 'drop', d.dt);
  fire(d.src, 'dragend', d.dt);
  return allowed;
}"#;

/// Mouse moves from the press to the target of a `drag`.
const DRAG_STEPS: usize = 8;

/// The first moves of a drag, off the press point past Chrome's drag
/// threshold: where a native drag starts, before the target is scrolled
/// into view. 4 px is enough on desktop; with touch emulation Chrome 158
/// starts it only further out, so the moves go to 20 px (each move stops
/// the walk once the drag has started).
const DRAG_START_STEPS: [(f64, f64); 5] = [(3.0, 3.0), (6.0, 6.0), (10.0, 10.0), (15.0, 15.0), (20.0, 20.0)];

/// `each(f)`: `f` of the page's window and of each frame's that it can reach.
const IN_EACH_FRAME: &str = "const each = (f, w = window) => { \
     try { f(w); } catch { return; } for (let i = 0; i < w.length; i++) each(f, w[i]); };";

/// How long the browser's report of a drag that has begun is waited for.
const DRAG_REPORT: Duration = Duration::from_secs(2);

/// What the page saw of a drag ([`Page::drag_with_intercept`]).
enum Begun {
    No,
    Yes,
    /// `dragstart` came and the page cancelled it.
    Refused,
}

/// A held drag's end: the result and the point it ended at, or the target
/// had no on-screen point (its `on_element` result) and the drag was let go.
enum Held {
    /// The page cancelled the browser's drag (`dragstart`) and had the mouse
    /// for a drag of its own.
    Refused(Value, (f64, f64)),
    Done(Value, (f64, f64)),
    NoTarget(Result<Value>),
}

fn drag_point(p: &Value) -> Option<(f64, f64)> {
    Some((p.get("x")?.as_f64()?, p.get("y")?.as_f64()?))
}

/// An element's on-screen point (its center, from HOVER_PREP) moved to
/// `at`, an offset from its top-left corner, as Playwright's
/// `sourcePosition`/`targetPosition` are.
fn at_offset(mut p: Value, at: Option<[f64; 2]>) -> Value {
    let (Some([ox, oy]), Some((x, y))) = (at, drag_point(&p)) else { return p };
    let (w, h) = (p["w"].as_f64().unwrap_or(0.0), p["h"].as_f64().unwrap_or(0.0));
    p["x"] = json!(x - w / 2.0 + ox);
    p["y"] = json!(y - h / 2.0 + oy);
    p
}

/// Auto-wait: resolve the first match for `sel`, polling every 50 ms for up
/// to `ms` (SPAs render after load; an agent shouldn't have to poll). The
/// top document first, then open shadow roots and same-origin frames.
const WAIT_FOR: &str = crate::page_js!(
    r#"async function (sel, ms, what, deepFn) {
    const end = Date.now() + ms;
    let deep = null;
    // Not CSS at all (`35.75`, `Total:`): said at once, not after the wait.
    if (!sel.includes('>>>')) {
        try { document.createDocumentFragment().querySelector(sel); }
        catch (_) { throw new Error(what + ': ' + JSON.stringify(sel) + ' is not a CSS selector (--text ' + JSON.stringify(sel) + ' matches what the page shows)'); }
    }
    // Somewhere a user could see it: a box, not hidden, not parked at a
    // negative position no scrolling reaches (a decoy copy of an id).
    const reachable = (e) => {
        const r = e.getBoundingClientRect(), w = e.ownerDocument.defaultView || window;
        return r.width > 0 && r.height > 0 && r.right + w.scrollX > 0 && r.bottom + w.scrollY > 0
            && w.getComputedStyle(e).visibility !== 'hidden';
    };
    for (;;) {
        // The plain query first: the deep search is built (and compiled)
        // only when the top document has no match. When the first match is
        // out of a user's reach and another isn't, the other is the one.
        const doc = typeof __nvStart === 'function' ? __nvStart() : document;
        let el = !sel.includes('>>>') && doc && doc.querySelector(sel);
        if (el && !reachable(el)) {
            for (const c of doc.querySelectorAll(sel)) if (reachable(c)) { el = c; break; }
        }
        el = el || (deep = deep || deepFn()).first(sel);
        if (el) return el;
        if (Date.now() >= end) {
            // A bare word that names no HTML element is most likely a mistyped
            // ref (`click ref12`, `click abc`): a word that is not a number is
            // read as CSS.
            const word = /^[A-Za-z][A-Za-z0-9]*$/.test(sel) && document.createElement(sel) instanceof HTMLUnknownElement;
            throw new Error(what + ': no element matches selector ' + JSON.stringify(sel) + ' within ' + ms + ' ms ' + (word
                ? '(a word that is not a number is read as CSS; refs are the numbers in `ax`, as in `click 12`, and --text matches visible text)'
                : '(run `ax` to see the page and act on a ref from it)'));
        }
        await (deep = deep || deepFn()).wake(50);
    }
}"#
);

/// Auto-wait by role / accessible name / label / placeholder / test id /
/// CSS, then pick the nth match. Visible elements come first; text matches
/// are case-insensitive, exact before contains. Walks open shadow roots.
const WAIT_LOCATOR: &str = crate::page_js!(
    r#"async function (spec, ms, what, deep) {
    const norm = (s) => (s || '').replace(/\s+/g, ' ').trim().toLowerCase();
    const all = () => { const out = []; for (const r of deep.roots()) out.push(...r.querySelectorAll('*')); return out; };
    const implicitRole = (el) => {
        const t = el.tagName, type = (el.getAttribute('type') || '').toLowerCase();
        switch (t) {
            case 'A': case 'AREA': return el.hasAttribute('href') ? 'link' : null;
            case 'BUTTON': case 'SUMMARY': return 'button';
            case 'INPUT':
                if (['button', 'submit', 'reset', 'image'].includes(type)) return 'button';
                if (type === 'checkbox') return 'checkbox';
                if (type === 'radio') return 'radio';
                if (type === 'range') return 'slider';
                if (type === 'number') return 'spinbutton';
                if (type === 'search') return 'searchbox';
                if (type === 'hidden' || type === 'file') return null;
                return el.hasAttribute('list') ? 'combobox' : 'textbox';
            case 'TEXTAREA': return 'textbox';
            case 'SELECT': return (el.multiple || el.size > 1) ? 'listbox' : 'combobox';
            case 'OPTION': return 'option';
            case 'H1': case 'H2': case 'H3': case 'H4': case 'H5': case 'H6': return 'heading';
            case 'IMG': return el.getAttribute('alt') === '' ? 'presentation' : 'img';
            case 'UL': case 'OL': return 'list';
            case 'LI': return 'listitem';
            case 'NAV': return 'navigation';
            case 'MAIN': return 'main';
            case 'ASIDE': return 'complementary';
            case 'FORM': return 'form';
            case 'TABLE': return 'table';
            case 'TR': return 'row';
            case 'TD': return 'cell';
            case 'TH': return 'columnheader';
            case 'DIALOG': return 'dialog';
            case 'FIELDSET': case 'DETAILS': return 'group';
            case 'PROGRESS': return 'progressbar';
            case 'ARTICLE': return 'article';
            case 'SECTION': return (el.hasAttribute('aria-label') || el.hasAttribute('aria-labelledby')) ? 'region' : null;
            case 'HEADER': return el.closest('article,aside,main,nav,section') ? null : 'banner';
            case 'FOOTER': return el.closest('article,aside,main,nav,section') ? null : 'contentinfo';
        }
        return null;
    };
    const role = (el) => (el.getAttribute('role') || '').split(' ')[0] || implicitRole(el);
    const byIds = (el, attr) => (el.getAttribute(attr) || '').split(/\s+/).filter(Boolean)
        .map((id) => (el.getRootNode().getElementById ? el.getRootNode().getElementById(id) : document.getElementById(id)))
        .filter(Boolean).map((n) => n.textContent).join(' ');
    // An element's <label>s, from one pass over the labels of the page.
    // `el.labels` looks the whole document over on its first read for each
    // element: asked of every candidate, that is quadratic (8000 buttons:
    // 4.3 s on the first locator call, 3 ms this way).
    let labelMap = null;
    const labelsOf = (el) => {
        if (!labelMap) {
            labelMap = new Map();
            for (const r of deep.roots()) for (const l of r.querySelectorAll('label')) {
                const c = l.control;
                if (c) { const a = labelMap.get(c); if (a) a.push(l); else labelMap.set(c, [l]); }
            }
        }
        return labelMap.get(el) || [];
    };
    const labelText = (el) => {
        const own = el.getAttribute('aria-label') || byIds(el, 'aria-labelledby');
        if (own) return own;
        // A label's own words: not the options of a select (or the text
        // of a textarea) inside it.
        const words = (l) => {
            if (!l.querySelector('select,textarea,datalist')) return l.textContent;
            const c = l.cloneNode(true);
            for (const x of c.querySelectorAll('select,textarea,datalist')) x.remove();
            return c.textContent;
        };
        const ls = labelsOf(el);
        if (ls.length) return ls.map(words).join(' ');
        return '';
    };
    const FROM_CONTENT = new Set(['button', 'link', 'heading', 'cell', 'columnheader', 'rowheader', 'option', 'tab',
        'menuitem', 'menuitemcheckbox', 'menuitemradio', 'treeitem', 'listitem', 'checkbox', 'radio', 'switch', 'row', 'tooltip']);
    const accName = (el) => {
        const l = labelText(el);
        if (l) return l;
        if (el.tagName === 'IMG' || el.tagName === 'AREA' || (el.tagName === 'INPUT' && el.type === 'image')) return el.getAttribute('alt') || el.title || '';
        if (el.tagName === 'INPUT' && ['button', 'submit', 'reset'].includes(el.type)) return el.value || el.type;
        if (FROM_CONTENT.has(role(el))) return el.innerText || el.textContent || el.title || '';
        return el.title || el.getAttribute('placeholder') || '';
    };
    const matches = (got, want) => { const g = norm(got), w = norm(want); return g === w ? 2 : (w && g.includes(w) ? 1 : 0); };
    const visible = (el) => el.getClientRects().length > 0 && deep.style(el).visibility !== 'hidden';
    // `locate` asks how one element reads (role, name, label), in these terms.
    if (spec.describe) return { role: role(spec.describe), name: accName(spec.describe), label: labelText(spec.describe) };
    const end = Date.now() + ms;
    for (;;) {
        labelMap = null;
        let found = [];
        for (const el of (spec.css ? deep.all(spec.css) : all())) {
            let score = 0, ok = true;
            const need = (s) => { if (!s) ok = false; else score += s; };
            if (spec.testid) need(['data-testid', 'data-test-id', 'data-test', 'data-qa'].some((a) => el.getAttribute(a) === spec.testid) ? 2 : 0);
            if (ok && spec.role) need(role(el) === spec.role.toLowerCase() ? 2 : 0);
            if (ok && spec.name) need(matches(accName(el), spec.name));
            if (ok && spec.label) need(matches(labelText(el), spec.label));
            if (ok && spec.placeholder) need(matches(el.getAttribute('placeholder') || el.getAttribute('aria-placeholder'), spec.placeholder));
            if (ok) found.push({ el, score: score + (visible(el) ? 20 : 0) });
        }
        // (By number, they keep the order they have without it.)
        const inert = found.length > 1 && !spec.all && spec.nth == null && deep.inert();
        if (inert) for (const f of found) if (inert(f.el)) f.score -= 10;
        // Best score first; document order among equals.
        found = found.sort((a, b) => b.score - a.score).map((f) => f.el);
        // `locate` asks for every match.
        if (spec.all) return found;
        // `near`: the match whose own part of the page (the largest
        // ancestor holding no other match) shows the text.
        if (spec.near) {
            const all = found, want = norm(spec.near);
            const own = (el) => {
                let c = el;
                for (let p = c.parentElement; p && !all.some((o) => o !== el && p.contains(o)); p = p.parentElement) c = p;
                return c;
            };
            found = found.filter((el) => norm(own(el).innerText || own(el).textContent).includes(want));
        }
        if (spec.nth !== undefined && spec.nth !== null) {
            const top = found.length ? found : [];
            const i = spec.nth < 0 ? top.length + spec.nth : spec.nth;
            if (i >= 0 && i < top.length) return top[i];
        } else if (found.length) return found[0];
        if (Date.now() >= end) {
            const desc = Object.entries(spec).map(([k, v]) => k + '=' + JSON.stringify(v)).join(' ');
            throw new Error(what + ': no element with ' + desc + ' within ' + ms + ' ms (' + found.length + ' matched; run `ax` to see the page)');
        }
        await deep.wake(50);
    }
}"#
);

/// `locate`: the locators that find this element again, most stable first
/// (test id, role and name, label, placeholder, text, CSS), each kept only
/// when the finder the op would use picks this very element on the page as
/// it is now. Inside a same-origin frame each one names it with `--frame`;
/// inside a cross-origin one there is none (`xframe`).
const LOCATE_EL: &str = crate::page_js!(
    r#"async function (el, asFrame) {
    const deep = __DEEP__;
    const byLocator = __WAIT_LOCATOR__;
    const byText = __WAIT_TEXT__;
    const byCss = __WAIT_FOR__;
    const norm = (s) => (s || '').replace(/\s+/g, ' ').trim();
    // (Taken apart: the CDP check reads Domain-dot-name spellings as commands.)
    const { escape: esc } = window.CSS;
    const finds = async (p) => { try { return (await p) === el; } catch (_) { return false; } };
    // A selector unique where the element is: its id, else the path from
    // the nearest ancestor with one (or <body>), positions where needed; in
    // a shadow root, its host's selector first (`host >>> path`).
    const cssOf = (e) => {
        const root = e.getRootNode();
        return root.host ? cssOf(root.host) + ' >>> ' + ownCss(e, root) : ownCss(e, root);
    };
    const ownCss = (e, root) => {
        const unique = (s) => { try { return root.querySelectorAll(s).length === 1; } catch (_) { return false; } };
        const id = (n) => (n.id && unique('#' + esc(n.id)) ? '#' + esc(n.id) : null);
        if (id(e)) return id(e);
        const parts = [];
        for (let n = e; n && n.nodeType === 1; n = n.parentElement) {
            if (n !== e && id(n)) { parts.unshift(id(n)); break; }
            const tag = n.tagName.toLowerCase();
            if (tag === 'body' || tag === 'html') { parts.unshift(tag); break; }
            // (A shadow root's own children have no parentElement.)
            const up = n.parentElement || n.parentNode;
            const same = up && up.children ? [...up.children].filter((c) => c.tagName === n.tagName) : [n];
            parts.unshift(same.length > 1 ? tag + ':nth-of-type(' + (same.indexOf(n) + 1) + ')' : tag);
        }
        return parts.join(' > ');
    };
    // A frame by its name or title when that is unique, else by place.
    const frameCss = (fe) => {
        const tag = fe.tagName.toLowerCase();
        const attr = ['name', 'title'].map((a) => [a, fe.getAttribute(a)]).find(([, v]) => v
            && fe.ownerDocument.querySelectorAll(tag + '[' + a + '="' + esc(v) + '"]').length === 1);
        return attr ? tag + '[' + attr[0] + '="' + esc(attr[1]) + '"]' : cssOf(fe);
    };
    // The frames from the top down to window `w`; `cut` where one is of
    // another origin (its element can't be seen from inside).
    const walk = (w) => {
        const chain = [];
        for (; w && w !== w.top; w = w.parent) {
            let fe = null;
            try { fe = w.frameElement; } catch (_) {}
            if (!fe) return { chain, cut: true };
            chain.unshift(frameCss(fe));
        }
        return { chain, cut: false };
    };
    // Asked about a frame element: the chain that names it.
    if (asFrame) {
        const up = walk(el.ownerDocument.defaultView);
        return { chain: up.cut ? null : [...up.chain, frameCss(el)] };
    }
    const up = walk(el.ownerDocument.defaultView);
    // In a frame of another origin: the locators from inside it, `xframe`
    // set (the caller names the frame from outside); deeper in, none.
    if (up.cut && up.chain.length) return { xframe: true, locators: [] };
    const chain = up.chain;
    // Words that tell the element's own part of the page from the others
    // like it: the largest ancestor whose role+name matches only it, then
    // its heading, else its first line that isn't the element's own text.
    const nearText = async (target, spec) => {
        let same = [];
        try { same = (await byLocator({ ...spec, all: true }, 0, 'locate', deep)).filter((e) => e !== target); } catch (_) {}
        if (!same.length) return null;
        let c = target;
        for (let p = c.parentElement; p && !same.some((o) => p.contains(o)); p = p.parentElement) c = p;
        if (c === target) return null;
        const own = norm(target.innerText || target.textContent);
        const heading = c.querySelector('h1,h2,h3,h4,h5,h6,[role=heading],legend,caption,figcaption,strong');
        const lines = [heading && heading.innerText, ...(c.innerText || '').split('\n')]
            .map(norm).filter((l) => l && l !== own && l.length <= 60);
        return lines[0] || null;
    };
    const out = [];
    const add = async (kind, flags, found) => {
        if (await found) out.push({ kind, flags: chain.length ? [...flags, '--frame', chain.join(' >> ')] : flags });
    };
    const testid = ['data-testid', 'data-test-id', 'data-test', 'data-qa'].map((a) => el.getAttribute(a)).find(Boolean);
    if (testid) await add('testid', ['--testid', testid], finds(byLocator({ testid }, 0, 'locate', deep)));
    const d = await byLocator({ describe: el }, 0, 'locate', deep);
    const name = norm(d.name), label = norm(d.label), placeholder = norm(el.getAttribute('placeholder'));
    if (d.role && name && name.length <= 80) {
        const n = out.length;
        await add('role', ['--role', d.role, '--name', name], finds(byLocator({ role: d.role, name }, 0, 'locate', deep)));
        // The same name elsewhere too (a card's "Add to cart"): the one
        // near its own part of the page's heading, or first words.
        if (out.length === n) {
            const text = await nearText(el, { role: d.role, name });
            if (text) {
                await add('near', ['--role', d.role, '--name', name, '--near', text],
                    finds(byLocator({ role: d.role, name, near: text }, 0, 'locate', deep)));
            }
        }
    }
    if (label && label.length <= 80) await add('label', ['--label', label], finds(byLocator({ label }, 0, 'locate', deep)));
    if (placeholder) await add('placeholder', ['--placeholder', placeholder], finds(byLocator({ placeholder }, 0, 'locate', deep)));
    const text = /^(INPUT|TEXTAREA|SELECT)$/.test(el.tagName) ? '' : norm(el.innerText);
    if (text && text.length <= 60) await add('text', ['--text', text], finds(byText(text, 0, 'locate', deep, 2)));
    const css = cssOf(el);
    await add('css', ['--selector', css], finds(byCss(css, 0, 'locate', () => deep)));
    return { locators: out, ...(up.cut ? { xframe: true } : {}), ...(__SECRET__(el) ? { secret: true } : {}) };
}"#
);

/// `locate`'s page function, `async function (el)` resolving to
/// `{locators}` (a recorder in the page calls it as elements are used).
pub fn locate_fn() -> &'static str {
    static F: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    F.get_or_init(|| {
        LOCATE_EL
            .replace("__DEEP__", DEEP)
            .replace("__WAIT_LOCATOR__", WAIT_LOCATOR)
            .replace("__WAIT_TEXT__", WAIT_TEXT)
            .replace("__WAIT_FOR__", WAIT_FOR)
            .replace("__SECRET__", secret_js!())
    })
}

/// Auto-wait by visible text: the best element whose accessible label,
/// text or value matches `text` — exact (case-insensitive) beats contains,
/// actionable elements beat plain ones, visible beats hidden. Walks open
/// shadow roots.
const WAIT_TEXT: &str = crate::page_js!(
    r#"async function (text, ms, what, deep, mode) {
    const norm = (s) => (s || '').replace(/\s+/g, ' ').trim().toLowerCase();
    const want = norm(text);
    // The longest word is the cheap pre-filter for text nodes.
    const key = want.split(' ').reduce((a, b) => (b.length > a.length ? b : a), '');
    const SKIP = new Set(['SCRIPT', 'STYLE', 'TEMPLATE', 'NOSCRIPT', 'HEAD', 'TITLE', 'META', 'LINK']);
    const ACTION = 'a,button,input,select,textarea,summary,label,option,[role],[onclick],[tabindex],[contenteditable=""],[contenteditable="true"]';
    const maxLen = want.length * 4 + 40;
    // How an element reads: what it shows and what names it. A button
    // showing "Add to cart" whose aria-label is "Add Carbon Gear to cart"
    // matches "Add to cart" by what it shows, and wins over the product card
    // around it that merely contains the phrase.
    // The first <label> of an element, from one pass over the page's labels
    // (`el.labels` scans the document per element on its first read).
    let labelMap = null;
    const firstLabel = (el) => {
        if (!labelMap) {
            labelMap = new Map();
            for (const r of deep.roots()) for (const l of r.querySelectorAll('label')) {
                const c = l.control;
                if (c && !labelMap.has(c)) labelMap.set(c, l);
            }
        }
        return labelMap.get(el);
    };
    const readings = (el) => [el.getAttribute('aria-label'), firstLabel(el) && firstLabel(el).innerText,
        el.value, el.getAttribute('placeholder'), el.getAttribute('title'), el.getAttribute('alt'),
        textLen(el) <= maxLen * 2 ? el.innerText : null];
    // The closest reading: exact, else the shortest that contains the phrase.
    const match = (el) => {
        let has = null;
        for (const raw of readings(el)) {
            if (typeof raw !== 'string') continue;
            const l = norm(raw);
            if (!l || l.length > maxLen) continue;
            if (l === want) return { exact: true, l };
            if (l.includes(want) && (!has || l.length < has.l.length)) has = { exact: false, l };
        }
        return has;
    };
    // Candidates without touching layout: parents of text nodes holding the
    // phrase (and a few small ancestors, for text split across inline
    // tags), plus elements whose label comes from attributes or a value.
    // The whole phrase is tried first; only if no text node holds it is the
    // longest word used. Walks open shadow roots; never <head>, scripts or
    // styles. Big containers (lists, tables) are never climbed into.
    const lenCache = new WeakMap();
    const textLen = (el) => {
        let n = lenCache.get(el);
        if (n === undefined) { n = (el.textContent || '').length; lenCache.set(el, n); }
        return n;
    };
    const fromText = (root, needle, out) => {
        const tw = (root.ownerDocument || root).createTreeWalker(root, NodeFilter.SHOW_TEXT);
        for (let n = tw.nextNode(); n; n = tw.nextNode()) {
            if (!n.data.replace(/\s+/g, ' ').toLowerCase().includes(needle)) continue;
            let p = n.parentElement;
            for (let up = 0; p && up < 4; up++, p = p.parentElement) {
                if (SKIP.has(p.tagName) || p.childElementCount > 12 || textLen(p) > maxLen * 2) break;
                out.add(p);
            }
        }
        for (const el of root.querySelectorAll('*')) if (el.shadowRoot) fromText(el.shadowRoot, needle, out);
        return out;
    };
    // A frame is where text is, not something to act on by its title.
    const FRAMES = new Set(['IFRAME', 'FRAME', 'OBJECT', 'EMBED']);
    const fromAttrs = (root, out) => {
        for (const el of root.querySelectorAll('[aria-label],[placeholder],[title],[alt],input,textarea,select')) if (!FRAMES.has(el.tagName)) out.add(el);
        for (const el of root.querySelectorAll('*')) if (el.shadowRoot) fromAttrs(el.shadowRoot, out);
        return out;
    };
    const candidates = (root) => {
        let out = fromText(root, want, new Set());
        if (out.size === 0 && key !== want) out = fromText(root, key, out);
        return fromAttrs(root, out);
    };
    const visible = (el) => {
        const r = el.getBoundingClientRect();
        if (!(r.width > 0 && r.height > 0)) return false;
        return el.checkVisibility ? el.checkVisibility({ visibilityProperty: true }) : true;
    };
    // Frames this script can't look into (another origin): an exact match
    // may be in one of them (a "Pay" button in a payment frame, beside a
    // "Payment details" heading here).
    const unreachable = () => deep.docs().some((d) => [...d.querySelectorAll('iframe, frame')].some((f) => {
        try { return !f.contentDocument; } catch (_) { return true; }
    }));
    // mode: 0 = say so (an "inexact" error) when the best match only
    // contains the text and frames out of reach could hold an exact one;
    // 1 = exact matches only (looking inside such a frame); 2 = take the
    // best match.
    const end = Date.now() + ms;
    for (;;) {
        labelMap = null;
        let best = null, bestScore = -1, bestExact = false, inert;
        // Every document this script reaches; for the same quality of match,
        // the top one first.
        deep.docs().forEach((d, di) => {
            for (const el of candidates(d.body || d.documentElement)) {
                if (SKIP.has(el.tagName) || FRAMES.has(el.tagName) || el.closest('head')) continue;
                const m = match(el);
                if (!m || (mode === 1 && !m.exact)) continue;
                // Visible beats everything: an exact match on a hidden element
                // must not win over the button the agent can see.
                // And what can be acted on beats what is behind a dialog.
                const shows = visible(el);
                if (shows && inert === undefined) inert = deep.inert();
                const score = (!shows ? 0 : inert && inert(el) ? 8 : 16) + (m.exact ? 4 : 0) + (el.matches(ACTION) ? 2 : 0) - m.l.length / 1000 - di / 100000;
                if (score > bestScore) { best = el; bestScore = score; bestExact = m.exact; }
            }
        });
        if (best && !bestExact && mode === 0 && unreachable()) {
            throw new Error(what + ': inexact match only for ' + JSON.stringify(text));
        }
        // A <label> stands for its control (fill/select/upload need the input).
        if (best && best.tagName === 'LABEL' && best.control) return best.control;
        if (best) return best;
        if (Date.now() >= end) throw new Error(what + ': no element with text ' + JSON.stringify(text) + ' within ' + ms + ' ms (run `ax` to see the page and act on a ref from it)');
        await deep.wake(100);
    }
}"#
);

/// A key's `text` is a character it types (Enter's is a line's end).
fn types_a_character(text: &Option<String>) -> bool {
    text.as_deref().is_some_and(|t| t != "\r")
}

/// The key and its text while `modifiers` are held. Shift on a single
/// character types its shifted form (US layout): Shift+a is "A", Shift+1 is
/// "!". With Control/Alt/Meta a key produces no text (a shortcut).
fn with_modifiers(key: String, text: Option<String>, modifiers: u32) -> (String, Option<String>) {
    let (key, text) = match (&text, modifiers & 8 != 0) {
        (Some(t), true) if t.chars().count() == 1 && t != "\r" && t != " " => {
            let shifted = shifted_char(t.chars().next().unwrap_or_default()).to_string();
            (shifted.clone(), Some(shifted))
        }
        _ => (key, text),
    };
    (key, if modifiers & (1 | 2 | 4) != 0 { None } else { text })
}

/// Key name -> (key, code, windowsVirtualKeyCode, text) for `press`.
fn key_info(name: &str) -> Option<(String, String, u32, Option<String>)> {
    let named: &[(&str, &str, u32, Option<&str>)] = &[
        ("Enter", "Enter", 13, Some("\r")),
        ("Tab", "Tab", 9, None),
        ("Escape", "Escape", 27, None),
        ("Backspace", "Backspace", 8, None),
        ("Delete", "Delete", 46, None),
        ("ArrowUp", "ArrowUp", 38, None),
        ("ArrowDown", "ArrowDown", 40, None),
        ("ArrowLeft", "ArrowLeft", 37, None),
        ("ArrowRight", "ArrowRight", 39, None),
        ("Home", "Home", 36, None),
        ("End", "End", 35, None),
        ("PageUp", "PageUp", 33, None),
        ("PageDown", "PageDown", 34, None),
        ("Space", "Space", 32, Some(" ")),
        ("Control", "ControlLeft", 17, None),
        ("Shift", "ShiftLeft", 16, None),
        ("Alt", "AltLeft", 18, None),
        ("Meta", "MetaLeft", 91, None),
    ];
    let aliases = [
        ("Esc", "Escape"),
        ("Return", "Enter"),
        ("Up", "ArrowUp"),
        ("Down", "ArrowDown"),
        ("Left", "ArrowLeft"),
        ("Right", "ArrowRight"),
        ("Ctrl", "Control"),
        ("Cmd", "Meta"),
        (" ", "Space"),
    ];
    let name = aliases.iter().find(|(a, _)| a.eq_ignore_ascii_case(name)).map(|(_, k)| *k).unwrap_or(name);
    if let Some((key, code, vk, text)) = named.iter().find(|(k, ..)| k.eq_ignore_ascii_case(name)) {
        let key = if *key == "Space" { " " } else { key };
        return Some((key.to_string(), code.to_string(), *vk, text.map(str::to_string)));
    }
    if let Some(n) = name.strip_prefix(['F', 'f']).and_then(|n| n.parse::<u32>().ok()) {
        if (1..=12).contains(&n) {
            return Some((format!("F{n}"), format!("F{n}"), 111 + n, None));
        }
    }
    let mut chars = name.chars();
    let (Some(c), None) = (chars.next(), chars.next()) else { return None };
    let upper = c.to_ascii_uppercase();
    let code = if c.is_ascii_alphabetic() {
        format!("Key{upper}")
    } else if c.is_ascii_digit() {
        format!("Digit{c}")
    } else {
        String::new()
    };
    let vk = if c.is_ascii_alphanumeric() { upper as u32 } else { 0 };
    Some((c.to_string(), code, vk, Some(c.to_string())))
}

/// The character Shift produces on a US keyboard.
fn shifted_char(c: char) -> char {
    const PLAIN: &str = "1234567890-=[]\\;',./`";
    const SHIFTED: &str = "!@#$%^&*()_+{}|:\"<>?~";
    if c.is_ascii_lowercase() {
        return c.to_ascii_uppercase();
    }
    PLAIN.chars().position(|p| p == c).and_then(|i| SHIFTED.chars().nth(i)).unwrap_or(c)
}

/// An element's text as it reads, open shadow roots included: `innerText`
/// walks the element's own children, so neither Chrome nor Lightpanda puts
/// in it what a shadow root shows (a custom element's whole content) or
/// what a slot shows from the light DOM. With no open shadow root under
/// `el` (one element walk), that `innerText` as it is. Else the elements
/// between `el` and the roots are walked in the flat tree (a host by its
/// shadow root, a slot by what is assigned to it), every other element
/// read by its own `innerText`, and the pieces joined with the line breaks
/// `innerText` puts around blocks (two around a paragraph). At most 2000
/// roots. `byTag`: which elements are blocks is told by their tag, as
/// Lightpanda's own `innerText` does (its computed `display` says `block`
/// for a button or a custom element, which Chrome and its `innerText` lay
/// out inline); else by their computed `display`.
///
/// An element on that path with 64 or more other element children and
/// only shadow hosts among them on the path (a long list with a few
/// custom elements in it) is read by ONE `innerText`, not one per child:
/// each run of hosts is found in that text between the text of the
/// children beside it, and its own text put there. A place found two ways
/// (identical rows around a host), text right beside a host, or a host's
/// light text not where it should be: the per-child walk, as before. On
/// the bench's 60,051-element page with 40 roots, 15 ms against 11 for the
/// bare `innerText` and 20-25 for the per-child walk (Chrome, in a navigera
/// session, median of 11); 4-5 ms of it is the search for roots, which no
/// faster walk changes (a tree walker, `getElementsByTagName('*')`,
/// `querySelectorAll('*')` and a child-by-child recursion: 4-8 ms each).
const FLAT_TEXT: &str = crate::page_js!(
    r#"(el, byTag) => {
  if (!el) return '';
  const MAX = 2000, hosts = [], scopes = [el];
  if (el.shadowRoot) { hosts.push(el); scopes.push(el.shadowRoot); }
  for (let i = 0; i < scopes.length && hosts.length < MAX; i++) {
    const w = document.createTreeWalker(scopes[i], 1);
    for (let n = w.nextNode(); n; n = w.nextNode()) {
      const r = n.shadowRoot;
      if (r) { hosts.push(n); scopes.push(r); if (hosts.length >= MAX) break; }
    }
  }
  if (!hosts.length) return el.innerText ?? el.textContent ?? '';
  const on = new Set();
  const up = (n) => {
    while (n && n !== el && !on.has(n)) {
      on.add(n);
      const p = n.parentNode;
      n = p && p.nodeType === 11 ? p.host : p;
    }
  };
  const assigned = (slot) => (slot.assignedNodes ? slot.assignedNodes({ flatten: true }) : []);
  for (const h of hosts) {
    up(h);
    for (const slot of h.shadowRoot.querySelectorAll('slot')) if (assigned(slot).length) up(slot);
  }
  const parts = [];
  const SKIP = new Set(['SCRIPT', 'STYLE', 'TEMPLATE', 'NOSCRIPT', 'HEAD', 'TITLE', 'META', 'LINK']);
  const BLOCK = new Set(('ARTICLE ASIDE FOOTER HEADER MAIN NAV SECTION ADDRESS CENTER DIV FIELDSET FIGCAPTION FIGURE SEARCH '
    + 'H1 H2 H3 H4 H5 H6 DL OL UL BLOCKQUOTE PLAINTEXT PRE TABLE HR SUMMARY DETAILS DIALOG MENU DD DT FORM LI TR CAPTION OPTION').split(' '));
  const INLINE = /^(inline|contents|ruby|table-cell)/, WS = /[ \t\n\r\f]+/g, BLANK = /^[ \t\n\r\f]*$/;
  const display = (n) => { try { return getComputedStyle(n).display || 'inline'; } catch { return 'inline'; } };
  const breaksOf = (n, d) => (n.tagName === 'P' ? 2 : (byTag ? BLOCK.has(n.tagName) : !INLINE.test(d)) ? 1 : 0);
  // Splice: at least this many off-path element children.
  const SPLICE_MIN = 64;
  // Does t[s, e) read as `want` (whitespace dropped from both)?
  const sameBut = (t, s, e, want) => {
    let j = 0;
    for (let i = s; i < e; i++) {
      const c = t.charCodeAt(i);
      if (c <= 32 || c === 160) continue;
      if (j >= want.length || c !== want.charCodeAt(j)) return false;
      j++;
    }
    return j === want.length;
  };
  const squeeze = (s) => s.replace(/[\s ]+/g, '');
  // Parts of n's children through n.innerText, or false (nothing pushed).
  const splice = (n) => {
    const kids = [];
    let off = 0, anyOn = false;
    for (let k = n.firstChild; k; k = k.nextSibling) {
      kids.push(k);
      if (k.nodeType !== 1) continue;
      if (on.has(k)) { if (!k.shadowRoot) return false; anyOn = true; } else off++;
    }
    if (off < SPLICE_MIN || !anyOn) return false;
    // What each child is, read when needed: 'on' (a host on the path),
    // 'none' (no parts but whitespace or breaks), 'text' (an element with
    // text: an anchor), 'bad' (text or a <br> right beside a host).
    const info = new Array(kids.length);
    const look = (i) => {
      let r = info[i];
      if (r) return r;
      const k = kids[i];
      if (k.nodeType === 3) r = BLANK.test(k.data) ? { kind: 'none' } : { kind: 'bad' };
      else if (k.nodeType !== 1 || SKIP.has(k.tagName)) r = { kind: 'none' };
      else if (k.tagName === 'BR') r = { kind: 'bad' };
      else if (on.has(k)) r = { kind: 'on' };
      else {
        const d = display(k);
        if (d === 'none') r = { kind: 'none' };
        else {
          const t = k.innerText ?? k.textContent ?? '';
          r = t ? { kind: 'text', t, br: breaksOf(k, d) } : { kind: 'none' };
        }
      }
      return (info[i] = r);
    };
    // Clusters: hosts with no text between them, each between two anchors.
    const clusters = [];
    for (let i = 0; i < kids.length; i++) {
      const ki = kids[i];
      if (ki.nodeType !== 1 || !on.has(ki) || look(i).kind !== 'on') continue;
      let a = i - 1;
      while (a >= 0 && look(a).kind === 'none') a--;
      if (a >= 0 && look(a).kind === 'bad') return false;
      let last = i, b = i + 1;
      for (;;) {
        while (b < kids.length && look(b).kind === 'none') b++;
        if (b < kids.length && look(b).kind === 'on') { last = b; b++; continue; }
        break;
      }
      if (b < kids.length && look(b).kind === 'bad') return false;
      let light = '';
      for (let j = i; j <= last; j++) if (info[j].kind === 'on') light += kids[j].innerText ?? '';
      clusters.push({ a: a >= 0 ? a : -1, b: b < kids.length ? b : -1, from: a + 1, to: b < kids.length ? b : kids.length, light: squeeze(light) });
      i = last;
    }
    const T = n.innerText;
    if (typeof T !== 'string') return false;
    const A = (c) => (c.a >= 0 ? info[c.a].t : null), B = (c) => (c.b >= 0 ? info[c.b].t : null);
    // Earliest places, then latest: one place for each cluster when they agree.
    const fw = [];
    let cur = 0;
    for (const c of clusters) {
      const at = A(c), bt = B(c);
      let got = null;
      let a = at === null ? (cur === 0 ? 0 : -1) : T.indexOf(at, cur);
      while (a >= 0) {
        const ae = at === null ? 0 : a + at.length;
        const b = bt === null ? T.length : T.indexOf(bt, ae);
        if (b < 0) break;
        if (sameBut(T, ae, b, c.light)) { got = [ae, b]; break; }
        if (at === null) break;
        a = T.indexOf(at, a + 1);
      }
      if (!got) return false;
      fw.push(got);
      cur = got[1];
    }
    cur = T.length;
    for (let ci = clusters.length - 1; ci >= 0; ci--) {
      const c = clusters[ci], at = A(c), bt = B(c);
      let got = null;
      let b = bt === null ? (cur === T.length ? T.length : -1) : cur - bt.length >= 0 ? T.lastIndexOf(bt, cur - bt.length) : -1;
      while (b >= 0) {
        let ae = 0;
        if (at !== null) {
          const a = b - at.length >= 0 ? T.lastIndexOf(at, b - at.length) : -1;
          if (a < 0) break;
          ae = a + at.length;
        }
        if (sameBut(T, ae, b, c.light)) { got = [ae, b]; break; }
        if (bt === null || b === 0) break;
        b = T.lastIndexOf(bt, b - 1);
      }
      if (!got || got[0] !== fw[ci][0] || got[1] !== fw[ci][1]) return false;
      cur = got[0];
    }
    // The ends: the first and last children with text (none of them 'bad').
    let first = 0;
    while (first < kids.length && look(first).kind === 'none') first++;
    let lastT = kids.length - 1;
    while (lastT >= 0 && look(lastT).kind === 'none') lastT--;
    if (look(first).kind === 'bad' || look(lastT).kind === 'bad') return false;
    // Children before the first text, as the walk reads them.
    let k = 0;
    const walkTo = (end) => { for (; k < end; k++) walk(kids[k], false); };
    let pos = 0;
    for (let ci = 0; ci < clusters.length; ci++) {
      const c = clusters[ci];
      if (c.a >= 0) {
        // The run of text before the cluster, from T: [its first, ..., c.a].
        const startIdx = ci === 0 ? first : clusters[ci - 1].b;
        if (ci === 0) walkTo(first);
        const s = info[startIdx];
        if (s.br) parts.push(s.br);
        parts.push(T.slice(pos, fw[ci][0]));
        if (info[c.a].br) parts.push(info[c.a].br);
        k = c.a + 1;
      }
      walkTo(c.to);
      pos = fw[ci][1];
    }
    const lc = clusters[clusters.length - 1];
    if (lc.b >= 0) {
      const s = info[lc.b];
      if (s.br) parts.push(s.br);
      parts.push(T.slice(pos));
      if (info[lastT].br) parts.push(info[lastT].br);
      k = lastT + 1;
    }
    walkTo(kids.length);
    return true;
  };
  const walk = (n, top) => {
    const type = n.nodeType;
    if (type === 3) { const d = n.data; parts.push(BLANK.test(d) ? (d ? ' ' : '') : d.replace(WS, ' ')); return; }
    if (type !== 1) return;
    const tag = n.tagName;
    if (SKIP.has(tag)) return;
    if (tag === 'BR') { parts.push('\n'); return; }
    const d = display(n);
    if (d === 'none' && !top) return;
    const breaks = top ? 0 : breaksOf(n, d);
    if (breaks) parts.push(breaks);
    if (!top && !on.has(n)) {
      parts.push(n.innerText ?? n.textContent ?? '');
    } else if (n.shadowRoot) {
      for (let k = n.shadowRoot.firstChild; k; k = k.nextSibling) walk(k, false);
    } else {
      const slotted = tag === 'SLOT' ? assigned(n) : null;
      if (slotted && slotted.length) for (const k of slotted) walk(k, false);
      else if (!splice(n)) for (let k = n.firstChild; k; k = k.nextSibling) walk(k, false);
    }
    if (breaks) parts.push(breaks);
  };
  walk(el, true);
  const out = [];
  let pending = 0, end = '';
  const trim = () => {
    const i = out.length - 1, t = out[i];
    let k = t.length;
    while (k && t.charCodeAt(k - 1) === 32) k--;
    if (k < t.length) out[i] = t.slice(0, k);
  };
  for (const p of parts) {
    if (typeof p === 'number') { if (out.length && p > pending) pending = p; continue; }
    let s = p;
    if (s.charCodeAt(0) === 32 && (pending || !out.length || end === ' ' || end === '\n')) s = s.slice(1);
    if (!s) continue;
    if (pending) { trim(); out.push(pending === 2 ? '\n\n' : '\n'); pending = 0; }
    out.push(s);
    end = s[s.length - 1];
  }
  if (out.length) trim();
  return out.join('');
}"#
);

/// FLAT_TEXT's tag on the window's copy: a hash of its source, so a newer
/// navigera never runs an older copy.
const FLAT_TEXT_V: u32 = {
    const fn fnv1a(s: &str) -> u32 {
        let b = s.as_bytes();
        let (mut h, mut i) = (0x811c_9dc5_u32, 0);
        while i < b.len() {
            h = (h ^ b[i] as u32).wrapping_mul(0x0100_0193);
            i += 1;
        }
        h
    }
    fnv1a(FLAT_TEXT)
};

/// FLAT_TEXT as a call: the function is kept on the document's window
/// (`__nvText`, tagged with [`FLAT_TEXT_V`]) and reused, warm. A script
/// sent by `Runtime.evaluate` is a new function each time and runs cold:
/// on the bench's 60,051-element page with 40 roots, 19-29 ms a call sent
/// afresh against 16-19 kept (9 calls each, Chrome, local).
fn flat_text_fn() -> String {
    format!(
        "(() => {{ const k = window.__nvText; if (typeof k === 'function' && k.v === {FLAT_TEXT_V}) return k; \
         const f = {FLAT_TEXT}; f.v = {FLAT_TEXT_V}; \
         try {{ Object.defineProperty(window, '__nvText', {{ value: f, configurable: true, enumerable: false, writable: true }}); }} catch (_) {{}} \
         return f; }})()"
    )
}

/// The kept FLAT_TEXT by name, without its 9 KB source; null where the
/// document holds no copy of this navigera's (see [`Page::flat_text`]).
/// Sending and compiling the source cost 0.31-0.37 ms of every call on a
/// 2,000-element page even with the copy kept (Chrome, local).
fn flat_text_kept() -> String {
    format!("((k) => typeof k === 'function' && k.v === {FLAT_TEXT_V} ? k : null)(window.__nvText)")
}

/// Does Enter on the focused element (through open shadow roots and
/// same-origin frames) possibly navigate? Form controls, links, buttons.
/// In a form (implicit submission, or its button) "form": the submit is
/// watched as a click's is (CLICK_PREP's `armNav`, read with [`NAV_READ`]),
/// so [`Page::press`] knows when the page handled it or the form's checks
/// held it back, and has no navigation to wait for.
/// What open shadow roots hold, for an engine whose accessibility tree leaves
/// them out (Lightpanda: neither its AX tree nor `DOM.getDocument` with
/// `pierce` reaches inside one, and `DOM.describeNode` refuses a node there,
/// so no ref can point at it either). One entry per actionable element or
/// live region: `{host, tag, role, name, value?, checked?, level?}`, `host`
/// numbering the shadow roots in document order. `scope` limits it to roots
/// under the element a selector names.
const SHADOW_AX: &str = crate::page_js!(
    r#"(scope, withFrames) => {
  const top = scope ? document.querySelector(scope) : document;
  if (!top) return [];
  const out = [];
  const squash = (s) => (s || '').replace(/\s+/g, ' ').trim();
  const bare = (node) => {
    const copy = node.cloneNode(true);
    for (const c of copy.querySelectorAll('input, select, textarea, button')) c.remove();
    return squash(copy.textContent);
  };
  const nameOf = (el) => {
    const aria = el.getAttribute('aria-label');
    if (aria && squash(aria)) return squash(aria);
    const by = el.getAttribute('aria-labelledby');
    if (by) {
      const root = el.getRootNode();
      const t = by.split(/\s+/).map((id) => root.getElementById && root.getElementById(id)).filter(Boolean).map((n) => n.textContent).join(' ');
      if (squash(t)) return squash(t);
    }
    if (/^(INPUT|SELECT|TEXTAREA)$/.test(el.tagName)) {
      const label = (el.labels && el.labels[0]) || el.closest('label');
      if (label && bare(label)) return bare(label);
      for (const a of ['placeholder', 'title']) if (el.getAttribute(a)) return squash(el.getAttribute(a));
      if (el.tagName === 'INPUT' && /^(submit|button|reset)$/i.test(el.type)) return squash(el.value);
      return '';
    }
    return squash(el.getAttribute('title') || el.textContent).slice(0, 100);
  };
  const roleOf = (el) => {
    const explicit = el.getAttribute('role');
    if (explicit) return explicit;
    const t = el.tagName;
    if (t === 'A' && el.hasAttribute('href')) return 'link';
    if (t === 'BUTTON' || t === 'SUMMARY') return 'button';
    if (t === 'SELECT') return el.multiple ? 'listbox' : 'combobox';
    if (t === 'TEXTAREA') return 'textbox';
    if (t === 'OUTPUT') return 'status';
    if (/^H[1-6]$/.test(t)) return 'heading';
    if (t === 'INPUT') {
      const ty = (el.getAttribute('type') || 'text').toLowerCase();
      if (ty === 'hidden') return null;
      return { checkbox: 'checkbox', radio: 'radio', number: 'spinbutton', range: 'slider', search: 'searchbox',
               submit: 'button', button: 'button', reset: 'button', image: 'button', file: 'button' }[ty] || 'textbox';
    }
    if (el.isContentEditable && el.hasAttribute('contenteditable')) return 'textbox';
    return null;
  };
  const hidden = (el) => {
    if (el.hidden || el.closest('[hidden], [aria-hidden="true"]')) return true;
    try { return getComputedStyle(el).display === 'none'; } catch (e) { return false; }
  };
  let hosts = 0;
  const visit = (root, host, tag, frame) => {
    for (const el of root.querySelectorAll('*')) {
      if (el.shadowRoot) visit(el.shadowRoot, ++hosts, el.localName, null);
      if (withFrames && (el.localName === 'iframe' || el.localName === 'frame') && !hidden(el)) {
        let doc = null;
        try { doc = el.contentDocument; } catch (e) {}
        if (doc && doc.documentElement) {
          const label = squash(el.getAttribute('title') || el.getAttribute('name') || el.getAttribute('src') || '');
          visit(doc, ++hosts, el.localName, label);
        }
      }
      if (host === 0 || out.length >= 200) continue;
      try {
        const role = roleOf(el);
        if (!role || hidden(el)) continue;
        const name = nameOf(el);
        const live = /^(status|alert|log)$/.test(role);
        if (live && !name) continue;
        const entry = { host, tag, role, name };
        if (frame !== null) entry.frame = frame;
        if (/^(textbox|searchbox|spinbutton|combobox|slider)$/.test(role) && el.value) entry.value = String(el.value);
        if (role === 'checkbox' || role === 'radio') entry.checked = !!el.checked;
        if (role === 'heading') entry.level = +el.tagName.slice(1) || 2;
        out.push(entry);
      } catch (e) {}
    }
  };
  visit(top, 0, '', null);
  return out;
}"#
);

const ENTER_MAY_NAVIGATE: &str = crate::page_js!(concat!(
    "(() => {\n    const e = ",
    focused_js!(),
    r#"(document.activeElement);
    if (e === null) return true;
    if (!e || e === document.body) return false;
    const nav = !!(e.form || e.closest('a[href], button, [role=button], [role=link]'));
    // A form that loads its answer in this tab (another tab, or a frame's
    // own document, is waited for as before). Only what the page is seen
    // to do decides: a submit it lets go, one it cancels, a form whose
    // checks failed; Enter in a textarea writes a line, so there only a
    // script submits. Anything else: can't be told, waited for as before.
    const f = e.form, fw = e.ownerDocument.defaultView;
    const ft = f && ((e.getAttribute('formtarget') || f.getAttribute('target') || '').toLowerCase());
    if (f && fw && fw === fw.top && (!ft || ft === '_self' || ft === '_top' || ft === '_parent')) {
        const w = fw;
        if (w.__nvNav && w.__nvNav.off) w.__nvNav.off();
        const n = { submit: null, invalid: false, planned: false, offs: [], bad: [], badN: 0 };
        const on = (v, t, fn) => { v.addEventListener(t, fn, true); n.offs.push(() => v.removeEventListener(t, fn, true)); };
        on(w, 'submit', (ev) => { if (!n.submit) n.submit = ev; });
"#,
    invalid_listener_js!(),
    r#"
        const api = w.navigation;
        if (api && api.addEventListener) {
            on(api, 'navigate', (ev) => { if (!(ev.destination && ev.destination.sameDocument)) n.planned = true; });
        }
        const F = w.HTMLFormElement && w.HTMLFormElement.prototype, submit = F && F.submit;
        if (typeof submit === 'function') {
            const mine = function () { n.planned = true; return submit.apply(this, arguments); };
            F.submit = mine;
            n.offs.push(() => { if (F.submit === mine) F.submit = submit; });
        }
        const line = e.localName === 'textarea';
        n.off = () => { for (const off of n.offs.splice(0)) off(); };
        setTimeout(n.off, 10000);
        n.verdict = () => {
            n.off();
            if (n.planned) return true;
            if (n.submit) return !n.submit.defaultPrevented;
            return n.invalid || line ? false : null;
        };
        Object.defineProperty(w, '__nvNav', { value: n, configurable: true, enumerable: false, writable: true });
        return 'form';
    }
    // Enter on a link to a fragment of its own document: armed as a
    // click's is (CLICK_PREP's `__nvHash`), and "hash" says so, for
    // `Page::press` to wait until the page's `hashchange` listeners ran.
    const a = e.closest('a[href], area[href]');
    const w = e.ownerDocument.defaultView, top = w && w.top, wn = w && w.navigation;
    // `a.href`, not `a.hash`: a link to a bare # has an empty hash.
    if (!a || !a.href.includes('#') || !wn || !wn.addEventListener) return nav;
    if (a.href.split('#')[0] !== w.location.href.split('#')[0]) return nav;
    const hash = { want: false, seen: false, end: null };
    const onNav = (ev) => { if (ev.hashChange) hash.want = true; };
    const onHash = () => { hash.seen = true; if (hash.end) hash.end(); };
    onHash.__nv = true;
    wn.addEventListener('navigate', onNav);
    w.addEventListener('hashchange', onHash);
    hash.off = () => {
        wn.removeEventListener('navigate', onNav);
        w.removeEventListener('hashchange', onHash);
        if (top.__nvHash === hash) delete top.__nvHash;
    };
    hash.pending = () => hash.want && !hash.seen;
    hash.wait = (ms) => new Promise((res) => {
        if (!hash.pending()) { hash.off(); res(true); return; }
        const t = setTimeout(() => { hash.off(); res(false); }, ms);
        hash.end = () => { clearTimeout(t); hash.off(); res(true); };
    });
    Object.defineProperty(top, '__nvHash', { value: hash, configurable: true, enumerable: false, writable: true });
    setTimeout(hash.off, 10000);
    return 'hash';
})()"#
));

fn modifier_bit(name: &str) -> Option<u32> {
    match name.to_ascii_lowercase().as_str() {
        "alt" | "option" => Some(1),
        "control" | "ctrl" => Some(2),
        "meta" | "cmd" | "command" => Some(4),
        "shift" => Some(8),
        _ => None,
    }
}

/// JS-side wait budget: a bit under the CDP command timeout, so the page's
/// own "not found" error wins the race against the transport timeout.
/// A JS expression awaiting the element `target` names (not for refs,
/// which resolve through CDP).
/// How a `--text` finder takes a match that only contains the text (see
/// WAIT_TEXT): flag it when frames out of reach could hold an exact one,
/// take exact ones only, or take the best.
#[derive(Clone, Copy, PartialEq)]
enum TextMode {
    FlagInexact = 0,
    ExactOnly = 1,
    Best = 2,
}

/// The page expression that finds `target` (a Promise of the element),
/// for the WebDriver engines, which run the same finders.
pub(crate) fn finder_js(target: &Target, wait_ms: u128, what: &str) -> String {
    finder_expr(target, wait_ms, what)
}

/// [`FILL_EL`] and [`SELECT_EL`], for the WebDriver engines.
pub(crate) const FILL_EL_JS: &str = FILL_EL;
pub(crate) const SELECT_EL_JS: &str = SELECT_EL;

/// The clickable elements of a snapshot, for the WebDriver engines.
pub(crate) fn clickables_of(snap: &Snap) -> ax::Clickables {
    clickables_from(snap)
}

fn finder_expr(target: &Target, wait_ms: u128, what: &str) -> String {
    finder_expr_in(target, wait_ms, what, TextMode::Best)
}

/// How much a browser that can't read this machine's disk is sent for one
/// upload, and how much of it in one message.
const SEND_FILES_MAX: u64 = 50_000_000;
const SEND_FILES_PART: usize = 512 * 1024;

const UPLOAD_GONE: &str = "upload: the element is gone from the page; run `ax` for fresh refs";

/// The field of an `upload`, if it takes what it is given: `count` files, or
/// a folder of that name.
const UPLOAD_FIELD: &str = r#"function (el, count, folder) {
    const no = (why) => { throw new Error('upload: ' + why); };
    if (el.localName !== 'input' || el.type !== 'file')
        no('the element is not an <input type=file> (it is <' + el.localName + '>); if it only opens the file picker, name the field behind it: --selector "input[type=file]" --file <path>');
    if (el.hasAttribute('webkitdirectory')) {
        if (!folder || count > 1) no('the file input takes one folder (`webkitdirectory`)');
    } else if (folder) no('the file input takes files, and ' + folder + ' is a folder');
    else if (count > 1 && !el.hasAttribute('multiple')) no('the file input takes one file (no `multiple`), got ' + count);
    return el;
}"#;

/// Whether an input's files are the ones known here (`[size, time of change]`
/// each) and can be read, and the type the browser gives each.
const UPLOAD_SEEN: &str = r#"async function (known) {
    const files = [...this.files];
    const same = await Promise.all(files.map((f, i) => {
        const [size, time] = known[i] || [];
        if (f.size !== size || Math.abs(f.lastModified - time) > 1) return false;
        return (size ? f.slice(0, 1) : f).arrayBuffer().then(() => true, () => false);
    }));
    return { read: files.length === known.length && same.every(Boolean), types: files.map((f) => f.type) };
}"#;

/// One more part of file `i`, kept as a blob: the browser holds it, not the
/// page's memory.
const UPLOAD_PART: &str = r#"function (i, part) {
    const text = atob(part), bytes = new Uint8Array(text.length);
    for (let k = 0; k < text.length; k++) bytes[k] = text.charCodeAt(k);
    (this[i] ||= []).push(new Blob([bytes]));
}"#;

/// Make the files of their parts and give them to the field, as the file
/// picker does: `input`, then `change`. Answers how many bytes it holds.
const UPLOAD_GIVE: &str = r#"function (parts, files) {
    if (!this.isConnected) throw new Error('upload: the field left the page while the files were being sent; run `ax` and try again');
    const w = this.ownerDocument.defaultView, list = new w.DataTransfer();
    files.forEach((f, i) => list.items.add(new w.File(parts[i] || [], f.name, { type: f.type, lastModified: f.time })));
    this.files = list.files;
    const size = [...this.files].reduce((sum, f) => sum + f.size, 0);
    this.dispatchEvent(new w.Event('input', { bubbles: true, composed: true }));
    this.dispatchEvent(new w.Event('change', { bubbles: true }));
    return size;
}"#;

/// Bytes `at` to `ends` of an input's file, as base64; none when the browser
/// can't read it.
const BRING_PART: &str = r#"async function (at, ends) {
    const reader = new FileReader(), file = this.files[0];
    const url = await new Promise((done) => {
        if (!file) return done('');
        reader.onloadend = () => done(reader.result || '');
        reader.readAsDataURL(file.slice(at, ends));
    });
    return url.slice(url.indexOf(',') + 1);
}"#;

/// A file on this machine that an `upload` hands over.
#[derive(Clone)]
struct Handed {
    /// Where it is, and its name (a link's own, not that of the file it
    /// leads to).
    path: String,
    name: String,
    size: u64,
    /// When it was last changed, in ms since 1970.
    time: i64,
    folder: bool,
}

impl Handed {
    fn of(file: &str) -> Result<Self> {
        let at = |e: std::io::Error| anyhow::anyhow!("upload: {file}: {e}");
        let given = std::path::Path::new(file);
        let path = match (given.parent(), given.file_name()) {
            (Some(folder), Some(name)) if given.is_symlink() => {
                let folder = if folder.as_os_str().is_empty() { std::path::Path::new(".") } else { folder };
                std::fs::canonicalize(folder).map_err(at)?.join(name)
            }
            _ => std::fs::canonicalize(given).map_err(at)?,
        };
        let about = std::fs::metadata(&path).map_err(at)?;
        let time = match about.modified().map_err(at)?.duration_since(std::time::UNIX_EPOCH) {
            Ok(after) => after.as_millis() as i64,
            Err(before) => -(before.duration().as_millis() as i64),
        };
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        Ok(Self { path: path.display().to_string(), name, size: about.len(), time, folder: about.is_dir() })
    }

    /// A file in this folder or below it, if one is soon found.
    fn file_in(&self) -> Option<Self> {
        let mut folders = vec![std::path::PathBuf::from(&self.path)];
        for _ in 0..100 {
            for entry in std::fs::read_dir(folders.pop()?).ok()?.flatten() {
                let kind = entry.file_type().ok()?;
                if kind.is_file() {
                    return Self::of(&entry.path().display().to_string()).ok();
                }
                if kind.is_dir() {
                    folders.push(entry.path());
                }
            }
        }
        None
    }
}

/// The document a `--frame` chain (`#outer >> #inner`, each an iframe or
/// frame by CSS in the document before) leads to, or null while it isn't
/// there. A frame of another origin can't be entered from here: that is an
/// error naming which step, for the caller to look in that frame itself.
const FRAME_DOC: &str = r#"function (chain) {
    const steps = chain.split('>>').map((s) => s.trim()).filter(Boolean);
    let doc = document;
    for (let i = 0; i < steps.length; i++) {
        const f = doc.querySelector(steps[i]);
        if (!f) return null;
        if (f.tagName !== 'IFRAME' && f.tagName !== 'FRAME')
            throw new Error('--frame ' + JSON.stringify(chain) + ': ' + JSON.stringify(steps[i]) + ' is a <' + f.tagName.toLowerCase() + '>, not a frame');
        let d = null; try { d = f.contentDocument; } catch (_) {}
        if (!d) throw new Error('--frame ' + JSON.stringify(chain) + ': another origin (navigera:xo ' + i + ' of ' + steps.length + ')');
        doc = d;
    }
    return doc.documentElement ? doc : null;
}"#;

/// The first frame element of another origin along a `--frame` chain.
const FRAME_EL: &str = r#"function (chain) {
    let doc = document;
    for (const s of chain.split('>>').map((x) => x.trim()).filter(Boolean)) {
        const f = doc.querySelector(s);
        if (!f) return null;
        let d = null; try { d = f.contentDocument; } catch (_) {}
        if (!d) return f;
        doc = d;
    }
    return null;
}"#;

/// `wait_ms`: a number, or the name of what holds it where this runs.
fn finder_expr_in(target: &Target, wait_ms: impl std::fmt::Display + Copy, what: &str, mode: TextMode) -> String {
    match target {
        // When nothing matches the frame itself, the error says so, not
        // that the element is missing.
        Target::InFrame(chain, inner) => format!(
            "(() => {{ const __nvStart = () => ({FRAME_DOC})({chain}); \
             return Promise.resolve({}).catch((e) => {{ \
               let gone = false; try {{ gone = __nvStart() === null; }} catch (_) {{}} \
               const m = String(e && e.message || e); \
               if (gone && m.includes(': no element')) \
                 throw new Error(m.slice(0, m.indexOf(': no element')) + ': no frame matches --frame ' + JSON.stringify({chain}) + ' (the element was not looked for)'); \
               throw e; }}); }})()",
            finder_expr_in(inner, wait_ms, what, mode),
            chain = json!(chain),
        ),
        Target::Selector(sel) => format!("({WAIT_FOR})({}, {wait_ms}, {}, () => {DEEP})", json!(sel), json!(what)),
        Target::Text(text) => {
            format!("({WAIT_TEXT})({}, {wait_ms}, {}, {DEEP}, {})", json!(text), json!(what), mode as u8)
        }
        Target::Locator(loc) => format!("({WAIT_LOCATOR})({}, {wait_ms}, {}, {DEEP})", json!(loc), json!(what)),
        Target::Ref(node) => format!("Promise.reject(new Error('{what}: ref {node} could not be looked up in the page (a navigera bug)'))"),
    }
}

/// `e` if the tab's session is gone (the caller says so, in its words),
/// else the caller's own error for what went wrong.
fn or_gone(e: anyhow::Error, otherwise: impl FnOnce() -> anyhow::Error) -> anyhow::Error {
    if super::client::session_gone(&e) {
        e
    } else {
        otherwise()
    }
}

/// `scheme://host[:port]` of an http(s) URL; none for `about:`, `data:`,
/// `file:` and the like, whose documents belong to the page that made them.
fn http_origin(url: &str) -> Option<String> {
    let rest =
        url.strip_prefix("https://").map(|r| ("https", r)).or_else(|| url.strip_prefix("http://").map(|r| ("http", r)));
    let (scheme, rest) = rest?;
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = host.rsplit_once('@').map(|(_, h)| h).unwrap_or(host);
    (!host.is_empty()).then(|| format!("{scheme}://{}", host.to_ascii_lowercase()))
}

/// What a navigation's `net::ERR_…` code means to the person who asked for
/// the page, with the code kept at the end for searching. `engine` names
/// the browser that refused, where that is the meaning (Lightpanda answers
/// with Chromium's codes too).
pub(crate) fn net_error(code: &str, engine: &str) -> String {
    let name = code.strip_prefix("net::").unwrap_or(code);
    let named: String;
    let meaning = match name {
        "ERR_NAME_NOT_RESOLVED" => "the host name did not resolve; a typo, or no network?",
        "ERR_CONNECTION_REFUSED" => "nothing answered on that port; is the server running?",
        "ERR_CONNECTION_RESET" | "ERR_CONNECTION_CLOSED" | "ERR_EMPTY_RESPONSE" => {
            "the server closed the connection without a page"
        }
        "ERR_CONNECTION_TIMED_OUT" | "ERR_TIMED_OUT" => "the server did not answer in time",
        "ERR_INTERNET_DISCONNECTED" | "ERR_NETWORK_CHANGED" => "the network is down or changed",
        "ERR_ADDRESS_UNREACHABLE" => "that address can't be reached from here",
        "ERR_UNSAFE_PORT" => {
            named = format!("{engine} refuses to open that port, one on its list of unsafe ports");
            &named
        }
        "ERR_INVALID_AUTH_CREDENTIALS" => "the site asks for a name and password",
        "ERR_PROXY_CONNECTION_FAILED" => "the proxy that leads out of here can't be reached",
        "ERR_TUNNEL_CONNECTION_FAILED" => "the proxy that leads out of here did not let it through to that site",
        "ERR_HTTP_RESPONSE_CODE_FAILURE" => {
            named = format!(
                "the server answered with an error status and no page; the tab now shows {engine}'s error page"
            );
            &named
        }
        "ERR_TOO_MANY_REDIRECTS" => "the page redirects in a loop",
        "ERR_BLOCKED_BY_CLIENT" => "the request was blocked by a request rule or an extension",
        "ERR_BLOCKED_BY_RESPONSE" => "the site does not allow this page to be opened this way",
        "ERR_FILE_NOT_FOUND" => "no such file",
        "ERR_INVALID_URL" => {
            named = format!("that is not a URL {engine} can open");
            &named
        }
        "ERR_ABORTED" => "the navigation was stopped before a page loaded",
        "ERR_SSL_PROTOCOL_ERROR" => "the TLS handshake with the server failed",
        n if n.starts_with("ERR_CERT_") => "the site's TLS certificate was not accepted",
        _ => "the page could not be loaded",
    };
    format!("{meaning} ({code})")
}

/// A finder's "no element … within" (the element isn't there yet).
fn not_found(e: &anyhow::Error) -> bool {
    format!("{e:#}").contains(": no element")
}

/// A `--text` finder's "only an inexact match here, and frames out of
/// reach" (see WAIT_TEXT).
fn inexact(e: &anyhow::Error) -> bool {
    format!("{e:#}").contains(": inexact match only for ")
}

/// The first line of a snapshot: the page's title and address (a login in
/// it, from a link or a person's own tab, is not for an agent to read).
fn page_line(title: &str, url: &str) -> String {
    format!("page {} {}", serde_json::to_string(title).unwrap_or_default(), crate::signin::bare(url))
}

/// The commands that ask a tab for the events navigera reads. The first,
/// Page, is required; the rest is best effort: Runtime and Log feed
/// `console` and `errors` (console calls, uncaught exceptions, failed loads,
/// CSP reports), Network feeds `network` and `network_quiet` (an engine
/// without it just never waits for data). `NAVIGERA_NO_NETWORK=1`
/// (diagnostic) leaves Network off.
pub(super) fn domains() -> impl Iterator<Item = &'static str> {
    let network = std::env::var_os("NAVIGERA_NO_NETWORK").is_none();
    ["Page.enable", "Runtime.enable", "Log.enable"].into_iter().chain(network.then_some("Network.enable"))
}

/// The page an evaluate ran in was replaced by a navigation before it
/// answered.
fn navigated_away(e: &anyhow::Error) -> bool {
    let m = format!("{e:#}");
    [
        "Inspected target navigated or closed",
        "Execution context was destroyed",
        "Cannot find context with specified id",
        "Cannot find default execution context",
    ]
    .iter()
    .any(|s| m.contains(s))
}

/// A script text's key among a document's kept functions.
fn text_key(text: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

/// One turn of the page's event loop, awaited, `max` at most (see
/// [`Page::event_loop_turn`]).
fn turn_params(max: Duration) -> Value {
    let ms = max.as_millis();
    let js =
        format!("new Promise(r => {{ {OWN_TIME} setTimeout(() => r(true), 0); setTimeout(() => r(false), {ms}); }})");
    json!({ "expression": js, "awaitPromise": true, "returnByValue": true })
}

/// Chrome refused a call on a kept global object (see [`Page::call_fn`])
/// before running anything: its document was replaced, or the object was
/// released.
fn global_gone(e: &anyhow::Error) -> bool {
    let m = format!("{e:#}");
    ["Cannot find context with specified id", "Could not find object with given id"].iter().any(|s| m.contains(s))
}

/// The element wait the page runs: the wait asked for, unless the CDP
/// command timeout is so close that the page's own "not found" (which
/// names the element) could lose the race to the transport's timeout.
fn wait_budget_ms(wait: Duration, timeout: Duration) -> u128 {
    if timeout >= wait + Duration::from_millis(500) {
        wait.as_millis().max(1)
    } else {
        timeout.as_millis().saturating_sub(250).max(1)
    }
}

/// Readable message from a CDP `exceptionDetails` (first lines of the
/// exception description, not the whole JSON blob).
/// A script that did not parse, so nothing of it ran: `eval` may try the
/// source in its next form. A SyntaxError the code threw as it ran
/// (`JSON.parse`, an invalid selector) is the code's answer and is not
/// one: the protocol tells them apart by the stack, which only code that
/// ran has. Carried as a type, not matched by text, which the page writes.
#[derive(Debug)]
pub struct DidNotParse(pub String);

impl std::fmt::Display for DidNotParse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for DidNotParse {}

/// Whether `e` says its script did not parse (see [`DidNotParse`]).
pub fn did_not_parse(e: &anyhow::Error) -> bool {
    e.chain().any(|c| c.downcast_ref::<DidNotParse>().is_some())
}

/// The error a `Runtime.evaluate` exception makes: [`DidNotParse`] for a
/// SyntaxError with no stack (the script never ran), else its message.
fn script_error(details: &Value) -> anyhow::Error {
    let message = exception_message(details);
    let ran = details.pointer("/stackTrace/callFrames").and_then(Value::as_array).is_some_and(|f| !f.is_empty());
    if !ran && details.pointer("/exception/className").and_then(Value::as_str) == Some("SyntaxError") {
        return DidNotParse(message).into();
    }
    anyhow::anyhow!("{message}")
}

fn exception_message(details: &Value) -> String {
    let description = details
        .get("exception")
        .and_then(|e| e.get("description").or_else(|| e.get("value")))
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| details.get("text").and_then(Value::as_str).unwrap_or("exception").to_string());
    // "Error: " is the class of every page error: the op's own prefix
    // already says what failed.
    let description = description.strip_prefix("Error: ").unwrap_or(&description);
    description.lines().filter(|l| !l.trim_start().starts_with("at ")).take(4).collect::<Vec<_>>().join("\n")
}

/// `node[key].value` as a string ("" when absent).
fn ax_str<'a>(node: &'a Value, key: &str) -> &'a str {
    node.get(key).and_then(|v| v.get("value")).and_then(Value::as_str).unwrap_or("")
}

/// `ax` options passed down from the protocol.
#[derive(Clone, Debug, Default)]
pub struct AxOptions {
    pub max_depth: Option<u32>,
    /// Legacy flat JSON (`[{ref, role, name, value?}]`) instead of text.
    pub json: bool,
    /// With `json`: every non-ignored node in the raw shape.
    pub all: bool,
    pub all_refs: bool,
    pub limit: usize,
    pub scope: Option<Target>,
    /// Texts, names and values uncut (`ax --full-text`).
    pub full_text: bool,
    /// Arm the change journal before a read from the DOM snapshot (see
    /// [`JOURNAL_ARM`]): what an agent's next text entry changed can then
    /// be told without reading the page again.
    pub journal: bool,
}

/// Where the mouse is and which buttons it holds (bits: 1 left, 2 right,
/// 4 middle). `mouse` moves from here and keeps buttons held across moves;
/// element clicks, hovers and drags leave it where they went.
#[derive(Clone, Copy, Debug, Default)]
pub struct Pointer {
    pub x: f64,
    pub y: f64,
    pub buttons: u8,
}

/// What `navigera cdp` got: the command's answer, and the events it
/// listened for (`dropped`: matching ones past the limit; `lagged`: any
/// events, matching or not, a burst pushed out of the queue unread).
#[derive(Debug, Default)]
pub struct RawCdp {
    pub result: Option<Value>,
    pub events: Vec<Value>,
    pub dropped: usize,
    pub lagged: u64,
}

#[derive(Clone)]
pub struct Page {
    handle: tokio::runtime::Handle,
    client: CdpClient,
    session_id: String,
    target_id: String,
    shared: Arc<Shared>,
    /// Isolated worlds navigera made in cross-origin frames: frame id ->
    /// (the frame's loader, its execution context).
    worlds: Arc<std::sync::Mutex<std::collections::HashMap<String, (String, i64)>>>,
    pointer: Arc<std::sync::Mutex<Pointer>>,
    /// Set while the tab's last command timed out (see [`STALLED_WAIT`]).
    stalled: Arc<std::sync::atomic::AtomicBool>,
    /// The navigation, by its generation, that a whole wait was in vain for
    /// (see [`NOT_ANSWERED`]).
    in_vain: Arc<std::sync::atomic::AtomicU64>,
    /// What each ref a snapshot printed was (see [`Page::refind`]).
    seen_refs: Arc<std::sync::Mutex<std::collections::HashMap<u64, SeenRef>>>,
    /// The change journal the last tree read armed (see [`JOURNAL_ARM`]):
    /// its id, when that read could be watched whole. None after a read
    /// that armed none.
    journal: Arc<std::sync::Mutex<Option<u64>>>,
    /// That read's snapshot, for the next read to patch (see
    /// [`Page::read_delta`]).
    kept: Arc<std::sync::Mutex<Option<Kept>>>,
    /// The journal an action primed (see [`JOURNAL_PRIME`]): a read after
    /// one can be patched, as can any read after a journal primed with its
    /// arming ([`Kept::rested`]).
    primed: Arc<std::sync::Mutex<Option<u64>>>,
    /// The journal of the last [`Page::pre_read`] (0: none yet).
    pre_journal: Arc<std::sync::atomic::AtomicU64>,
    /// What [`LAYOUT_TOKEN`] read when [`Page::fresh_layout`] last had the
    /// page laid out again.
    layout_token: Arc<std::sync::Mutex<Option<String>>>,
    /// The navigation generation, plus one, whose document FLAT_TEXT was
    /// last sent to, and whether to call its kept copy there by name (false
    /// once that missed: the page replaced it, so the source goes every
    /// time). See [`Page::flat_text`].
    text_fn: Arc<std::sync::Mutex<(u64, bool)>>,
    /// The navigation generation whose document holds the settle arm, plus
    /// one (0: none known); see [`SETTLE_REARM`].
    armed_generation: Arc<std::sync::atomic::AtomicU64>,
    /// The settle arm [`Page::mark_action_posted`] wrote, not yet answered,
    /// and whether it was a rearm (see [`Page::arm_answered`]).
    posted_arm: Arc<std::sync::Mutex<Option<(super::client::Posted, bool)>>>,
    /// What an action's last look at the page also reads for the state the
    /// answer reports (see [`Page::want_tail`]), and that read once made,
    /// with the connection's counts from before it was written.
    tail_also: Arc<std::sync::Mutex<Option<&'static str>>>,
    tail_read: Arc<std::sync::Mutex<Option<TailRead>>>,
    /// The last [`Page::take_tail`] found its read current and nothing the
    /// action queued still to run ([`TURN_QUIET`]).
    tail_quiet: Arc<std::sync::atomic::AtomicBool>,
    /// Whether this tab has a device metrics override (`set viewport`, `set
    /// device`, or one sent with `cdp`): Chrome then emulates for every
    /// capture, so none is asked twice at once (see [`Page::screenshot_clip`]).
    metrics: Arc<std::sync::atomic::AtomicBool>,
    /// Whether the tab is hidden, and the captures that have it drawn.
    unseen: Arc<super::frames::Unseen>,
    stood_still: Arc<StoodStill>,
    /// The top document's global object, to call navigera's own functions
    /// on (see [`Page::call_fn`]): the navigation generation it was asked
    /// for in, and its object id.
    global: Arc<std::sync::Mutex<Option<(u64, String)>>>,
    /// DevTools' `getEventListeners` as an object, with the navigation
    /// generation it was asked for in (see [`Page::kept_gel`]).
    gel: Arc<std::sync::Mutex<KeptGel>>,
    /// The top document itself, kept the same way, to ask for its event
    /// listeners (see [`Page::listeners`]).
    document: Arc<std::sync::Mutex<Option<(u64, String)>>>,
    /// A journal's prime written ahead of the action it is for, its
    /// answer not read yet (see [`Page::journal_prime`]): the journal's id.
    prime_started: Arc<std::sync::Mutex<Option<(u64, Started)>>>,
    /// The document's listeners, asked for ahead of the read that wants
    /// them (see [`Page::listeners`]).
    listeners_started: Arc<std::sync::Mutex<Option<Started>>>,
    /// The delta read of a read that will be patched, written with the
    /// listeners and the node count (see [`Page::delta_ahead`]).
    delta_started: Arc<std::sync::Mutex<Option<DeltaAhead>>>,
    /// An event loop turn asked for ahead (see [`Page::turn_start`]).
    turn_started: Arc<std::sync::Mutex<Option<Started>>>,
    /// The turn [`Page::turn_start`] was asked for is not needed: the
    /// action's last look found nothing it queued still to run.
    turn_skipped: Arc<std::sync::atomic::AtomicBool>,
    /// Where navigera's own functions are kept in the top document (see
    /// [`Page::call_fn`]).
    functions: Arc<std::sync::Mutex<KeptFns>>,
}

/// navigera's own functions in the top document (see [`Page::call_fn`]):
/// kept on an object only navigera holds (`store`, asked for with the
/// document's global object), under their text's hash, for the
/// navigation generation they belong to.
#[derive(Default)]
struct KeptFns {
    generation: u64,
    store: Option<String>,
    kept: std::collections::HashSet<u64>,
    /// The store was asked for with `getEventListeners` on it
    /// ([`FN_STORE_GEL`]).
    gel: bool,
}

/// The object navigera keeps its functions on: one of its own, with no
/// prototype, so no property a page puts on `Object.prototype` is in it.
const FN_STORE: &str = "({ __proto__: null })";

/// [`FN_STORE`] with DevTools' `getEventListeners` on it as `gel` (see
/// [`gel_js`]), asked for with `includeCommandLineAPI`: on a young
/// document whose first call is an action on an element (see
/// [`Page::gel_first`]), one evaluation instead of one more round trip
/// for the click that may follow. Nothing of the page's reaches the store,
/// and the store never reaches the page.
const FN_STORE_GEL: &str = concat!("({ __proto__: null, gel: ", gel_js!(), " })");

/// The request for the store, with [`FN_STORE_GEL`]'s `gel` or without.
fn store_params(gel: bool) -> Value {
    if gel {
        json!({ "expression": FN_STORE_GEL, "includeCommandLineAPI": true, "objectGroup": "nv-global" })
    } else {
        json!({ "expression": FN_STORE, "objectGroup": "nv-global" })
    }
}

/// What [`by_key`] throws where the store has no such function.
const FN_MISSING: &str = "navigera: the function is not kept in this document";

/// A call of `function` that keeps it on the store (the call's first
/// argument) under `key`, for [`by_key`].
fn keep_and_call(function: &str, key: u64) -> String {
    format!("function (s, ...a) {{ const f = s.k{key:x} = ({function}); return f(...a); }}")
}

/// A call of the function [`keep_and_call`] kept under `key`, without its
/// text.
fn by_key(key: u64) -> String {
    format!(
        "function (s, ...a) {{ const f = s.k{key:x}; if (typeof f !== 'function') throw new Error({}); return f(...a); }}",
        json!(FN_MISSING)
    )
}

/// The answer of a [`by_key`] call whose function was not there.
fn fn_missing(answer: &Value) -> bool {
    answer.get("exceptionDetails").is_some_and(|d| exception_message(d).contains(FN_MISSING))
}

/// A command already written to the browser, its answer still to be read
/// (see [`Page::start`]).
type Started = std::pin::Pin<Box<dyn std::future::Future<Output = Result<Value>> + Send>>;

/// A delta read written ahead (see [`Page::delta_ahead`]): the journal
/// it reads, its arguments, and its answer and its nodes' ids still to
/// read.
struct DeltaAhead {
    journal: u64,
    max: usize,
    id: u64,
    call: Started,
    nodes: Started,
}

/// A tree read's snapshot, kept with the journal armed with it.
struct Kept {
    journal: u64,
    snap: Snap,
    /// The journal was primed with its arming (see [`JOURNAL_PRIME`]'s
    /// `rest`): the next read is patched, an action before it or not.
    rested: bool,
    /// The navigation generation it was read in (taken before the journal
    /// was armed): a read after a navigation patches nothing from it.
    generation: u64,
    /// What the tree printed from it left for the next print to reuse
    /// (none when it was read ahead, never printed).
    print: Option<KeptPrint>,
}

/// A print's lines by node, what they read from elsewhere, and the
/// clickable elements it marked: the next print of a patched snapshot
/// reuses the lines of every node nothing changed in (see
/// [`ax::render_source_reusing`]).
struct KeptPrint {
    spans: ax::Spans,
    facts: domax::Facts,
    clicks: ax::Clickables,
}

/// The elements whose clickable mark, hint or text differs between two
/// reads, by backend id.
fn clicks_changed(was: &ax::Clickables, now: &ax::Clickables) -> Vec<i64> {
    let mut out: Vec<i64> = was.nodes.symmetric_difference(&now.nodes).map(|&b| b as i64).collect();
    for (a, b) in [(&was.hints, &now.hints), (&was.texts, &now.texts)] {
        out.extend(a.iter().filter(|(k, v)| b.get(k) != Some(v)).map(|(&k, _)| k as i64));
        out.extend(b.keys().filter(|k| !a.contains_key(k)).map(|&k| k as i64));
    }
    out
}

/// A journal armed in the page: its id, how many documents it watches,
/// and whether it was primed with its arming.
type Arming = Option<(u64, u64, bool)>;

/// The arming function of a journal, `(id) => …`: armed, and primed for the
/// next read, whose style rule watch then stays in the page between
/// commands. Not with `--natural` (a page can see the watch), nor with
/// `NAVIGERA_REST_PRIME=0` (to compare against).
fn arm_fn() -> &'static str {
    static FN: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    FN.get_or_init(|| {
        if rest_prime() {
            format!(
                "(id, known) => {{ const a = ({JOURNAL_ARM})(id, known); \
                 if (a && !a.broken) a.rest = ({JOURNAL_PRIME})(id, false, true, known || {{}}); return a; }}"
            )
        } else {
            JOURNAL_ARM.to_string()
        }
    })
}

/// [`JOURNAL_DELTA`] for the journal `prior`, then the arming of `id`
/// (see [`arm_fn`]), in one task: `(prior, max, id) => { d, a }`. The
/// arming takes what the delta found or checked (`known`: the documents,
/// shadow roots, sheets, form controls, the state-dependent rules'
/// matches, what is animated), as nothing runs in between: one walk of the
/// page for both. The watch on style rule writes stays in place from one
/// journal to the next; one the new journal did not take comes off.
fn delta_fn() -> &'static str {
    static FN: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    FN.get_or_init(|| {
        format!(
            "(prior, max, id) => {{ const known = {{}}; try {{ const d = ({JOURNAL_DELTA})(prior, max, known); \
             const a = ({})(id, known); return {{ d, a }}; }} finally {{ if (known.watch) known.watch.off(); }} }}",
            arm_fn()
        )
    })
}

/// Whether a journal is primed for the next read as it is armed, and
/// again after a check that answered an entry (see [`arm_fn`]).
fn rest_prime() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        !crate::browser::natural() && std::env::var("NAVIGERA_REST_PRIME").map_or(true, |v| v.trim() != "0")
    })
}

/// The check of an entry against a journal, `(id, typed) => …` (see [`JOURNAL_CHECK`]);
/// one that answers leaves the journal primed for the next read, which
/// is then patched as after an arming.
fn check_fn() -> &'static str {
    static FN: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    FN.get_or_init(|| {
        if rest_prime() {
            format!(
                "(id, typed) => {{ const r = ({JOURNAL_CHECK})(id, typed); \
                 if (r === '' || (r !== null && typeof r === 'object')) ({JOURNAL_PRIME})(id, false, true); return r; }}"
            )
        } else {
            JOURNAL_CHECK.to_string()
        }
    })
}

/// What an arming evaluation returned (see [`arm_fn`]).
fn arming_of(id: u64, a: &Value) -> Arming {
    match a.get("broken").and_then(Value::as_str) {
        Some("") => {
            let rested = a.get("rest").and_then(Value::as_str) == Some("");
            if !rested {
                if let Some(why) = a.get("rest").and_then(Value::as_str) {
                    crate::timing::log(&format!("[journal] not primed with the read: {why}"));
                }
            }
            a.get("docs").and_then(Value::as_u64).map(|docs| (id, docs, rested))
        }
        _ => None,
    }
}

/// Change journal ids, one per arming.
static JOURNAL_IDS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// The nodes [`JOURNAL_DELTA`] left, taken from the page.
const DELTA_NODES: &str = "(() => { const n = window.__nvDeltaNodes; delete window.__nvDeltaNodes; return n; })()";

/// The listener types that make a node `isClickable` in a snapshot.
const CLICK_LISTENERS: [&str; 3] = ["click", "mousedown", "mouseup"];

/// A ref as a snapshot printed it: its element's role and full name, its
/// place among the snapshot's elements of that role and name (and how many
/// there were), the scope the snapshot was taken in, and the document.
#[derive(Clone, Debug)]
struct SeenRef {
    role: String,
    name: String,
    nth: usize,
    of: usize,
    scope: Option<u64>,
    url: String,
    /// [`Page::document_id`] then.
    document: u64,
}

/// What a command on a ref that names no element answers.
pub(crate) const NO_SUCH_REF: &str =
    "no element has that ref now (the page changed since `ax`, or the number is wrong); run `ax` for fresh refs";

/// The refs one tab remembers, at most (oldest snapshot's dropped first).
const SEEN_REFS_MAX: usize = 50_000;

impl Page {
    pub fn new(
        handle: tokio::runtime::Handle,
        client: CdpClient,
        session_id: String,
        target_id: String,
        shared: Arc<Shared>,
    ) -> Self {
        let unseen = super::frames::Unseen::new(&client, &shared, &target_id, &session_id);
        Self {
            handle,
            client,
            session_id,
            target_id,
            shared,
            worlds: Default::default(),
            pointer: Default::default(),
            stalled: Default::default(),
            in_vain: Default::default(),
            global: Default::default(),
            gel: Default::default(),
            document: Default::default(),
            prime_started: Default::default(),
            listeners_started: Default::default(),
            delta_started: Default::default(),
            turn_started: Default::default(),
            turn_skipped: Default::default(),
            functions: Default::default(),
            seen_refs: Default::default(),
            journal: Default::default(),
            kept: Default::default(),
            primed: Default::default(),
            pre_journal: Default::default(),
            armed_generation: Default::default(),
            posted_arm: Default::default(),
            tail_also: Default::default(),
            tail_read: Default::default(),
            tail_quiet: Default::default(),
            metrics: Default::default(),
            unseen,
            stood_still: Default::default(),
            layout_token: Default::default(),
            text_fn: Default::default(),
        }
    }

    /// The engine keeps its first layout until a screenshot (Moli before
    /// 1.1.28, see [`super::events::LAYOUT_SHOT`]).
    pub fn layout_kept(&self) -> bool {
        self.shared.layout_mode.load(std::sync::atomic::Ordering::Relaxed) == super::events::LAYOUT_SHOT
    }

    /// Before a read of the page's boxes or text on an engine that keeps
    /// its first layout until a screenshot: lay the page out again with a
    /// 1x1 screenshot, only when the document, its DOM (a change count),
    /// its scroll or its viewport changed since the last time (it costs a
    /// layout of the whole page: 157 ms on 4,505 nodes on Moli before 1.1.28).
    /// Nothing elsewhere. True when it did.
    pub fn fresh_layout(&self, timeout: Duration) -> bool {
        if !self.layout_kept() {
            return false;
        }
        let started = std::time::Instant::now();
        let Ok(token) = self.evaluate_raw(LAYOUT_TOKEN, timeout) else { return false };
        let token = token.to_string();
        if self.layout_token.lock().unwrap().as_deref() == Some(token.as_str()) {
            return false;
        }
        if self.send("Page.captureScreenshot", super::events::layout_shot_params(), timeout).is_err() {
            return false;
        }
        crate::timing::record("layout_refresh", started);
        *self.layout_token.lock().unwrap() = Some(token);
        true
    }

    /// Remember what a snapshot's refs were (see [`Page::refind`]).
    fn remember_refs(&self, refs: &[(u64, String, String)], url: &str, scope: Option<u64>) {
        let started = std::time::Instant::now();
        self.remember_refs_inner(refs, url, scope);
        crate::timing::record("ax_remember_refs", started);
    }

    fn remember_refs_inner(&self, refs: &[(u64, String, String)], url: &str, scope: Option<u64>) {
        let document = self.document_id();
        let mut counts: std::collections::HashMap<(&str, &str), usize> = std::collections::HashMap::new();
        for (_, role, name) in refs {
            *counts.entry((role, name)).or_default() += 1;
        }
        let mut nth: std::collections::HashMap<(&str, &str), usize> = std::collections::HashMap::new();
        let mut seen = self.seen_refs.lock().unwrap();
        if seen.len() + refs.len() > SEEN_REFS_MAX {
            seen.clear();
        }
        for (id, role, name) in refs {
            let at = nth.entry((role, name)).or_default();
            seen.insert(
                *id,
                SeenRef {
                    role: role.clone(),
                    name: name.clone(),
                    nth: *at,
                    of: counts[&(role.as_str(), name.as_str())],
                    scope,
                    url: url.to_string(),
                    document,
                },
            );
            *at += 1;
        }
    }

    /// The element a stale ref stood for, found again after a re-render:
    /// on the same document and URL, among the elements of the ref's role
    /// and name (in the snapshot's scope), the one at its place, when there
    /// are as many of them as the snapshot had. Returns the new ref and how
    /// the element reads (`button "Save"`). None when that isn't certain.
    pub fn refind(&self, node: u64, timeout: Duration) -> Option<(u64, String)> {
        let seen = self.seen_refs.lock().unwrap().get(&node).cloned()?;
        if seen.document != self.document_id() || self.url(timeout).ok()? != seen.url {
            return None;
        }
        let root = match seen.scope {
            Some(scope) => scope,
            None => {
                let doc = self.send("DOM.getDocument", json!({ "depth": 0 }), timeout).ok()?;
                doc.pointer("/root/backendNodeId")?.as_u64()?
            }
        };
        let found = self
            .send(
                "Accessibility.queryAXTree",
                json!({ "backendNodeId": root, "accessibleName": seen.name, "role": seen.role }),
                timeout,
            )
            .ok()?;
        let nodes: Vec<u64> = found
            .get("nodes")?
            .as_array()?
            .iter()
            .filter(|n| n.get("ignored").and_then(Value::as_bool) != Some(true))
            .filter_map(|n| n.get("backendDOMNodeId").and_then(Value::as_u64))
            .collect();
        if nodes.len() != seen.of {
            return None;
        }
        let now = *nodes.get(seen.nth)?;
        if now == node {
            return None;
        }
        let what = format!("{} {}", seen.role, serde_json::to_string(&seen.name).unwrap_or_default());
        // The new ref is the same element: found again after the next one.
        self.seen_refs.lock().unwrap().insert(now, seen);
        Some((now, what))
    }

    pub fn target_id(&self) -> &str {
        &self.target_id
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    /// The connection and runtime this tab is driven through (for a task
    /// that follows its events, such as a screencast).
    pub fn client(&self) -> &CdpClient {
        &self.client
    }

    pub fn runtime(&self) -> &tokio::runtime::Handle {
        &self.handle
    }

    fn block_on<F: std::future::Future>(&self, fut: F) -> F::Output {
        self.handle.block_on(fut)
    }

    /// Ask the tab for the events navigera reads: the page's own, console
    /// calls and uncaught errors, log entries, and requests.
    pub async fn enable(&self) -> Result<()> {
        let session = Some(self.session_id.as_str());
        // One round trip for all of them.
        let sent = domains().map(|enable| self.client.send(enable, json!({}), session, CMD_TIMEOUT));
        futures_util::future::join_all(sent).await.swap_remove(0).map(drop)
    }

    /// Wait (at most `max`) until the page has produced two animation
    /// frames: by then a tab brought to the front has painted and takes
    /// input. Returns false on timeout (a page that can't paint).
    pub fn wait_frame(&self, max: Duration) -> bool {
        let ms = max.as_millis();
        let js = format!(
            "new Promise(r => {{ {OWN_TIME} setTimeout(() => r(false), {ms}); \
             requestAnimationFrame(() => requestAnimationFrame(() => r(true))); }})"
        );
        self.send(
            "Runtime.evaluate",
            json!({ "expression": js, "awaitPromise": true, "returnByValue": true }),
            max + Duration::from_secs(1),
        )
        .ok()
        .and_then(|r| r.pointer("/result/value").and_then(Value::as_bool))
        .unwrap_or(false)
    }

    /// Wait until the browser shows what the page has drawn, or for a
    /// second at most. Two animation frames only say that the page has drawn
    /// it: on a busy machine the picture comes later (with six browsers at
    /// once, 5 of 90 recordings on Chrome 157 ended one change short). A
    /// capture is answered from a picture that has all of it.
    pub fn wait_shown(&self) {
        // Chrome emulates for a capture under a device override, and no
        // other may be asked for before that one is answered (see
        // [`Self::screenshot_clip`]): not on a page that is too busy.
        let emulated = self.metrics.load(std::sync::atomic::Ordering::Relaxed);
        if !emulated || self.wait_frame(Duration::from_millis(250)) {
            let _ = self.screenshot_as(Duration::from_secs(1), false, Some(1));
        }
    }

    /// The browser counts the tab as hidden, and draws nothing of it: one
    /// behind another, one in a minimized window, and on a Mac with several
    /// windows the one in front, for a while after another was closed.
    pub fn is_hidden(&self) -> bool {
        self.evaluate("document.visibilityState", Duration::from_millis(250)).is_ok_and(|state| state == "hidden")
    }

    /// The tab's frames while a command runs, if nobody sees the tab: see
    /// [`super::frames::frames`].
    pub fn frames(&self, does: super::frames::Does) -> super::frames::Frames {
        super::frames::frames(&self.handle, &self.unseen, does)
    }

    /// Have the tab drawn, hidden or not. Its page is told that it is
    /// visible.
    pub fn draw(&self) -> Drawn {
        let drawn = Drawn { client: self.client.clone(), session_id: self.session_id.clone() };
        let on = json!({ "enabled": true });
        let _ = self.block_on(self.client.send_harmless(DRAW, on, Some(&self.session_id), CMD_TIMEOUT));
        drawn
    }

    /// One turn of the page's event loop: a zero-delay timer queued now,
    /// awaited. By its answer the handlers an action ran, their microtasks
    /// (framework re-renders) and the zero-delay timers they queued have
    /// run, and Chrome has sent every request they started before the
    /// answer on the same connection. False when no script could run (the
    /// page is gone or busy past `max`).
    pub fn event_loop_turn(&self, max: Duration) -> bool {
        if self.turn_skipped.swap(false, std::sync::atomic::Ordering::Relaxed) {
            return true;
        }
        let started = self.turn_started.lock().unwrap().take();
        let answer = match started {
            Some(started) => self.finish(started),
            None => self.send("Runtime.evaluate", turn_params(max), max + Duration::from_secs(1)),
        };
        answer.ok().and_then(|r| r.pointer("/result/value").and_then(Value::as_bool)).unwrap_or(false)
    }

    /// Ask for [`Self::event_loop_turn`] now, right after an action, and
    /// read it when the turn is wanted: what is read in between (the
    /// action's state) shares its round trip. [`Self::turn_drop`] forgets
    /// one nobody read.
    ///
    /// With `may_skip`, no turn is asked for when the action's last look
    /// at the page, read after its handlers and their microtasks had run,
    /// found nothing it queued still to run ([`TURN_QUIET`], taken by
    /// [`Self::take_tail`]): a request they started was sent before that
    /// look's answer, and nothing is left to start one. The turn is not
    /// free there: after a trusted click on a form whose fields were typed
    /// into, Chrome holds zero-delay timers until its next frame, up to a
    /// frame (16.7 ms) for a turn that would find nothing.
    pub fn turn_start(&self, max: Duration, may_skip: bool) {
        use std::sync::atomic::Ordering;
        let quiet = self.tail_quiet.swap(false, Ordering::Relaxed);
        if may_skip && quiet {
            *self.turn_started.lock().unwrap() = None;
            self.turn_skipped.store(true, Ordering::Relaxed);
            return;
        }
        self.turn_skipped.store(false, Ordering::Relaxed);
        let started = self.start("Runtime.evaluate", turn_params(max), max + Duration::from_secs(1));
        *self.turn_started.lock().unwrap() = Some(started);
    }

    /// Forget a turn asked for ahead and never read (see [`Self::turn_start`]).
    pub fn turn_drop(&self) {
        *self.turn_started.lock().unwrap() = None;
        self.turn_skipped.store(false, std::sync::atomic::Ordering::Relaxed);
    }

    /// Arm the change journal in the top document (see [`JOURNAL_ARM`]):
    /// its id and how many documents it watches, or None when it could
    /// not watch the page whole (it says what it could not, e.g. a style
    /// sheet of another origin).
    fn arm_journal(&self, timeout: Duration) -> Arming {
        let id = JOURNAL_IDS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let started = std::time::Instant::now();
        let r = self.call_fn(arm_fn(), &[json!(id)], false, timeout).ok();
        crate::timing::record("journal_arm", started);
        let v = r?.pointer("/result/value").cloned()?;
        let broken = v.get("broken").and_then(Value::as_str).unwrap_or("?");
        if !broken.is_empty() {
            crate::timing::log(&format!("[journal] not armed: {broken}"));
            return None;
        }
        arming_of(id, &v)
    }

    /// Take what the journal needs to judge the text entry about to run
    /// (`entry`), or to patch the read after another action (see
    /// [`JOURNAL_PRIME`]); false when it can't.
    pub fn journal_prime(&self, id: u64, entry: bool, timeout: Duration) -> bool {
        // Already primed for this journal, and not an entry: the page's
        // prime would answer '' at once (see JOURNAL_PRIME) — no round
        // trip for it. An entry re-validates its matches, so it still goes
        // to the page. The id match keeps the skip to the journal the
        // prime was for; a stale priming (a navigation since, no read
        // yet) only costs a delta attempt that falls back to a full read.
        self.prime_settled();
        if !entry && *self.primed.lock().unwrap() == Some(id) && self.journal_id() == Some(id) {
            return true;
        }
        // Written now, ahead of the action it is for, and read when the
        // next read or prime asks ([`Self::prime_settled`]): the page runs
        // it first all the same, and the action does not wait a round
        // trip for an answer it never looks at.
        if let Some(started) = self.call_fn_start(JOURNAL_PRIME, &[json!(id), json!(entry)], false, timeout) {
            *self.primed.lock().unwrap() = None;
            *self.prime_started.lock().unwrap() = Some((id, started));
            return true;
        }
        let started = std::time::Instant::now();
        let r = self.call_fn(JOURNAL_PRIME, &[json!(id), json!(entry)], false, timeout);
        crate::timing::record("journal_prime", started);
        self.prime_answered(id, r)
    }

    /// What a prime answered, kept: the journal is primed, or why not.
    fn prime_answered(&self, id: u64, r: Result<Value>) -> bool {
        let verdict = r.ok().and_then(|r| r.pointer("/result/value").and_then(Value::as_str).map(str::to_string));
        *self.primed.lock().unwrap() = verdict.as_deref().filter(|v| v.is_empty()).map(|_| id);
        match verdict.as_deref() {
            Some("") => true,
            other => {
                crate::timing::log(&format!("[journal] not primed: {}", other.unwrap_or("no answer")));
                false
            }
        }
    }

    /// The answer of a prime written ahead (see [`Self::journal_prime`]),
    /// read now if it has not been.
    fn prime_settled(&self) {
        let started = self.prime_started.lock().unwrap().take();
        if let Some((id, started)) = started {
            let answer = self.finish(started);
            self.prime_answered(id, answer);
        }
    }

    /// The journal the last tree read armed and could watch whole.
    pub fn journal_id(&self) -> Option<u64> {
        *self.journal.lock().unwrap()
    }

    /// Nothing the tree shows has changed since journal `id` was armed, but
    /// for `typed` entered into the focused text field (see
    /// [`JOURNAL_ARM`]). False when anything did, or can't be told.
    pub fn journal_unchanged(&self, id: u64, typed: &str, timeout: Duration) -> bool {
        let started = std::time::Instant::now();
        let r = self.call_fn(check_fn(), &[json!(id), json!(typed)], false, timeout);
        crate::timing::record("journal_check", started);
        let verdict = r.ok().and_then(|r| r.pointer("/result/value").and_then(Value::as_str).map(str::to_string));
        match verdict.as_deref() {
            Some("") => true,
            other => {
                crate::timing::log(&format!("[journal] read again: {}", other.unwrap_or("no answer")));
                false
            }
        }
    }

    /// What a state entry (check, select) changed, when the journal armed
    /// as `id` can prove it changed nothing else the tree shows (see
    /// [`JOURNAL_CHECK`]): each control it moved, by node id (the tree's
    /// `ref`), with its new state. Empty when it moved none; None when
    /// anything else changed, or can't be told.
    pub fn journal_restate(&self, id: u64, timeout: Duration) -> Option<Vec<(u64, Restated)>> {
        let started = std::time::Instant::now();
        let r = self.call_fn(check_fn(), &[json!(id), Value::Null], false, timeout);
        let verdict = r.ok().and_then(|r| r.pointer("/result/value").cloned());
        let changes = match verdict {
            Some(Value::String(s)) if s.is_empty() => Some(Vec::new()),
            Some(Value::Object(o)) => o.get("changes").and_then(Value::as_array).cloned(),
            other => {
                crate::timing::log(&format!(
                    "[journal] read again: {}",
                    other.as_ref().map_or("no answer".into(), Value::to_string)
                ));
                None
            }
        };
        let mut out = Vec::new();
        for (i, c) in changes?.iter().enumerate() {
            let state = match (c.get("checked").and_then(Value::as_bool), c.get("value").and_then(Value::as_str)) {
                (Some(on), _) => Restated::Checked(on),
                (None, Some(v)) => Restated::Chosen { now: v.to_string(), was: c.get("was")?.as_str()?.to_string() },
                _ => return None,
            };
            let el = self
                .send(
                    "Runtime.evaluate",
                    json!({ "expression": format!("window.__nvJournal.changed[{i}]"), "objectGroup": "nv-journal" }),
                    timeout,
                )
                .ok()?;
            let object = el.pointer("/result/objectId").and_then(Value::as_str)?.to_string();
            let node = self.send("DOM.describeNode", json!({ "objectId": object }), timeout).ok()?;
            out.push((node.pointer("/node/backendNodeId").and_then(Value::as_u64)?, state));
        }
        let _ = self.send("Runtime.releaseObjectGroup", json!({ "objectGroup": "nv-journal" }), timeout);
        crate::timing::record("journal_check", started);
        Some(out)
    }

    /// Start counting the top document's DOM changes (one observer, kept
    /// until [`Page::stop_counting_changes`]); returns the count so far.
    pub fn count_changes(&self, timeout: Duration) -> Option<u64> {
        let js = "(() => { let c = window.__nvMut; if (!c) { c = { n: 0, w: null }; \
                  c.o = new MutationObserver((r) => { c.n += r.length; const w = c.w; if (w) { c.w = null; w(); } const w2 = c.w2; if (w2) { c.w2 = null; w2(); } }); \
                  c.o.observe(document, { subtree: true, childList: true, characterData: true, attributes: true }); \
                  Object.defineProperty(window, '__nvMut', { value: c, configurable: true, enumerable: false }); } \
                  return c.n; })()";
        self.send("Runtime.evaluate", json!({ "expression": js, "returnByValue": true }), timeout)
            .ok()
            .and_then(|r| r.pointer("/result/value").and_then(Value::as_u64))
    }

    /// Wait, at most `max`, for the DOM to change past `seen` (a count from
    /// [`Page::count_changes`]). False when nothing changed in time.
    pub fn next_change(&self, seen: u64, max: Duration) -> bool {
        let js = format!(
            "new Promise((r) => {{ {OWN_TIME} const c = window.__nvMut; if (!c || c.n > {seen}) return r(true); \
             const t = setTimeout(() => {{ c.w = null; r(false); }}, {}); c.w = () => {{ clearTimeout(t); r(true); }}; }})",
            max.as_millis()
        );
        self.send(
            "Runtime.evaluate",
            json!({ "expression": js, "awaitPromise": true, "returnByValue": true }),
            max + Duration::from_secs(1),
        )
        .ok()
        .and_then(|r| r.pointer("/result/value").and_then(Value::as_bool))
        .unwrap_or(false)
    }

    /// Stop counting DOM changes (see [`Page::count_changes`]).
    pub fn stop_counting_changes(&self, timeout: Duration) {
        let js =
            "(() => { const c = window.__nvMut; if (c) { c.o.disconnect(); delete window.__nvMut; } return 0; })()";
        let _ = self.send("Runtime.evaluate", json!({ "expression": js, "returnByValue": true }), timeout);
        self.armed_generation.store(0, std::sync::atomic::Ordering::Relaxed);
    }

    /// Wait until no fetch/XHR is in flight and none started or ended for
    /// `quiet`, at most `max`. A single-page app usually renders what it
    /// fetched right after the response: reading the page earlier shows
    /// its "Loading…" placeholder. Returns at once on a page that has been
    /// quiet (typically: the agent was thinking for seconds).
    pub fn network_quiet(&self, quiet: Duration, max: Duration) -> bool {
        self.network_quiet_waited(quiet, max).0
    }

    /// [`network_quiet`], also reporting how long it waited, so a snapshot
    /// can say so (0 when it returned at once).
    pub fn network_quiet_waited(&self, quiet: Duration, max: Duration) -> (bool, Duration) {
        self.quiet_or_left(quiet, max, None)
    }

    /// [`Self::network_quiet_waited`], over at once when the tab leaves
    /// `document`: what the page fetched was not for this document's read.
    pub fn quiet_or_left(&self, quiet: Duration, max: Duration, document: Option<u64>) -> (bool, Duration) {
        let started = Instant::now();
        let deadline = started + max;
        loop {
            if document.is_some_and(|d| self.left(d)) {
                return (true, started.elapsed());
            }
            let (pending, last) = self.shared.net_state(&self.session_id);
            if pending == 0 && last.is_none_or(|last| self.seen_since(last) >= quiet) {
                return (true, started.elapsed());
            }
            if Instant::now() >= deadline {
                return (false, started.elapsed());
            }
            if pending == 0 {
                self.look_again(Duration::from_millis(10));
            } else {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }

    /// Wait on, at most `max`, while the page shows a placeholder
    /// ("Loading…", see [`SHOWS_PLACEHOLDER`]) and a request the quiet wait
    /// gave up on may still bring what goes in its place: slow data and a
    /// long poll look the same from here, and the page says which it waits
    /// for. On any other page this costs one look at it, and only while
    /// such a request is open. Returns whether the placeholder is still
    /// there, and how long this waited.
    pub fn placeholder_wait(&self, max: Duration) -> (bool, Duration) {
        let started = Instant::now();
        let open = || self.shared.may_bring_data(&self.session_id);
        if !open() || !self.shows_placeholder() {
            return (false, Duration::ZERO);
        }
        let mut quiet_from: Option<Instant> = None;
        while started.elapsed() < max {
            // The page draws the data in a task after the last answer; until
            // then a look every 100 ms finds data another request brought.
            let pause = if quiet_from.is_some() { 20 } else { 100 };
            let look_at = Instant::now() + Duration::from_millis(pause);
            while Instant::now() < look_at && (quiet_from.is_some() || open()) {
                std::thread::sleep(Duration::from_millis(5));
            }
            quiet_from = if open() { None } else { quiet_from.or_else(|| Some(Instant::now())) };
            if !self.shows_placeholder() {
                // Drawn as the response began: its end follows.
                self.wait_a_moment(|| self.shared.arriving(&self.session_id));
                return (false, started.elapsed());
            }
            if quiet_from.is_some_and(|t| self.seen_since(t) >= PLACEHOLDER_DRAW) {
                break;
            }
        }
        (true, started.elapsed())
    }

    fn shows_placeholder(&self) -> bool {
        let from = Instant::now();
        let limit = Duration::from_millis(500);
        let answer = self.block_on(self.client.send_harmless(
            "Runtime.evaluate",
            json!({ "expression": SHOWS_PLACEHOLDER.as_str(), "returnByValue": true }),
            Some(&self.session_id),
            limit,
        ));
        self.stood_still.looked(from, Instant::now());
        match answer {
            Ok(r) => r.pointer("/result/value").and_then(Value::as_bool).unwrap_or(false),
            // No answer in time: it did before, as far as is known.
            Err(_) => from.elapsed() >= limit,
        }
    }

    /// The requests a read has given up on (see [`Shared::given_up`]).
    pub fn given_up(&self, placeholder: bool, waited: Waited) -> Vec<(String, Duration)> {
        self.shared.given_up(&self.session_id, placeholder, waited, true)
    }

    /// Wait for what the page draws of an answer that came when the wait was
    /// over (after `since`), or that no wait counts: the rest of it, for a
    /// second at most, and a moment to draw it. Returns how long that took,
    /// zero when there was none.
    pub fn late_answer(&self, since: Option<Instant>) -> Duration {
        let started = Instant::now();
        let mut waited = false;
        loop {
            let (coming, ended) = self.shared.late_answer(&self.session_id, since);
            let left = ended.map_or(Duration::ZERO, |ended| PLACEHOLDER_DRAW.saturating_sub(self.seen_since(ended)));
            let over =
                self.seen_since(started) >= Duration::from_secs(1) || started.elapsed() >= Duration::from_secs(2);
            if (!coming && left.is_zero()) || over {
                return if waited { started.elapsed() } else { Duration::ZERO };
            }
            waited = true;
            self.look_again(Duration::from_millis(5));
        }
    }

    /// Wait on after a slow answer of the page's own that came less than
    /// `quiet` ago, as [`Self::network_quiet`] does after a quick one, at most
    /// `max` (see [`Shared::slow_answer_goes_on`]). Whether nothing is left
    /// to come, and how long it took: zero when there was no such answer.
    pub fn slow_answer_settled(&self, quiet: Duration, max: Duration) -> (bool, Duration) {
        let started = Instant::now();
        while self.shared.slow_answer_goes_on(&self.session_id, quiet, |at| self.seen_since(at)) {
            if self.seen_since(started) >= max || started.elapsed() >= max * 2 {
                return (false, started.elapsed());
            }
            self.look_again(Duration::from_millis(10));
        }
        (true, started.elapsed())
    }

    /// See [`Shared::pictures`].
    pub fn pictures(&self) -> Vec<String> {
        self.shared.pictures(&self.session_id)
    }

    /// For a page that shows now what it was loading: the browser's word that
    /// the request was answered can be a moment behind. Waits for it, up to
    /// 100 ms.
    pub fn wait_answered(&self) {
        self.wait_a_moment(|| !self.shared.given_up(&self.session_id, false, Waited::default(), false).is_empty());
    }

    /// Waits while `open`, for [`PLACEHOLDER_DRAW`] at most, not counting the
    /// time that everything stood still ([`StoodStill`]), nor what a slow
    /// machine takes longer for each look: this wait is a short one.
    fn wait_a_moment(&self, open: impl Fn() -> bool) {
        let started = Instant::now();
        while open() && started.elapsed() < PLACEHOLDER_DRAW + self.stood_still.since(started, StoodStill::LOOK) {
            self.look_again(Duration::from_millis(5));
        }
    }

    /// Sleeps for `pause` and then asks the page for nothing: what the browser
    /// had to say before is here with the answer, and how long that took says
    /// whether it stood still ([`StoodStill`]). Waits 500 ms for it at most.
    fn look_again(&self, pause: Duration) {
        let nothing = json!({ "expression": "0", "returnByValue": true });
        let limit = Duration::from_millis(500);
        let from = Instant::now();
        std::thread::sleep(pause);
        let ask = self.client.send_harmless("Runtime.evaluate", nothing, Some(&self.session_id), limit);
        let _ = self.block_on(ask);
        self.stood_still.looked(from, Instant::now());
    }

    /// The time since `start`, without what nothing moved in ([`StoodStill`]).
    fn seen_since(&self, start: Instant) -> Duration {
        start.elapsed().saturating_sub(self.stood_still.since(start, StoodStill::LONG))
    }

    /// The wait after an action's own requests, ended on proof instead of
    /// time. Once nothing is in flight, a page whose DOM changed since the
    /// action (see [`Page::mark_action`]) and that then ran a frame and a
    /// post-paint task with no new request is done rendering what the
    /// action fetched; waiting out the rest of `quiet` only delays the
    /// report. Falls back to the quiet window when the proof does not come
    /// (a response the page does not render, or work that starts a request
    /// past the frame), and at once in a hidden tab: no frame runs there,
    /// and a user's browser (launched without navigera's flags) throttles
    /// its timers, so the proof's own timeout would cost more than the
    /// window. Returns like [`Page::network_quiet_waited`].
    ///
    /// Over at once when the tab leaves `document`, as
    /// [`Page::quiet_or_left`] is.
    pub fn action_settle_wait(&self, quiet: Duration, max: Duration, document: u64) -> (bool, Duration) {
        let out = self.action_settle_wait_inner(quiet, max, document);
        self.settle_unhook();
        out
    }

    /// Put back the page's own timer functions that [`Page::mark_action`]
    /// wrapped for the settle proof, once no proof will need them: site
    /// scripts (bot checks among them) can tell a wrapped `setTimeout`
    /// from a native one.
    ///
    /// Written without waiting for the answer (nothing reads it): the
    /// renderer runs it before any later `Runtime` command on this tab,
    /// and the next action's arm unhooks first anyway. An op's reply no
    /// longer waits a round trip for it.
    pub fn settle_unhook(&self) {
        self.client.post_harmless(
            "Runtime.evaluate",
            json!({ "expression": SETTLE_UNHOOK, "returnByValue": true }),
            Some(&self.session_id),
        );
    }

    fn action_settle_wait_inner(&self, quiet: Duration, max: Duration, document: u64) -> (bool, Duration) {
        let started = std::time::Instant::now();
        let deadline = started + max;
        // A request that starts during the proof (a fetch the page defers
        // past the first drain) is drained and proven again, a few times;
        // the proof failing without new traffic falls to the plain window.
        let mut rounds = 0;
        'retry: loop {
            loop {
                if self.left(document) {
                    return (true, started.elapsed());
                }
                let (pending, _) = self.shared.net_state(&self.session_id);
                if pending == 0 {
                    break;
                }
                if std::time::Instant::now() >= deadline {
                    return (false, started.elapsed());
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            let (seq0, _) = self.shared.net_seq_pending(&self.session_id);
            let ms = quiet.as_millis();
            // The floor gives work the last response set off a moment to
            // start: it counts from that response, so a request that went
            // quiet long ago (a held long-poll left out of the count) does
            // not pay it again.
            let since_last = self.shared.net_state(&self.session_id).1.map_or(quiet, |t| t.elapsed());
            let floor = settle_floor(quiet).saturating_sub(since_last).as_millis();
            let js = format!(
                "new Promise((r) => {{ const c = window.__nvMut; \
             if (!c || !c.T || document.visibilityState !== 'visible') return r(false); \
             const {{ st, ct, raf }} = c.T; \
             let proved = false; let floor = false; \
             const t = st.call(window, () => {{ c.e = null; r(false); }}, {ms}); \
             const probe = () => raf.call(window, () => {{ const ch = new MessageChannel(); \
               ch.port1.onmessage = () => {{ proved = true; maybe(); }}; ch.port2.postMessage(1); }}); \
             const maybe = () => {{ if (!(proved && floor)) return; \
               if (c.p && c.p.size) {{ proved = false; c.e = probe; return; }} \
               ct.call(window, t); r(true); }}; \
             st.call(window, () => {{ floor = true; maybe(); }}, {floor}); \
             if (c.n > c.a) probe(); else c.w2 = probe; }})"
            );
            let proved = self
                .send(
                    "Runtime.evaluate",
                    json!({ "expression": js, "awaitPromise": true, "returnByValue": true }),
                    quiet + Duration::from_secs(1),
                )
                .ok()
                .and_then(|r| r.pointer("/result/value").and_then(Value::as_bool))
                .unwrap_or(false);
            // A request the page started before the proof answered (the
            // fetch a short timer runs just before the frame) was sent ahead
            // of that answer, but the watcher may not have counted it yet.
            self.shared.caught_up(&self.client, Duration::from_millis(250));
            let (seq1, pending1) = self.shared.net_seq_pending(&self.session_id);
            if proved && seq0 == seq1 && pending1 == 0 {
                return (true, started.elapsed());
            }
            rounds += 1;
            if (seq1 == seq0 && pending1 == 0) || rounds >= 8 || std::time::Instant::now() >= deadline {
                break 'retry;
            }
        }
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            return (false, started.elapsed());
        }
        let (ok, _) = self.quiet_or_left(quiet, left, Some(document));
        (ok, started.elapsed())
    }

    /// Whether the next snapshot may skip the quiet wait: a `wait` already
    /// synced with this tab and no new request has started since. A request
    /// the wait itself was waiting for may still sit in the in-flight set
    /// while its finish event is on its way (the DOM already shows its
    /// data — that is what the wait matched), so this gives it a moment to
    /// clear; a request genuinely still in flight outlasts the drain and
    /// the snapshot waits as usual.
    pub fn quiet_synced(&self) -> bool {
        let Some(synced_seq) = self.shared.synced_seq(&self.session_id) else {
            return false;
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(250);
        loop {
            let (seq, pending) = self.shared.net_seq_pending(&self.session_id);
            if seq != synced_seq {
                return false;
            }
            if crate::cdp::events::skip_quiet_wait(Some(synced_seq), seq, pending) {
                return true;
            }
            if std::time::Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    /// An action is about to run here (see [`Shared::mark_action`]).
    pub fn mark_action(&self) {
        self.arm_answered();
        self.login_window_gone();
        let generation = self.nav_generation();
        self.shared.mark_action(&self.session_id, generation);
        // Baseline the DOM-change count and start counting short timers
        // for the settle proof (see [`SETTLE_ARM`]). Harmless to a crash
        // retry: it only wraps the page's timer functions, again on a rerun.
        let arm = |expression| {
            let ask = arm_and_look(expression);
            let wait = Duration::from_millis(500);
            let call = self.client.send_harmless("Runtime.evaluate", ask, Some(&self.session_id), wait);
            self.no_arm(&self.block_on(call))
        };
        let (expression, rearm) = self.arm_expression(generation);
        if !rearm || arm(expression) {
            arm(SETTLE_ARM);
        }
        self.armed_generation.store(generation + 1, std::sync::atomic::Ordering::Relaxed);
    }

    /// [`Page::mark_action`] for an action whose first commands here are
    /// `Runtime` ones (a click's look at its element), which the renderer
    /// runs after the arm: the arm is written without waiting, and
    /// [`Page::arm_answered`], called before the action's first `Input`
    /// command, reads its answer, which is in by then. The arm stops
    /// costing a round trip of its own, and a rearm that finds no arm
    /// still gets the whole one before the press, as with `mark_action`.
    pub fn mark_action_posted(&self) {
        self.arm_answered();
        let generation = self.nav_generation();
        self.shared.mark_action(&self.session_id, generation);
        let (expression, rearm) = self.arm_expression(generation);
        let posted = self.client.post_kept("Runtime.evaluate", arm_and_look(expression), Some(&self.session_id));
        *self.posted_arm.lock().unwrap() = Some((posted, rearm));
        self.armed_generation.store(generation + 1, std::sync::atomic::Ordering::Relaxed);
    }

    /// Input is next, and Chrome's window for a login takes all of it: wait
    /// until none is over the page (see [`super::login_window`]). True when
    /// there was one. Asks the page only while a request is unanswered.
    fn login_window_gone(&self) -> bool {
        self.block_on(super::login_window::gone(&self.client, &self.shared, &self.session_id))
    }

    /// The answer to the arm [`Page::mark_action_posted`] wrote, if one is
    /// still unread: waited for up to 500 ms, as `mark_action` waits. Its
    /// commands to another renderer (an element in a cross-origin frame)
    /// may be answered first; this wait keeps the press after the arm
    /// there too. A rearm that found no arm in the document (-1) sends the
    /// whole of [`SETTLE_ARM`] now.
    pub fn arm_answered(&self) {
        let Some((posted, rearm)) = self.posted_arm.lock().unwrap().take() else {
            return;
        };
        let answer = self.block_on(posted.answer(Duration::from_millis(500)));
        if self.no_arm(&answer) && rearm {
            let _ = self.block_on(self.client.send_harmless(
                "Runtime.evaluate",
                json!({ "expression": SETTLE_ARM, "returnByValue": true }),
                Some(&self.session_id),
                Duration::from_millis(500),
            ));
        }
    }

    /// The action about to run here may read `[location.href,
    /// document.title, also]` with its last look at the page (a click's
    /// look at where its press arrived), so that the state its answer
    /// reports needs no round trip of its own (see [`Page::take_tail`]).
    /// `also` is an expression; one that throws gives null.
    pub fn want_tail(&self, also: &'static str) {
        *self.tail_also.lock().unwrap() = Some(also);
        *self.tail_read.lock().unwrap() = None;
        self.tail_quiet.store(false, std::sync::atomic::Ordering::Relaxed);
    }

    /// What the last look read for [`Page::want_tail`], if the connection
    /// has carried nothing since that read was written: no other command,
    /// and no event of any tab (a navigation, a request, a dialog, a log
    /// line: anything the page did since). Otherwise None, and the caller
    /// reads the page as it would have.
    ///
    /// Also keeps, for [`Page::turn_start`], whether that read found
    /// nothing the action queued still to run; false when there is no
    /// current read.
    pub fn take_tail(&self) -> Option<Value> {
        use std::sync::atomic::Ordering;
        self.tail_also.lock().unwrap().take();
        self.tail_quiet.store(false, Ordering::Relaxed);
        let (before, read, quiet) = self.tail_read.lock().unwrap().take()?;
        let current = self.client.commands_sent() == before[0] + 1 && self.client.events_sent() == before[1];
        self.tail_quiet.store(current && quiet, Ordering::Relaxed);
        current.then_some(read)
    }

    /// The expression [`Page::want_tail`] adds to a look, if one is wanted.
    fn tail_expression(&self) -> Option<String> {
        let also = (*self.tail_also.lock().unwrap())?;
        Some(tail_js(also))
    }

    /// What an [`arm_and_look`] answered: true from a rearm that found no
    /// arm. Whether the tab is hidden is kept for its frames.
    fn no_arm(&self, answer: &Result<Value>) -> bool {
        let Some(said) = answer.as_ref().ok().and_then(|r| r.pointer("/result/value")) else { return false };
        if let Some(hidden) = said.get(1).and_then(Value::as_bool) {
            self.unseen.saw(hidden);
        }
        said.get(0).and_then(Value::as_i64) == Some(-1)
    }

    /// The arm to send: the whole of [`SETTLE_ARM`] in a document that may
    /// not have it yet, else [`SETTLE_REARM`] (true). The navigation
    /// generation can trail a new document by an event; a rearm sent there
    /// finds no arm and says so (-1), and a proof without one waits the
    /// plain window.
    fn arm_expression(&self, generation: u64) -> (&'static str, bool) {
        if self.armed_generation.load(std::sync::atomic::Ordering::Relaxed) == generation + 1 {
            (SETTLE_REARM, true)
        } else {
            (SETTLE_ARM, false)
        }
    }

    /// [`Page::mark_action`] for an action that is itself a `Runtime`
    /// command on this session (`eval`): the arm is written without waiting
    /// for its answer, and the renderer runs it before the command written
    /// after it. Half the round trips of a short eval. Not for an action
    /// that starts with an `Input` command, which the browser process
    /// handles and may deliver to the page before the arm has run.
    pub fn mark_action_pipelined(&self) {
        self.arm_answered();
        let generation = self.nav_generation();
        self.shared.mark_action(&self.session_id, generation);
        let (expression, _) = self.arm_expression(generation);
        self.client.post_harmless(
            "Runtime.evaluate",
            json!({ "expression": expression, "returnByValue": true }),
            Some(&self.session_id),
        );
        self.armed_generation.store(generation + 1, std::sync::atomic::Ordering::Relaxed);
    }

    /// The last action's own requests have started, with no navigation
    /// since (see [`Shared::action_traffic_seen`]).
    pub fn action_traffic_seen(&self) -> bool {
        self.shared.action_traffic_seen(&self.session_id, self.nav_generation())
    }

    /// A `wait` just succeeded on this tab: remember when, for the next
    /// snapshot's skip check.
    pub fn mark_quiet_synced(&self) {
        self.shared.mark_network_synced(&self.session_id);
    }

    pub(crate) fn send(&self, method: &str, params: Value, timeout: Duration) -> Result<Value> {
        if method.starts_with("Input.") {
            self.shared.login_windows.input(&self.session_id);
        }
        let params = match method {
            "Input.dispatchMouseEvent" | "Input.dispatchDragEvent" => self.with_held(params),
            _ => params,
        };
        self.send_as(method, params, timeout, false)
    }

    /// The modifiers that `keydown` holds in the session, as bits.
    fn held_modifiers(&self) -> u32 {
        self.shared.held_keys(&self.session_id).iter().fold(0, |bits, (_, bit)| bits | bit)
    }

    /// An event of the mouse, with the modifiers held while it comes.
    fn with_held(&self, mut params: Value) -> Value {
        match self.held_modifiers() {
            0 => {}
            held => params["modifiers"] = json!(held),
        }
        params
    }

    /// A quick look at the page (see [`HELD_BACK`]).
    fn glance(&self, params: Value, timeout: Duration) -> Result<Value> {
        self.send_as("Runtime.evaluate", params, timeout, true)
    }

    fn send_as(&self, method: &str, params: Value, timeout: Duration, glance: bool) -> Result<Value> {
        use std::sync::atomic::Ordering;
        self.can_ask(method)?;
        let timeout = self.at_most(timeout);
        let res = self.send_once(method, params, timeout, glance);
        match &res {
            Ok(_) => {
                self.stalled.store(false, Ordering::SeqCst);
                self.note_metrics(method);
            }
            Err(e) => self.note_stall(method, timeout, e),
        }
        res
    }

    /// `method`, asked with `timeout`, failed with `e`: the tab stalled, if
    /// there was no answer in its whole time (see [`STALLED_WAIT`]). Not when
    /// the browser held it back for the next page: that site is slow, not the
    /// tab. Nor when the op was all but over, with no time for an answer.
    fn note_stall(&self, method: &str, timeout: Duration, e: &anyhow::Error) {
        let unanswered = format!("{e:#}").contains(super::client::NO_ANSWER);
        let op_over = within(Duration::MAX) <= Duration::from_millis(1);
        let cut = op_over && timeout < Duration::from_secs(1);
        if unanswered && !cut && !(asks_the_page(method) && self.held()) {
            self.stalled.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }

    /// The page left the last command to it unanswered, and not because the
    /// next page is awaited: most often a script of its own keeps it busy.
    pub fn hangs(&self) -> bool {
        self.stalled.load(std::sync::atomic::Ordering::SeqCst) && !self.held()
    }

    /// `timeout`, or less where the tab's last command went unanswered (see
    /// [`STALLED_WAIT`]) or the op under way has less left.
    fn at_most(&self, timeout: Duration) -> Duration {
        let stalled = self.stalled.load(std::sync::atomic::Ordering::SeqCst);
        within(if stalled { timeout.min(STALLED_WAIT) } else { timeout })
    }

    /// Whether the browser asks the page nothing while the next one's site
    /// has not answered, as Chrome does. The other engines may answer.
    pub fn holds_back(&self) -> bool {
        !self.shared.is_single_target() && !matches!(self.shared.engine_name(), "Moli" | "Obscura")
    }

    /// An error if the browser would hold `method` back until the site of the
    /// next page answers, and a whole wait for that was in vain: said at
    /// once, and the page that comes in the end doesn't get a script meant
    /// for this one.
    fn can_ask(&self, method: &str) -> Result<()> {
        if asks_the_page(method) && self.holds_back() && self.waited_in_vain() {
            bail!("{NOT_ANSWERED}");
        }
        Ok(())
    }

    /// The next page is awaited: what the one before it is asked now, the
    /// browser holds back until the site has answered.
    fn held(&self) -> bool {
        self.holds_back() && self.shared.nav_state(&self.session_id).awaited_since().is_some()
    }

    /// What `expression` gives, for a note of navigera's own that nobody
    /// waits for: None where the page doesn't say it at once.
    pub fn aside(&self, expression: &str) -> Option<Value> {
        if self.held() || self.hangs() {
            return None;
        }
        let params = json!({ "expression": call_if_function(expression), "returnByValue": true });
        let said = self.client.send("Runtime.evaluate", params, Some(&self.session_id), ASIDE);
        self.block_on(said).ok()?.pointer("/result/value").cloned()
    }

    /// The address and the title of the document the tab shows, as the
    /// browser has them in the tab's history. It answers that itself, also
    /// while the page can't.
    pub fn shown(&self) -> Option<(String, String)> {
        let history = self.client.send("Page.getNavigationHistory", json!({}), Some(&self.session_id), KNOWN_BY);
        let history = self.block_on(history).ok()?;
        let at = history["currentIndex"].as_u64().and_then(|at| usize::try_from(at).ok())?;
        let entry = history["entries"].get(at)?;
        let text = |key: &str| entry[key].as_str().unwrap_or_default().to_string();
        Some((text("url"), text("title")))
    }

    /// The tab still waits for the site of its next page, and a wait for that
    /// ended at its limit.
    pub fn waited_in_vain(&self) -> bool {
        let nav = self.shared.nav_state(&self.session_id);
        nav.awaited_since().is_some() && nav.generation == self.in_vain.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// [`Page::send`] for a large result read straight into the caller's
    /// types (see [`CdpClient::send_raw`]).
    fn send_raw(&self, method: &str, params: Value, timeout: Duration) -> Result<RawResult> {
        use std::sync::atomic::Ordering;
        self.can_ask(method)?;
        let timeout = self.at_most(timeout);
        let res = self.block_on(self.client.send_raw(method, params, Some(&self.session_id), timeout));
        match &res {
            Ok(_) => self.stalled.store(false, Ordering::SeqCst),
            Err(e) => self.note_stall(method, timeout, e),
        }
        res
    }

    /// Keeps [`Page::metrics`] after a call this tab answered.
    fn note_metrics(&self, method: &str) {
        let on = match method {
            "Emulation.setDeviceMetricsOverride" => true,
            "Emulation.clearDeviceMetricsOverride" => false,
            _ => return,
        };
        self.metrics.store(on, std::sync::atomic::Ordering::Relaxed);
    }

    fn send_once(&self, method: &str, params: Value, timeout: Duration, glance: bool) -> Result<Value> {
        if !matches!(method, "Runtime.evaluate" | "Runtime.callFunctionOn") {
            if method.starts_with("Input.") {
                self.shared.action_acts(&self.session_id);
            }
            return self.block_on(self.client.send(method, params, Some(&self.session_id), timeout));
        }
        // A script still running in a document a navigation replaced is
        // normally failed by Chrome ("Execution context was destroyed"), and
        // the op looks again on the new page. Sometimes no answer ever comes
        // (seen on macOS); don't wait out the whole timeout for one: a second
        // after the new document committed, give up on the old one the same
        // way.
        let generation = self.nav_generation();
        self.block_on(async {
            let call = self.client.send(method, params, Some(&self.session_id), timeout);
            tokio::pin!(call);
            loop {
                tokio::select! {
                    r = &mut call => return r,
                    _ = tokio::time::sleep(Duration::from_millis(100)) => {
                        let nav = self.shared.nav_state(&self.session_id);
                        if glance && nav.awaited_since().is_some_and(|t| t.elapsed() >= HELD_BACK) {
                            bail!("Inspected target navigated or closed: {NOT_ANSWERED}");
                        }
                        if nav.generation > generation
                            && nav.committed_at.is_some_and(|t| t.elapsed() >= ABANDON_AFTER_COMMIT)
                        {
                            bail!(
                                "Inspected target navigated or closed: the page was replaced while {method} ran \
                                 and the old one never answered"
                            );
                        }
                    }
                }
            }
        })
    }

    /// `navigera cdp`: `method` (when given) with `params` on this tab's
    /// session, or on the browser's own connection with `browser`; then
    /// the events `listen` names (`Domain.event`, `Domain.*`) for `wait`:
    /// this tab's, or every session's with `browser`. Listening starts
    /// before the command is sent, so its own events are caught. At most
    /// `max_events` are kept; the rest are counted in `dropped`.
    #[allow(clippy::too_many_arguments)]
    pub fn raw_cdp(
        &self,
        method: Option<&str>,
        params: Value,
        browser: bool,
        listen: &[String],
        wait: Duration,
        max_events: usize,
        timeout: Duration,
    ) -> Result<RawCdp> {
        let mut rx = (!listen.is_empty()).then(|| self.client.subscribe());
        let session = (!browser).then_some(self.session_id.as_str());
        let result = match method {
            Some(m) => {
                let r = self.block_on(self.client.send(m, params, session, timeout))?;
                if !browser {
                    self.note_metrics(m);
                }
                Some(r)
            }
            None => None,
        };
        let (mut events, mut dropped, mut lagged) = (Vec::new(), 0usize, 0u64);
        if let Some(rx) = rx.as_mut() {
            let wanted = |name: &str| {
                listen.iter().any(|l| match l.strip_suffix(".*") {
                    Some(domain) => name.split_once('.').is_some_and(|(d, _)| d == domain),
                    None => l == name,
                })
            };
            let deadline = tokio::time::Instant::now() + wait;
            self.block_on(async {
                use tokio::sync::broadcast::error::RecvError;
                loop {
                    match tokio::time::timeout_at(deadline, rx.recv()).await {
                        Ok(Ok(event)) => {
                            let name = event["method"].as_str().unwrap_or("");
                            let ours = browser || event["sessionId"].as_str() == session;
                            if ours && wanted(name) {
                                if events.len() < max_events {
                                    events.push(event);
                                } else {
                                    dropped += 1;
                                }
                            }
                        }
                        Ok(Err(RecvError::Lagged(n))) => lagged += n,
                        Ok(Err(RecvError::Closed)) | Err(_) => break,
                    }
                }
            });
        }
        Ok(RawCdp { result, events, dropped, lagged })
    }

    /// The same command with each of `all`, written together: they wait for
    /// one round trip, not for one each.
    pub fn send_all(&self, method: &str, all: impl Iterator<Item = Value>, timeout: Duration) -> Vec<Result<Value>> {
        let session = Some(self.session_id.as_str());
        let posted: Vec<_> = all.map(|params| self.client.post_kept(method, params, session)).collect();
        posted.into_iter().map(|posted| self.block_on(posted.answer(timeout))).collect()
    }

    /// Send one CDP command to this tab's session.
    pub fn send_cdp(&self, method: &str, params: Value, timeout: Duration) -> Result<Value> {
        self.send(method, params, timeout)
    }

    /// Evaluate a JS expression; the result comes back by value in one round
    /// trip. Bare arrow functions are invoked; IIFEs and plain expressions
    /// evaluate to their value.
    pub fn evaluate(&self, expression: &str, timeout: Duration) -> Result<Value> {
        self.evaluate_raw(&call_if_function(expression), timeout)
    }

    /// [`Self::evaluate`] for a read of the page as it is. Asked just as the
    /// page is replaced, the browser refuses: then the page that comes is
    /// asked, once it is there.
    pub fn read_page(&self, expression: &str, timeout: Duration) -> Result<Value> {
        let asked = Instant::now();
        let e = match self.evaluate(expression, timeout) {
            Err(e) => e,
            read => return read,
        };
        let refused = self.is_loading() && asked.elapsed() < Duration::from_secs(2);
        let in_vain = format!("{e:#}").contains(NOT_ANSWERED);
        if in_vain || super::client::session_gone(&e) || !(navigated_away(&e) || refused) {
            return Err(e);
        }
        self.flush_events(Duration::from_millis(100));
        let _ = self.settle(POST_COMMIT_WAIT);
        self.evaluate(expression, timeout)
    }

    /// Whether this engine refuses, under `throwOnSideEffect`, what would
    /// change the page, as V8 does with an `EvalError`. Obscura 0.2.7 reads
    /// no such parameter and runs the script. Asked with a write to the
    /// global `undefined`, which is not writable: a checking engine refuses
    /// it, and where the script runs it changes nothing, so the page sees
    /// nothing either way. Any other answer (another exception, a value)
    /// counts as not checking.
    pub fn checks_side_effects(&self, timeout: Duration) -> Result<bool> {
        let res = self.send(
            "Runtime.evaluate",
            json!({ "expression": "globalThis.undefined = undefined", "returnByValue": true, "throwOnSideEffect": true }),
            timeout,
        )?;
        Ok(res.pointer("/exceptionDetails/exception/className").and_then(Value::as_str) == Some("EvalError"))
    }

    /// [`Self::evaluate`] for a read: run only if V8 can show the expression
    /// changes nothing (`throwOnSideEffect`), the way a console's eager
    /// preview does. V8 stops a refused expression before its first side
    /// effect, so a refusal has done nothing. `Ok(None)` when V8 refuses it
    /// or it throws: the caller then runs it the usual way, and that run
    /// says what went wrong, if anything did. An error is the browser's (it
    /// is gone, or did not answer): the caller reports it as the op's.
    pub fn evaluate_read(&self, expression: &str, timeout: Duration) -> Result<Option<Value>> {
        // Without `awaitPromise`: from Chrome 159 on, V8 refuses every
        // side-effect-free evaluation that asks for it unless the result is
        // a promise (measured on 159.0.8154.6: `1+1` refused, so each read
        // fell back to the action's three round trips). A result that is a
        // promise comes back as a mark instead and is asked for again,
        // awaited: both runs are under the same check, so neither changes
        // anything.
        let read = |expression: String, wait: bool| -> Result<Option<Value>> {
            let mut params = json!({ "expression": expression, "returnByValue": true, "throwOnSideEffect": true });
            if wait {
                params["awaitPromise"] = json!(true);
            }
            let res = self.send("Runtime.evaluate", params, timeout)?;
            if res.get("exceptionDetails").is_some() {
                return Ok(None);
            }
            Ok(Some(res.get("result").and_then(|r| r.get("value")).cloned().unwrap_or(Value::Null)))
        };
        match read(promise_marked(expression), false)? {
            Some(Value::String(mark)) if mark == PROMISE_MARK => read(call_if_function(expression), true),
            other => Ok(other),
        }
    }

    /// Run `source` as a script, as a console does: statements (`a(); b`),
    /// `let`, and `await` at the top level, the last expression's value
    /// the result (a function it ends with is called). For what
    /// [`Self::evaluate`] can't parse as one expression.
    pub fn evaluate_script(&self, source: &str, timeout: Duration) -> Result<Value> {
        let res = self.send(
            "Runtime.evaluate",
            json!({
                "expression": source,
                "returnByValue": true,
                "awaitPromise": true,
                "replMode": true,
            }),
            timeout,
        )?;
        if let Some(details) = res.get("exceptionDetails") {
            return Err(script_error(details));
        }
        let value = res.get("result").and_then(|r| r.get("value")).cloned().unwrap_or(Value::Null);
        Ok(value)
    }

    /// Run `source` as the body of an async function: `return` gives the
    /// result.
    pub fn evaluate_body(&self, source: &str, timeout: Duration) -> Result<Value> {
        self.evaluate_raw(&format!("(async () => {{\n{source}\n}})()"), timeout)
    }

    /// `(function)(args…)` in the top document, answered as
    /// `Runtime.evaluate` answers (by value). The values go as call
    /// arguments, on the document's global object, so the script text is
    /// the same on every call and V8 compiles it once: text that carries a
    /// journal id or a selector is new each time, and parsing 20-40 KB of
    /// it again cost 2-4 ms a call. The global object is asked for once
    /// per document; one from a document since replaced is refused by
    /// Chrome before anything runs, and asked for again. Where it can't
    /// be had, the call is written out as text, as before.
    ///
    /// The first call in a document also keeps the function on an object
    /// only navigera holds (see [`KeptFns`]), and the calls after it send
    /// none of its text: they run that same function, warm. Sending a
    /// 53 KB function again cost 2.9 ms even with V8's code cached, and
    /// asking for it as an object 5-6 ms more, since Chrome describes a
    /// function by its whole source (Chrome 153, local, the bench's click
    /// shape: a document's second click 13.6 -> 9.1 ms server side).
    fn call_fn(&self, function: &str, args: &[Value], await_promise: bool, timeout: Duration) -> Result<Value> {
        let written = |page: &Self| {
            let list: Vec<String> = args.iter().map(|v| plain_arg(v).to_string()).collect();
            page.send(
                "Runtime.evaluate",
                json!({
                    "expression": format!("({function})({})", list.join(", ")),
                    "returnByValue": true,
                    "awaitPromise": await_promise,
                }),
                timeout,
            )
        };
        if !const_calls() || self.shared.is_single_target() {
            return written(self);
        }
        let key = text_key(function);
        for _ in 0..3 {
            let Some(global) = self.kept_global(false, timeout)? else { break };
            let (declaration, arguments, kept) = self.fn_call(function, key, args);
            let answer = self.send(
                "Runtime.callFunctionOn",
                json!({
                    "objectId": global,
                    "functionDeclaration": declaration,
                    "arguments": arguments,
                    "returnByValue": true,
                    "awaitPromise": await_promise,
                }),
                timeout,
            );
            match answer {
                Err(e) if global_gone(&e) => self.forget_global(),
                Ok(v) if kept == Some(true) && fn_missing(&v) => self.keep_fn(key, false),
                other => {
                    if kept == Some(false) && other.is_ok() {
                        self.keep_fn(key, true);
                    }
                    return other;
                }
            }
        }
        written(self)
    }

    /// The declaration and arguments that call `function` (hashed to
    /// `key`) on the document's global object: by key where it is kept
    /// (`Some(true)`), with its text and kept by the call where there is a
    /// store for it (`Some(false)`), else its text alone (`None`).
    fn fn_call(&self, function: &str, key: u64, args: &[Value]) -> (String, Vec<Value>, Option<bool>) {
        let generation = self.nav_generation();
        let fns = self.functions.lock().unwrap();
        match fns.store.as_ref().filter(|_| fns.generation == generation) {
            Some(store) => {
                let kept = fns.kept.contains(&key);
                let arguments =
                    std::iter::once(json!({ "objectId": store })).chain(args.iter().map(call_arg)).collect();
                (if kept { by_key(key) } else { keep_and_call(function, key) }, arguments, Some(kept))
            }
            None => (function.to_string(), args.iter().map(call_arg).collect(), None),
        }
    }

    /// The function hashed to `key` is (`on`), or is not, kept in this
    /// document's store.
    fn keep_fn(&self, key: u64, on: bool) {
        let generation = self.nav_generation();
        let mut fns = self.functions.lock().unwrap();
        if fns.generation == generation {
            if on {
                fns.kept.insert(key);
            } else {
                fns.kept.remove(&key);
            }
        }
    }

    /// The document's global object ([`Self::kept_object`]), and the store
    /// for navigera's functions in the same round trip; with `gel`,
    /// DevTools' `getEventListeners` on the store ([`FN_STORE_GEL`]).
    fn kept_global(&self, gel: bool, timeout: Duration) -> Result<Option<String>> {
        let generation = self.nav_generation();
        if let Some((_, id)) = self.global.lock().unwrap().clone().filter(|(g, _)| *g == generation) {
            return Ok(Some(id));
        }
        let store = self.start("Runtime.evaluate", store_params(gel), timeout);
        let global = self.kept_object(&self.global, "globalThis", timeout);
        let mut store = object_id(self.finish(store));
        let mut gel = gel;
        if gel && store.is_none() {
            // An engine that gives no object for it: the plain store.
            store = object_id(self.send("Runtime.evaluate", store_params(false), timeout));
            gel = false;
        }
        *self.functions.lock().unwrap() = KeptFns { generation, store, kept: Default::default(), gel };
        global
    }

    /// Whether a click on this document by selector, text or locator
    /// counts what listens as its press comes (CLICK_PREP's `gel`; see
    /// [`Page::click_once`]): its effects are watched, a click nothing
    /// heard is sent again, and the document may be young.
    fn counts_press(&self) -> bool {
        const_calls()
            && !self.shared.is_single_target()
            && !click_check_off()
            && wiring_check()
            && self.shared.nav_state(&self.session_id).committed_at.is_none_or(|t| t.elapsed() < YOUNG_PAGE)
    }

    /// Before an action on an element of the top document found by
    /// selector, text or locator (`what`; not `locate`, a read): where
    /// it is the document's first call and a click there would count what
    /// listens ([`Self::counts_press`]), the store is asked for with
    /// `getEventListeners` on it ([`FN_STORE_GEL`]). A script that acts by
    /// selector most often clicks by selector too, and that click then
    /// needs no round trip of its own for it (1.4 ms here); asking costs
    /// the page about 0.3 ms, so it is not done for reads, refs (a click by
    /// ref counts none) or documents past [`YOUNG_PAGE`].
    fn gel_first(&self, what: &str, timeout: Duration) {
        if what != "locate" && self.counts_press() {
            let _ = self.kept_global(true, timeout);
        }
    }

    /// The document's objects navigera kept are gone ([`global_gone`]):
    /// asked for again when next needed.
    fn forget_global(&self) {
        *self.global.lock().unwrap() = None;
        *self.gel.lock().unwrap() = None;
        *self.functions.lock().unwrap() = KeptFns::default();
    }

    /// DevTools' `getEventListeners` in the top document for CLICK_PREP's
    /// `gel`: the store holding it ([`FN_STORE_GEL`]; asked for with the
    /// document's global object when that is not at hand yet), else it as
    /// an object of its own ([`GEL`]), asked for once per document a click
    /// needs it in. None where the engine gives none.
    fn kept_gel(&self, timeout: Duration) -> Option<String> {
        if !const_calls() || self.shared.is_single_target() {
            return None;
        }
        let generation = self.nav_generation();
        let in_store = || {
            let fns = self.functions.lock().unwrap();
            fns.store.clone().filter(|_| fns.gel && fns.generation == generation)
        };
        let has_global = self.global.lock().unwrap().as_ref().is_some_and(|(g, _)| *g == generation);
        if !has_global {
            self.kept_global(true, timeout).ok()?;
        }
        if let Some(store) = in_store() {
            return Some(store);
        }
        let kept = || self.gel.lock().unwrap().clone().filter(|(g, _)| *g == generation);
        if kept().is_none() {
            let asked = self.send("Runtime.evaluate", gel_params(), timeout);
            *self.gel.lock().unwrap() = Some((generation, object_id(asked)));
        }
        kept().and_then(|(_, id)| id)
    }

    /// The object `expression` names in the top document (its global
    /// object, the document), asked for once per document and kept in
    /// `slot` with the navigation generation it was asked for in. None
    /// where the page gives no object for it.
    fn kept_object(
        &self,
        slot: &std::sync::Mutex<Option<(u64, String)>>,
        expression: &str,
        timeout: Duration,
    ) -> Result<Option<String>> {
        let generation = self.nav_generation();
        if let Some((_, id)) = slot.lock().unwrap().clone().filter(|(g, _)| *g == generation) {
            return Ok(Some(id));
        }
        let asked =
            self.send("Runtime.evaluate", json!({ "expression": expression, "objectGroup": "nv-global" }), timeout)?;
        let id = asked.pointer("/result/objectId").and_then(Value::as_str).map(str::to_string);
        if let Some(id) = &id {
            *slot.lock().unwrap() = Some((generation, id.clone()));
        }
        Ok(id)
    }

    /// Write a command now and read its answer later ([`Self::finish`]):
    /// what is written after it shares its round trip. The browser runs a
    /// session's commands in the order they were written.
    fn start(&self, method: &str, params: Value, timeout: Duration) -> Started {
        if let Err(e) = self.can_ask(method) {
            return Box::pin(std::future::ready(Err(e)));
        }
        let timeout = self.at_most(timeout);
        let (client, session, method) = (self.client.clone(), self.session_id.clone(), method.to_string());
        let mut sent: Started = Box::pin(async move { client.send(&method, params, Some(&session), timeout).await });
        // Polled once: that writes it.
        match self.block_on(async { futures_util::poll!(&mut sent) }) {
            std::task::Poll::Ready(answer) => Box::pin(std::future::ready(answer)),
            std::task::Poll::Pending => sent,
        }
    }

    /// The answer of a command [`Self::start`] wrote.
    fn finish(&self, started: Started) -> Result<Value> {
        self.block_on(started)
    }

    /// [`Self::call_fn`] started, not awaited (see [`Self::start`]); None
    /// where the document's global object is not at hand, and the caller
    /// calls as usual. An answer that says the object is gone
    /// ([`global_gone`]) ran nothing: the caller calls again.
    fn call_fn_start(&self, function: &str, args: &[Value], await_promise: bool, timeout: Duration) -> Option<Started> {
        if !const_calls() || self.shared.is_single_target() {
            return None;
        }
        let generation = self.nav_generation();
        let (_, global) = self.global.lock().unwrap().clone().filter(|(g, _)| *g == generation)?;
        let key = text_key(function);
        let (declaration, arguments, kept) = self.fn_call(function, key, args);
        if kept == Some(false) {
            // Kept as the page runs the call, before anything written
            // after it.
            self.keep_fn(key, true);
        }
        Some(self.start(
            "Runtime.callFunctionOn",
            json!({
                "objectId": global,
                "functionDeclaration": declaration,
                "arguments": arguments,
                "returnByValue": true,
                "awaitPromise": await_promise,
            }),
            timeout,
        ))
    }

    /// Write a command whose answer nobody reads (a release of objects),
    /// without waiting for it.
    fn post(&self, method: &str, params: Value) {
        self.client.post_harmless(method, params, Some(&self.session_id));
    }

    /// [`Self::call_fn`], awaited, as [`Self::evaluate_raw`] answers: the
    /// value, or the page's exception as the error.
    fn call_value(&self, function: &str, args: &[Value], timeout: Duration) -> Result<Value> {
        let res = self.call_fn(function, args, true, timeout)?;
        if let Some(details) = res.get("exceptionDetails") {
            bail!("{}", exception_message(details));
        }
        Ok(res.get("result").and_then(|r| r.get("value")).cloned().unwrap_or(Value::Null))
    }

    /// [`Self::evaluate`] of a read whose answer is wanted later: written
    /// now, without waiting. The renderer runs it before any `Runtime`
    /// command written after it, so it sees the page as it is now; its
    /// answer is in once such a command has been answered (see
    /// [`Self::posted_value`]).
    pub fn post_read(&self, expression: &str) -> super::client::Posted {
        self.client.post_kept(
            "Runtime.evaluate",
            json!({ "expression": call_if_function(expression), "returnByValue": true, "awaitPromise": true }),
            Some(&self.session_id),
        )
    }

    /// What a read [`Self::post_read`] wrote gave, waiting up to `timeout`.
    pub fn posted_value(&self, posted: super::client::Posted, timeout: Duration) -> Result<Value> {
        let res = self.block_on(posted.answer(timeout))?;
        if let Some(details) = res.get("exceptionDetails") {
            return Err(script_error(details));
        }
        Ok(res.get("result").and_then(|r| r.get("value")).cloned().unwrap_or(Value::Null))
    }

    fn evaluate_raw(&self, expression: &str, timeout: Duration) -> Result<Value> {
        let res = self.send(
            "Runtime.evaluate",
            json!({
                "expression": expression,
                "returnByValue": true,
                "awaitPromise": true,
            }),
            timeout,
        )?;
        if let Some(details) = res.get("exceptionDetails") {
            return Err(script_error(details));
        }
        // returnByValue => result.result.value holds the JSON value.
        Ok(res.get("result").and_then(|r| r.get("value")).cloned().unwrap_or(Value::Null))
    }

    /// Navigate the main frame. `wait` is `load` (default), `domcontentloaded`
    /// or `commit` (return once the navigation is committed).
    ///
    /// Subscribes to CDP events *before* navigating so a fast local page that
    /// loads before the response returns isn't missed.
    pub fn navigate(&self, url: &str, wait: &str, timeout: Duration) -> Result<()> {
        self.block_on(async {
            self.asked_in().await;
            let mut events = self.client.subscribe();
            let _held = self.unseen.let_go().await;
            let res = self.send_page_op("Page.navigate", json!({ "url": url }), timeout).await;
            if res.as_ref().is_err_and(|e| format!("{e:#}").contains(super::client::NO_ANSWER)) {
                if let Some(e) = self.no_answer(timeout).await {
                    return Err(e);
                }
            }
            let res = res?;
            if let Some(error) = res.get("errorText").and_then(Value::as_str) {
                if let Some(loader) = res.get("loaderId").and_then(Value::as_str) {
                    self.shared.nav_told(&self.session_id, loader);
                }
                bail!("{}", net_error(error, self.shared.engine_name()));
            }
            if wait == "commit" {
                if res.get("loaderId").is_some() {
                    self.shared.mark_loading(&self.session_id);
                }
                return Ok(());
            }
            // A same-document navigation (hash change) has no loaderId and
            // fires no load event.
            if res.get("loaderId").is_none() {
                return Ok(());
            }
            let loader = res.get("loaderId").and_then(Value::as_str).unwrap_or("").to_string();
            let want = if wait == "domcontentloaded" {
                "Page.domContentEventFired"
            } else {
                "Page.loadEventFired"
            };
            self.wait_load(&mut events, timeout, Loader::Is(&loader), want).await.map_err(|e| match e {
                NotLoaded::Never(e) => e,
                NotLoaded::NoAnswer | NotLoaded::TimedOut => anyhow::anyhow!(
                    "timed out after {} ms waiting for {} of {url} (a slow subresource? try `goto --wait domcontentloaded`)",
                    timeout.as_millis(),
                    if wait == "domcontentloaded" { "DOMContentLoaded" } else { "load" }
                ),
            })
        })
    }

    /// Before the tab goes on from a page whose site asks for a login:
    /// Chrome's error page has to be in, which takes a moment longer than
    /// the error. Its window for the login opens with it. Closed by another
    /// page before that, it loads that page a second time.
    async fn asked_in(&self) {
        let end = Instant::now() + Duration::from_secs(2);
        while self.shared.nav_state(&self.session_id).asks_still() && Instant::now() < end {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    /// The site gave no answer (a server that accepts and never responds):
    /// cancel what was asked of it, or the tab answers nothing while that is
    /// pending and every op after (the failure's screenshot, `url`, `ax`)
    /// waits its whole timeout too. The error to give; None if even this
    /// goes unanswered: it is the browser that hangs (see STALLED_WAIT).
    async fn no_answer(&self, waited: Duration) -> Option<anyhow::Error> {
        let session = Some(self.session_id.as_str());
        if self.client.send("Page.stopLoading", json!({}), session, STALLED_WAIT).await.is_err() {
            self.stalled.store(true, std::sync::atomic::Ordering::SeqCst);
            return None;
        }
        Some(anyhow::anyhow!(
            "no answer from the site within {} ms: the server may be stuck, or busy with another connection \
             (--timeout-ms waits longer)",
            waited.as_millis()
        ))
    }

    /// The next event of this tab's session that `pred` accepts.
    async fn next_event(
        &self,
        events: &mut tokio::sync::broadcast::Receiver<Value>,
        pred: &mut impl FnMut(&str, &Value) -> bool,
    ) -> Result<()> {
        loop {
            match events.recv().await {
                Ok(event) => {
                    // The tab is gone: what we wait for won't come.
                    if event.get("method").and_then(Value::as_str) == Some("Target.detachedFromTarget")
                        && event.pointer("/params/sessionId").and_then(Value::as_str) == Some(self.session_id.as_str())
                    {
                        bail!("{}: the tab's session ended while waiting", super::client::SESSION_GONE);
                    }
                    if event.get("sessionId").and_then(Value::as_str) != Some(self.session_id.as_str()) {
                        continue;
                    }
                    let method = event.get("method").and_then(Value::as_str).unwrap_or("");
                    if pred(method, event.get("params").unwrap_or(&Value::Null)) {
                        return Ok(());
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(e) => bail!("{} (events: {e})", super::client::CLOSED),
            }
        }
    }

    /// Wait until the document `loader` has reached `want` (its load, or
    /// `DOMContentLoaded`), by `events`, which must be from before it was
    /// asked for: a fast local page is there before the command that asked
    /// is answered.
    ///
    /// Every 2 s, also a look at the page itself: an event lost on the way
    /// (a lagging event stream on a slow machine) then costs 2 s, not the
    /// whole timeout.
    async fn wait_load(
        &self,
        events: &mut tokio::sync::broadcast::Receiver<Value>,
        timeout: Duration,
        loader: Loader<'_>,
        want: &str,
    ) -> Result<(), NotLoaded> {
        let end = Instant::now() + timeout;
        // The main frame shows the document: a late load event of the one
        // before it can't end the wait.
        let (mut started, mut answered, mut shown) = (false, false, false);
        let main = Some(self.target_id.as_str());
        loop {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(if shown || answered { NotLoaded::TimedOut } else { NotLoaded::NoAnswer });
            }
            let (mut reached, mut asked, mut stopped) = (false, false, false);
            let mut over = |method: &str, params: &Value| {
                let text = |path: &str| params.pointer(path).and_then(Value::as_str);
                match (method, &loader) {
                    ("Page.frameNavigated", loader) if text("/frame/parentId").is_none() => {
                        shown |=
                            !matches!(loader, Loader::Is(id) if !id.is_empty() && text("/frame/loaderId") != Some(id));
                    }
                    ("Network.responseReceived", loader) if params["type"] == "Document" => {
                        answered = true;
                        // Chrome's headless shell shows what the proxy says as
                        // if it were the page; a Chrome with windows fails.
                        asked = matches!(loader, Loader::Is(id) if text("/loaderId") == Some(id))
                            && params["response"]["status"] == PROXY_ASKS;
                    }
                    ("Page.frameStartedLoading", _) => started |= text("/frameId") == main,
                    ("Page.frameStoppedLoading", _) => stopped = (shown || started) && text("/frameId") == main,
                    _ => reached = shown && method == want,
                }
                reached || asked || stopped
            };
            match tokio::time::timeout(left.min(LOAD_LOOK), self.next_event(events, &mut over)).await {
                Ok(Err(e)) => return Err(NotLoaded::Never(e)),
                Ok(Ok(())) if reached => return Ok(()),
                Ok(Ok(())) if asked => {
                    let error = net_error("net::ERR_INVALID_AUTH_CREDENTIALS", self.shared.engine_name());
                    return Err(NotLoaded::Never(anyhow::anyhow!(error)));
                }
                // The frame stopped loading before that: the page broke off,
                // or it called `window.stop()` and is as it wants to be.
                Ok(Ok(())) if shown => {
                    self.shared.catch_up(&self.client, EVENTS_BY).await;
                    if let Some(missing) = self.shared.nav_state(&self.session_id).missing {
                        return Err(NotLoaded::Never(anyhow::anyhow!(missing.why(self.shared.engine_name()))));
                    }
                }
                // Or no page came.
                Ok(Ok(())) if matches!(loader, Loader::Not(old) if self.stays(old).await) => {
                    return Err(NotLoaded::Never(anyhow::anyhow!(NO_PAGE)));
                }
                _ => {}
            }
            let left = end.saturating_duration_since(Instant::now());
            if self.load_reached(&loader, want, left.clamp(EVENTS_BY, LOAD_LOOK)).await {
                eprintln!("[page] {want} seen on the page itself, not by its event");
                return Ok(());
            }
            if let Some(what) = self.shared.login_windows.stuck(&self.session_id).filter(|_| shown) {
                return Err(NotLoaded::Never(anyhow::anyhow!(crate::docstatus::login_stuck(&what))));
            }
        }
    }

    /// The tab shows the document `old`, and no other is on its way: Chrome
    /// holds the question back while one is. A stop event alone may be that
    /// of the old document, whose last picture came.
    async fn stays(&self, old: &str) -> bool {
        !old.is_empty() && self.main_loader(LOAD_LOOK).await.as_deref() == Some(old)
    }

    /// The loader id of the main frame's document.
    async fn main_loader(&self, max: Duration) -> Option<String> {
        let session = Some(self.session_id.as_str());
        let tree = self.client.send("Page.getFrameTree", json!({}), session, max).await.ok()?;
        tree.pointer("/frameTree/frame/loaderId").and_then(Value::as_str).map(str::to_string)
    }

    /// The main frame's document and how far it has loaded.
    async fn main_document(&self, max: Duration) -> Option<(String, String)> {
        let loader = self.main_loader(max).await?;
        let state = json!({ "expression": "document.readyState", "returnByValue": true });
        let state = self.client.send("Runtime.evaluate", state, Some(&self.session_id), max).await.ok()?;
        Some((loader, state.pointer("/result/value").and_then(Value::as_str)?.to_string()))
    }

    async fn load_reached(&self, loader: &Loader<'_>, want: &str, max: Duration) -> bool {
        let Some((now, state)) = self.main_document(max).await else { return false };
        let ours = match loader {
            Loader::Is(id) => id.is_empty() || now == *id,
            Loader::Not(old) => now != *old,
        };
        ours && match want {
            "Page.domContentEventFired" => state != "loading",
            _ => state == "complete",
        }
    }

    /// Navigate and return as soon as the navigation commits (no load wait).
    pub fn navigate_commit(&self, url: &str, timeout: Duration) -> Result<()> {
        self.navigate(url, "commit", timeout)
    }

    /// Back/forward through session history (`delta` = -1 / +1).
    pub fn history(&self, delta: i64, timeout: Duration) -> Result<()> {
        let history = self.block_on(async {
            self.asked_in().await;
            self.send_page_op("Page.getNavigationHistory", json!({}), timeout).await
        })?;
        let index = history.get("currentIndex").and_then(Value::as_i64).unwrap_or(0) + delta;
        let entries = history.get("entries").and_then(Value::as_array).cloned().unwrap_or_default();
        let Some(entry) = usize::try_from(index).ok().and_then(|i| entries.get(i)) else {
            bail!("no {} history entry", if delta < 0 { "previous" } else { "next" });
        };
        let id = entry.get("id").cloned().unwrap_or(Value::Null);
        self.block_on(async {
            let before = self.main_loader(LOAD_LOOK).await.unwrap_or_default();
            let _held = self.unseen.let_go().await;
            let mut events = self.client.subscribe();
            self.client
                .send("Page.navigateToHistoryEntry", json!({ "entryId": id }), Some(&self.session_id), timeout)
                .await?;
            // Committed (cross-document, back/forward cache) or a
            // same-document history step: either way the URL has changed.
            let (mut started, moved) = (false, std::cell::Cell::new(false));
            let main = self.target_id.as_str();
            let mut over = |method: &str, params: &Value| match method {
                "Page.frameNavigated" | "Page.navigatedWithinDocument" => {
                    moved.set(params.pointer("/frame/parentId").is_none());
                    moved.get()
                }
                "Page.frameStartedLoading" => {
                    started |= params["frameId"] == main;
                    false
                }
                _ => started && method == "Page.frameStoppedLoading" && params["frameId"] == main,
            };
            let end = Instant::now() + timeout;
            loop {
                let left = end.saturating_duration_since(Instant::now());
                match tokio::time::timeout(left, self.next_event(&mut events, &mut over)).await {
                    Ok(Err(e)) => return Err(e),
                    Ok(Ok(())) if moved.get() => return Ok(()),
                    Ok(Ok(())) if self.stays(&before).await => bail!(NO_PAGE),
                    Ok(Ok(())) => {}
                    Err(_) => {
                        let slow = || anyhow::anyhow!("timed out after {} ms", timeout.as_millis());
                        return Err(self.no_answer(timeout).await.unwrap_or_else(slow));
                    }
                }
            }
        })?;
        self.settle(timeout)
    }

    pub fn reload(&self, timeout: Duration) -> Result<()> {
        self.block_on(async {
            // The document before, so a look at the page can tell the new one.
            let before = self.main_loader(LOAD_LOOK).await.unwrap_or_default();
            let mut events = self.client.subscribe();
            let _held = self.unseen.let_go().await;
            self.send_page_op("Page.reload", json!({}), timeout).await?;
            let slow = || {
                let ms = timeout.as_millis();
                anyhow::anyhow!("timed out after {ms} ms waiting for the page to load again (a slow subresource?)")
            };
            match self.wait_load(&mut events, timeout, Loader::Not(&before), "Page.loadEventFired").await {
                Ok(()) => Ok(()),
                Err(NotLoaded::Never(e)) => Err(e),
                Err(NotLoaded::NoAnswer) => Err(self.no_answer(timeout).await.unwrap_or_else(slow)),
                Err(NotLoaded::TimedOut) => Err(slow()),
            }
        })
    }

    /// `Page.navigate`, `Page.reload` or a capture, again after a moment when
    /// the tab's frame was between two documents ("Not attached to an active
    /// page": refused before anything happened, so trying again is safe). Seen
    /// once in ~700 reloads of a parallel test run, and once for a capture
    /// right after a click that reloads.
    async fn send_page_op(&self, method: &str, params: Value, timeout: Duration) -> Result<Value> {
        let mut tries = 0;
        loop {
            match self.client.send(method, params.clone(), Some(&self.session_id), timeout).await {
                Err(e) if tries < 3 && format!("{e:#}").contains("Not attached to an active page") => {
                    tries += 1;
                    tokio::time::sleep(Duration::from_millis(100 * tries)).await;
                }
                other => return other,
            }
        }
    }

    /// If an earlier action started a navigation in this tab, wait (up to
    /// `timeout`) until its new document is parsed. No-op otherwise.
    pub fn settle(&self, timeout: Duration) -> Result<()> {
        // A stalled tab's load (see STALLED_WAIT) isn't waited for in full.
        let timeout = self.at_most(timeout);
        let end = Instant::now() + timeout;
        self.in_vain.store(0, std::sync::atomic::Ordering::SeqCst);
        loop {
            let state = self.shared.nav_state(&self.session_id);
            // A request that never starts loading (cancelled, 204, download)
            // stops counting after 2 s.
            let pending = state.requested_at.is_some_and(|t| t.elapsed() < Duration::from_secs(2));
            if !pending && (!state.loading || state.dom_ready) {
                return Ok(());
            }
            // Committed but still parsing after POST_COMMIT_WAIT: the page
            // streams or hangs on a resource. Its DOM is the new page, so
            // reading it is safe; waiting longer only stalls the agent
            // (the op result then says `loading: true`).
            if !pending && state.committed_at.is_some_and(|t| t.elapsed() >= POST_COMMIT_WAIT) {
                return Ok(());
            }
            if Instant::now() >= end {
                self.in_vain.store(state.generation, std::sync::atomic::Ordering::SeqCst);
                bail!("timed out after {} ms waiting for a navigation to finish", timeout.as_millis());
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Which document the tab shows (see
    /// [`NavState::document`](super::events::NavState::document)).
    pub fn document_id(&self) -> u64 {
        self.shared.nav_state(&self.session_id).document
    }

    /// The tab shows another document than `document`, or is on its way to
    /// one (see [`NavState::left`](super::events::NavState::left)).
    pub fn left(&self, document: u64) -> bool {
        self.shared.nav_state(&self.session_id).left(document)
    }

    /// Give a document that has just come a moment to draw itself, before a
    /// read of it: its `load` event, at most `max`, then two frames and the
    /// task after them. A tab that draws no frames gets 50 ms instead. From
    /// then on a read waits for what this document fetches, not for what the
    /// one before it did.
    pub fn first_drawn(&self, max: Duration) {
        self.shared.quiet_from_commit(&self.session_id);
        let end = Instant::now() + max;
        while self.shared.nav_state(&self.session_id).loading && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(5));
        }
        let js = format!(
            "new Promise((r) => {{ {OWN_TIME} \
             setTimeout(r, document.visibilityState === 'visible' ? 250 : 50); \
             requestAnimationFrame(() => requestAnimationFrame(() => {{ \
               const ch = new MessageChannel(); ch.port1.onmessage = () => r(); ch.port2.postMessage(1); }})); }})"
        );
        let _ = self.send(
            "Runtime.evaluate",
            json!({ "expression": js, "awaitPromise": true, "returnByValue": true }),
            Duration::from_secs(1),
        );
    }

    /// Navigation generation (bumped by every request / load start).
    pub fn nav_generation(&self) -> u64 {
        self.shared.nav_state(&self.session_id).generation
    }

    /// After an action that may navigate (a link, a submit, Enter in a
    /// form): give the navigation up to `grace` to be requested — form
    /// submissions are scheduled as a task, so the request can trail the
    /// input event's CDP reply — then wait for the new document.
    pub fn navigation_started(&self, since_generation: u64, grace: Duration) -> bool {
        let others = self.shared.activity(&self.session_id);
        self.navigation_started_since([since_generation, others[1], others[2], others[3], others[4]], grace)
    }

    /// What the tab's browser side has seen so far (see
    /// [`Shared::activity`]): navigations, dialogs, tabs opened, popups,
    /// downloads.
    pub fn activity(&self) -> [u64; 5] {
        self.shared.activity(&self.session_id)
    }

    /// [`Page::navigation_started`] from an [`Page::activity`] taken before
    /// the input: a dialog, a new tab or a download that came instead is
    /// the answer, so the grace isn't waited out (a download link, a
    /// `target=_blank` link).
    pub fn navigation_started_since(&self, before: [u64; 5], grace: Duration) -> bool {
        let end = Instant::now() + grace;
        loop {
            let now = self.activity();
            if now[0] > before[0] {
                return true;
            }
            if now[1..] != before[1..] || Instant::now() >= end {
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// One turn of the engine's loop, on Lightpanda only. That engine starts
    /// a navigation a script scheduled -- `location.href = ...` in a click
    /// handler -- at the beginning of its next turn, so its events trail the
    /// click's own reply, and a settle that looked right then found nothing to
    /// wait for: the op returned the old page with `loading: true`.
    /// The answer comes from a timer, because timers run only after that
    /// start. A plain message can be answered in the same turn as the click
    /// (a busy machine: 1 in 5 clicks). Chrome reports them before the reply.
    pub fn flush_events(&self, timeout: Duration) {
        if self.shared.is_single_target() {
            // The engine's own timer, also where the page has put another in
            // its place: on `Window.prototype` up to Lightpanda 1.0.11, on the
            // window alone from 1.0.12. A page's own doesn't read as the
            // engine's does: its code is in the text, and a bound function or
            // a proxy has no name there. A message of a channel is a turn too.
            let turn = "new Promise((r) => { const own = window.Window?.prototype?.setTimeout || setTimeout; \
                if (/^function setTimeout\\(\\) \\{\\s*\\[native code\\]/.test(Function.prototype.toString.call(own))) return own.call(window, r, 0); \
                const c = new MessageChannel(); c.port1.onmessage = () => r(); c.port2.postMessage(0); })";
            let params = json!({ "expression": turn, "awaitPromise": true, "returnByValue": true });
            let _ = self.send("Runtime.evaluate", params, timeout);
        }
    }

    /// Wait for what the page was about to do, a second at most: an error it
    /// throws there is in the log then. False when the page didn't answer.
    /// After keys were typed Chrome holds back a page's other work for some
    /// ms, timers for longest, so a message alone comes before an error of
    /// the last click's own timer. Chrome slows the timers of a hidden tab,
    /// and those of a page that fakes them may never come.
    pub fn one_turn(&self) -> bool {
        let turn = "new Promise((r) => { const c = new MessageChannel(); \
            const real = !document.hidden && /^function setTimeout\\(\\) \\{\\s*\\[native code\\]/.test(Function.prototype.toString.call(setTimeout)); \
            c.port1.onmessage = () => real ? setTimeout(r) : r(); c.port2.postMessage(0); })";
        let params = json!({ "expression": turn, "awaitPromise": true, "returnByValue": true });
        self.send("Runtime.evaluate", params, Duration::from_secs(1)).is_ok()
    }

    /// True while a navigation is requested or the document is still being
    /// parsed (before DOMContentLoaded).
    pub fn is_loading(&self) -> bool {
        let state = self.shared.nav_state(&self.session_id);
        state.requested_at.is_some_and(|t| t.elapsed() < Duration::from_secs(2)) || (state.loading && !state.dom_ready)
    }

    /// The title of the page; while the next one is awaited, as the browser
    /// has it.
    pub fn title(&self, timeout: Duration) -> Result<String> {
        match self.evaluate_raw("document.title", timeout) {
            Ok(value) => Ok(value.as_str().unwrap_or_default().to_string()),
            Err(e) if self.held() => self.shown().map(|(_, title)| title).ok_or(e),
            Err(e) => Err(e),
        }
    }

    /// The locators that find `target`'s element again (see LOCATE_EL).
    pub fn locate(&self, target: &Target, wait: Duration, timeout: Duration) -> Result<Value> {
        let mut found = self.on_element(target, "locate", locate_fn(), &[], wait, timeout)?;
        // In a frame of another origin (in this process: site isolation is
        // off): its element is named from the page that holds it.
        if let (Target::Ref(node), true) = (target, found["xframe"] == true) {
            match self.frame_chain_of(*node, timeout) {
                Some(chain) => {
                    for l in found["locators"].as_array_mut().into_iter().flatten() {
                        if let Some(flags) = l["flags"].as_array_mut() {
                            flags.extend([json!("--frame"), json!(chain)]);
                        }
                    }
                    found.as_object_mut().map(|o| o.remove("xframe"));
                }
                None => found["locators"] = json!([]),
            }
        }
        Ok(found)
    }

    /// The `--frame` chain of the frame a ref's element is in, found from
    /// outside: the frame whose document is the element's.
    fn frame_chain_of(&self, node: u64, timeout: Duration) -> Option<String> {
        let (_, doc) =
            self.call_on_ref(node, "function () { return this.ownerDocument; }", &[], false, timeout).ok()?;
        let doc = self.send("DOM.describeNode", json!({ "objectId": doc? }), timeout).ok()?;
        let doc = doc.pointer("/node/backendNodeId").and_then(Value::as_u64)?;
        let tree = self.send("Page.getFrameTree", json!({}), timeout).ok()?;
        fn ids(node: &Value, out: &mut Vec<String>) {
            for child in node.get("childFrames").and_then(Value::as_array).into_iter().flatten() {
                if let Some(id) = child.pointer("/frame/id").and_then(Value::as_str) {
                    out.push(id.to_string());
                }
                ids(child, out);
            }
        }
        let mut frames = Vec::new();
        ids(tree.get("frameTree")?, &mut frames);
        let owner = frames.iter().take(50).find_map(|id| {
            let owner = self.send("DOM.getFrameOwner", json!({ "frameId": id }), timeout).ok()?;
            let owner = owner.get("backendNodeId").and_then(Value::as_u64)?;
            let d = self
                .send("DOM.describeNode", json!({ "backendNodeId": owner, "depth": 1, "pierce": true }), timeout)
                .ok()?;
            (d.pointer("/node/contentDocument/backendNodeId").and_then(Value::as_u64) == Some(doc)).then_some(owner)
        })?;
        let f = format!("function () {{ return ({})(this, true); }}", locate_fn());
        let (chain, _) = self.call_on_ref(owner, &f, &[], true, timeout).ok()?;
        let chain: Vec<&str> = chain["chain"].as_array()?.iter().filter_map(Value::as_str).collect();
        (!chain.is_empty()).then(|| chain.join(" >> "))
    }

    /// The address of the page; while the page can't answer, as the browser
    /// has it.
    pub fn url(&self, timeout: Duration) -> Result<String> {
        let known = || self.shown().map(|(url, _)| url);
        let url = match self.held().then(known).flatten() {
            Some(url) => url,
            None => match self.evaluate_raw("location.href", timeout) {
                Ok(value) => value.as_str().unwrap_or_default().to_string(),
                Err(e) => known().ok_or(e)?,
            },
        };
        Ok(crate::signin::bare(&url).into_owned())
    }

    /// Run `function (el, ...args)` on the element `target` names, waiting
    /// up to `wait` for selector/text targets to appear. One round trip for
    /// selector/text; resolve + call + release for refs.
    ///
    /// A navigation can replace the page while the op is still looking for
    /// its element (a reload a click started after a request, a client-side
    /// redirect). The page's script dies with it; the element is then looked
    /// for again on the new page, within what is left of the wait. Nothing
    /// acted yet when that happens: clicks only measure here, and the ops
    /// that act in the page (fill, select) are the same op again.
    pub(crate) fn on_element(
        &self,
        target: &Target,
        what: &str,
        function: &str,
        args: &[Value],
        wait: Duration,
        timeout: Duration,
    ) -> Result<Value> {
        let started = Instant::now();
        let mut tries = 0;
        loop {
            let left =
                if tries == 0 { wait } else { wait.saturating_sub(started.elapsed()).max(Duration::from_millis(250)) };
            match self.on_element_once(target, what, function, args, left, timeout) {
                Err(e) if tries < 3 && !matches!(target, Target::Ref(_)) && navigated_away(&e) => {
                    tries += 1;
                    self.flush_events(Duration::from_millis(100));
                    let _ = self.settle(left + POST_COMMIT_WAIT);
                }
                other => return other,
            }
        }
    }

    fn on_element_once(
        &self,
        target: &Target,
        what: &str,
        function: &str,
        args: &[Value],
        wait: Duration,
        timeout: Duration,
    ) -> Result<Value> {
        self.fresh_layout(timeout);
        let arg_list: Vec<String> = args.iter().map(|v| plain_arg(v).to_string()).collect();
        let extra = if arg_list.is_empty() { String::new() } else { format!(", {}", arg_list.join(", ")) };
        let wait_ms = wait_budget_ms(wait, timeout);
        let finder = match target {
            Target::Ref(node) => {
                let fn_on_this = format!(
                    "function (...args) {{ {OWN_TIME} const el = this.nodeType === 1 ? this : this.parentElement; \
                     if (!el) throw new Error({}); if (!el.isConnected) throw new Error({}); \
                     return ({function})(el, ...args); }}",
                    json!(format!("{what}: ref is not inside an element")),
                    json!(format!("{what}: that ref is stale, its element left the page (the page changed since `ax`); run `ax` for fresh refs"))
                );
                return self.call_on_ref(*node, &fn_on_this, args, true, timeout).map(|(v, _)| v);
            }
            other => finder_expr(other, wait_ms, what),
        };
        let _ = finder;
        let expr_in = |ms: u128, mode: TextMode| {
            format!(
                "(async () => {{ {OWN_TIME} const __nvAgain = (ms) => {}; const el = await __nvAgain({ms}); \
                 return ({function}).call({{ __nvAgain }}, el{extra}); }})()",
                finder_expr_in(target, "ms", what, mode)
            )
        };
        if let Target::InFrame(chain, inner) = target {
            if matches!(**inner, Target::Ref(_) | Target::InFrame(..)) {
                bail!("{what}: --frame scopes a --selector, --text or locator (a ref already names one element)");
            }
            // In the page's own world: the frame and the ones inside it, as
            // long as they are of this origin; wait there.
            let e = match self.evaluate_raw(&expr_in(wait_ms, TextMode::Best), timeout) {
                Err(e) if format!("{e:#}").contains("(navigera:xo ") => e,
                other => return other,
            };
            let m = format!("{e:#}");
            let step = |key: &str| m.split(key).nth(1).and_then(|r| r.split(|c: char| !c.is_ascii_digit()).next());
            let num = |key: &str| step(key).and_then(|v| v.parse::<usize>().ok());
            if let (Some(i), Some(n)) = (num("(navigera:xo "), num(" of ")) {
                if i + 1 != n {
                    bail!("{what}: --frame {chain:?}: a frame of another origin can only be the chain's last step");
                }
            }
            // Of another origin: in a world navigera makes inside it.
            let context = self.foreign_frame_context(chain, timeout)?;
            let inner_expr = format!(
                "(async () => {{ {OWN_TIME} const __nvAgain = (ms) => {}; const el = await __nvAgain({wait_ms}); \
                 return ({function}).call({{ __nvAgain }}, el{extra}); }})()",
                finder_expr_in(inner, "ms", what, TextMode::Best)
            );
            let mut v = self.evaluate_in(context, &inner_expr, timeout)?;
            if let Some(obj) = v.as_object_mut() {
                obj.insert("__frame".into(), json!(context));
                obj.insert("__frame_mode".into(), json!(TextMode::Best as u8));
            }
            return Ok(v);
        }
        self.gel_first(what, timeout);
        // The same in the page's own document, the target and the values
        // as call arguments (see `call_fn`): the script text is then the
        // same whatever is acted on.
        let find = |ms: u128, mode: TextMode| -> Result<Value> {
            let ms = json!(ms as u64);
            let (found, mut values) = match target {
                Target::Selector(sel) => (
                    format!("async function (sel, ms, what, ...args) {{ {OWN_TIME} const __nvAgain = (ms) => ({WAIT_FOR})(sel, ms, what, () => {DEEP});"),
                    vec![json!(sel), ms, json!(what)],
                ),
                Target::Text(text) => (
                    format!("async function (text, ms, what, mode, ...args) {{ {OWN_TIME} const __nvAgain = (ms) => ({WAIT_TEXT})(text, ms, what, {DEEP}, mode);"),
                    vec![json!(text), ms, json!(what), json!(mode as u8)],
                ),
                Target::Locator(loc) => (
                    format!("async function (spec, ms, what, ...args) {{ {OWN_TIME} const __nvAgain = (ms) => ({WAIT_LOCATOR})(spec, ms, what, {DEEP});"),
                    vec![json!(loc), ms, json!(what)],
                ),
                Target::InFrame(..) | Target::Ref(_) => return self.evaluate_raw(&expr_in(ms.as_u64().unwrap_or(0) as u128, mode), timeout),
            };
            values.extend(args.iter().cloned());
            self.call_value(
                &format!("{found} return ({function}).call({{ __nvAgain }}, await __nvAgain(ms), ...args); }}"),
                &values,
                timeout,
            )
        };
        // Most often the element is there: one round trip.
        match find(0, TextMode::FlagInexact) {
            Err(e) if not_found(&e) || inexact(&e) => {}
            other => return other,
        }
        // Not yet. Frames of another origin are out of a page script's
        // reach; without any, wait in the page as always.
        let mut frames = self.foreign_frames(timeout);
        if frames.is_empty() {
            return find(wait_ms, TextMode::Best);
        }
        // With some, look in the page and in each of them until the wait
        // runs out. A match in a frame says which (`__frame`), for ops that
        // then need the element's box. Text there must match exactly to win
        // over a page element that only contains it.
        let started = Instant::now();
        let mut polls = 0u32;
        let in_frames = |frames: &[(String, i64)], mode: TextMode| -> Option<Result<Value>> {
            for &(_, context) in frames {
                match self.evaluate_in(context, &expr_in(0, mode), timeout) {
                    Ok(mut v) => {
                        if let Some(obj) = v.as_object_mut() {
                            obj.insert("__frame".into(), json!(context));
                            obj.insert("__frame_mode".into(), json!(mode as u8));
                        }
                        return Some(Ok(v));
                    }
                    Err(e) if not_found(&e) || navigated_away(&e) => {}
                    Err(e) => return Some(Err(e)),
                }
            }
            None
        };
        loop {
            if let Some(found) = in_frames(&frames, TextMode::ExactOnly) {
                return found;
            }
            let last = match find(0, TextMode::FlagInexact) {
                // Nothing in the page: a frame's match that only contains
                // the text will do.
                Err(e) if not_found(&e) => {
                    match matches!(target, Target::Text(_)).then(|| in_frames(&frames, TextMode::Best)).flatten() {
                        Some(found) => return found,
                        None => e,
                    }
                }
                // No frame has it exactly: the page's own match it is.
                Err(e) if inexact(&e) => return find(0, TextMode::Best),
                other => return other,
            };
            if started.elapsed() >= wait {
                let msg = format!("{last:#}").replace("within 0 ms", &format!("within {} ms", wait.as_millis()));
                bail!("{msg} (looked in the page and {} cross-origin frame(s))", frames.len());
            }
            polls += 1;
            if polls.is_multiple_of(20) {
                frames = self.foreign_frames(timeout);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Frames of another origin than the page's, and the frames inside
    /// them: a page script can't reach into those, so navigera looks there
    /// from an isolated world of its own in each (invisible to the page).
    /// navigera's own browsers keep cross-site frames in the page's process,
    /// so this covers them; frames in other processes (a user's browser
    /// with `--attach`) are not included.
    fn foreign_frames(&self, timeout: Duration) -> Vec<(String, i64)> {
        let Ok(tree) = self.send("Page.getFrameTree", json!({}), timeout) else {
            return Vec::new();
        };
        let root = tree.get("frameTree").cloned().unwrap_or(Value::Null);
        let origin = |n: &Value| n.pointer("/frame/securityOrigin").and_then(Value::as_str).unwrap_or("").to_string();
        let main = origin(&root);
        let mut found = Vec::new();
        fn walk(node: &Value, main: &str, foreign_above: bool, out: &mut Vec<(String, String)>) {
            for child in node.get("childFrames").and_then(Value::as_array).into_iter().flatten() {
                let o = child.pointer("/frame/securityOrigin").and_then(Value::as_str).unwrap_or("");
                let foreign = foreign_above || o != main;
                if foreign {
                    if let (Some(id), Some(loader)) = (
                        child.pointer("/frame/id").and_then(Value::as_str),
                        child.pointer("/frame/loaderId").and_then(Value::as_str),
                    ) {
                        out.push((id.to_string(), loader.to_string()));
                    }
                }
                walk(child, main, foreign, out);
            }
        }
        walk(&root, &main, false, &mut found);
        let mut out = Vec::new();
        for (id, loader) in found.into_iter().take(20) {
            let cached = self.worlds.lock().unwrap().get(&id).filter(|(l, _)| *l == loader).map(|(_, c)| *c);
            let context = match cached {
                Some(c) => c,
                None => match self
                    .send("Page.createIsolatedWorld", json!({ "frameId": id, "worldName": "navigera" }), timeout)
                    .ok()
                    .and_then(|r| r.get("executionContextId").and_then(Value::as_i64))
                {
                    Some(c) => {
                        self.worlds.lock().unwrap().insert(id.clone(), (loader, c));
                        c
                    }
                    None => continue,
                },
            };
            out.push((id, context));
        }
        out
    }

    /// Whether `expression` is true in any cross-origin frame (see
    /// [`Page::foreign_frames`]).
    pub fn true_in_a_frame(&self, expression: &str, timeout: Duration) -> bool {
        self.foreign_frames(timeout).iter().any(|&(_, context)| {
            self.evaluate_in(context, expression, timeout).ok().and_then(|v| v.as_bool()) == Some(true)
        })
    }

    /// An isolated world in the frame of another origin a `--frame` chain
    /// leads to: its execution context.
    fn foreign_frame_context(&self, chain: &str, timeout: Duration) -> Result<i64> {
        let res = self.send(
            "Runtime.evaluate",
            json!({ "expression": format!("({FRAME_EL})({})", json!(chain)), "objectGroup": "nv-frame-el" }),
            timeout,
        )?;
        let object = res.pointer("/result/objectId").and_then(Value::as_str).map(str::to_string);
        let node = object.and_then(|o| self.send("DOM.describeNode", json!({ "objectId": o }), timeout).ok());
        let _ = self.send("Runtime.releaseObjectGroup", json!({ "objectGroup": "nv-frame-el" }), timeout);
        let frame = node
            .and_then(|n| n.pointer("/node/frameId").and_then(Value::as_str).map(str::to_string))
            .ok_or_else(|| anyhow::anyhow!("--frame {chain:?}: no frame there"))?;
        let r = self.send("Page.createIsolatedWorld", json!({ "frameId": frame, "worldName": "navigera" }), timeout)?;
        r.get("executionContextId")
            .and_then(Value::as_i64)
            .ok_or_else(|| anyhow::anyhow!("--frame {chain:?}: could not enter the frame"))
    }

    /// Evaluate in one execution context (a frame's isolated world).
    fn evaluate_in(&self, context: i64, expression: &str, timeout: Duration) -> Result<Value> {
        let res = self.send(
            "Runtime.evaluate",
            json!({ "expression": expression, "contextId": context, "returnByValue": true, "awaitPromise": true }),
            timeout,
        )?;
        if let Some(details) = res.get("exceptionDetails") {
            bail!("{}", exception_message(details));
        }
        Ok(res.get("result").and_then(|r| r.get("value")).cloned().unwrap_or(Value::Null))
    }

    /// The centre, in page coordinates, of the element `target` names inside
    /// a frame's isolated world.
    /// `found` is what the frame search returned (its `__frame_mode` says
    /// how the element was matched, so the same one is measured).
    fn center_in_frame(&self, context: i64, target: &Target, found: &Value, timeout: Duration) -> Option<(f64, f64)> {
        // Inside the frame, the element is looked for from its own document.
        let target = match target {
            Target::InFrame(_, inner) => inner.as_ref(),
            t => t,
        };
        let mode = match found.get("__frame_mode").and_then(Value::as_u64) {
            Some(1) => TextMode::ExactOnly,
            Some(0) => TextMode::FlagInexact,
            _ => TextMode::Best,
        };
        let res = self
            .send(
                "Runtime.evaluate",
                json!({ "expression": finder_expr_in(target, 0, "click", mode), "contextId": context,
                        "awaitPromise": true, "objectGroup": "nv-frame" }),
                timeout,
            )
            .ok()?;
        let object = res.pointer("/result/objectId").and_then(Value::as_str).map(str::to_string);
        let quads = object.and_then(|o| self.send("DOM.getContentQuads", json!({ "objectId": o }), timeout).ok());
        let _ = self.send("Runtime.releaseObjectGroup", json!({ "objectGroup": "nv-frame" }), timeout);
        let quad: Vec<f64> =
            quads?.get("quads")?.as_array()?.first()?.as_array()?.iter().filter_map(Value::as_f64).collect();
        (quad.len() == 8)
            .then(|| ((quad[0] + quad[2] + quad[4] + quad[6]) / 4.0, (quad[1] + quad[3] + quad[5] + quad[7]) / 4.0))
    }

    /// Resolve an `ax` ref (`backendNodeId`) and call `function` on it.
    /// Returns the value (or remote object id when `by_value` is false).
    fn call_on_ref(
        &self,
        backend_node_id: u64,
        function: &str,
        args: &[Value],
        by_value: bool,
        timeout: Duration,
    ) -> Result<(Value, Option<String>)> {
        self.block_on(async {
            let resolved = self
                .client
                .send(
                    "DOM.resolveNode",
                    json!({ "backendNodeId": backend_node_id, "objectGroup": "nv-ref" }),
                    Some(&self.session_id),
                    timeout,
                )
                .await
                .map_err(|e| or_gone(e, || anyhow::anyhow!(NO_SUCH_REF)))?;
            let object_id = resolved
                .get("object")
                .and_then(|o| o.get("objectId"))
                .and_then(Value::as_str)
                .ok_or_else(|| anyhow::anyhow!("that element is gone from the page; run `ax` for fresh refs"))?
                .to_string();
            let arguments: Vec<Value> = args.iter().map(|v| json!({ "value": plain_arg(v) })).collect();
            let res = self
                .client
                .send(
                    "Runtime.callFunctionOn",
                    json!({
                        "objectId": object_id,
                        "functionDeclaration": function,
                        "arguments": arguments,
                        "returnByValue": by_value,
                        "awaitPromise": true,
                    }),
                    Some(&self.session_id),
                    timeout,
                )
                .await;
            if by_value {
                // Free the resolved handle whatever happened.
                let _ = self
                    .client
                    .send(
                        "Runtime.releaseObjectGroup",
                        json!({ "objectGroup": "nv-ref" }),
                        Some(&self.session_id),
                        timeout,
                    )
                    .await;
            }
            let res = res.with_context(|| format!("call on ref {backend_node_id}"))?;
            if let Some(details) = res.get("exceptionDetails") {
                bail!("{}", exception_message(details));
            }
            let object = res.get("result").and_then(|r| r.get("objectId")).and_then(Value::as_str).map(str::to_string);
            Ok((res.get("result").and_then(|r| r.get("value")).cloned().unwrap_or(Value::Null), object))
        })
    }

    /// Click: a trusted CDP mouse click at the element's centre once it has
    /// stopped moving, or DOM-dispatched events when it has no hittable box
    /// or `force` says so (see [`CLICK_PREP`]). An element that stays under
    /// another one is an error naming that one, not a click a user couldn't
    /// make. Returns `{synthetic: true}` when DOM events were used.
    ///
    /// A click that changed nothing, on a page that loaded a moment ago,
    /// with nothing listening for it when it came (on the element, its
    /// ancestors, its document or window), is sent again if the page wires
    /// it up while it settles (see [`Page::wired_later`]): `clicked_again`
    /// says how long after the first press the page did.
    pub fn click(&self, target: &Target, opts: &ClickOptions, wait: Duration, timeout: Duration) -> Result<Value> {
        self.click_once(target, opts, wait, timeout, Tries { again: CLICK_AGAIN, first: None, moved: 0 })
    }

    /// One click, and the ones it may take after it (see [`Tries`]).
    fn click_once(
        &self,
        target: &Target,
        opts: &ClickOptions,
        wait: Duration,
        timeout: Duration,
        tries: Tries,
    ) -> Result<Value> {
        let Tries { again, first, moved } = tries;
        let settle = json!(self.hit_settle_ms(wait));
        let strict = json!(!self.shared.is_single_target());
        let button = json!(opts.button);
        let held = json!(self.held_modifiers());
        let dom = |page: &Self| {
            page.on_element(
                target,
                "click",
                CLICK_PREP,
                &[json!(true), settle.clone(), strict.clone(), button.clone(), held.clone()],
                wait,
                timeout,
            )
        };
        if opts.force {
            self.arm_answered();
            return dom(self);
        }
        // Watch what the click changes (not on Lightpanda: no layout, so its
        // clicks are DOM events anyway).
        let effects = !self.shared.is_single_target() && !click_check_off();
        let young_ms = if again > 0 && wiring_check() { YOUNG_PAGE.as_millis() as u64 } else { 0 };
        let started = std::time::Instant::now();
        // What listens is counted in the page as the press comes (see
        // CLICK_PREP): on an element of the top document, the page's own
        // world (a ref may be in a frame, another world), of a document
        // that may still be young (the page tells for sure).
        let young_doc = self.shared.nav_state(&self.session_id).committed_at.is_none_or(|t| t.elapsed() < YOUNG_PAGE);
        let gel = match target {
            Target::Ref(_) | Target::InFrame(..) => None,
            _ if effects && young_ms > 0 && young_doc => self.kept_gel(timeout),
            _ => None,
        };
        let gel = gel.as_deref().map_or(Value::Null, object_arg);
        // How long a disabled element is waited for: the element wait. On
        // Chrome that is the settle wait CLICK_PREP falls back to (also when
        // a cover is looked at again with what is left of it); with no
        // layout there is no settle wait, so it is given on its own.
        let enabled = if self.shared.is_single_target() { json!(wait.as_millis() as u64) } else { Value::Null };
        let prep = |settle: &Value| {
            self.on_element(
                target,
                "click",
                CLICK_PREP,
                &[
                    json!(false),
                    settle.clone(),
                    strict.clone(),
                    button.clone(),
                    held.clone(),
                    json!(effects),
                    json!(young_ms),
                    gel.clone(),
                    enabled.clone(),
                ],
                wait,
                timeout,
            )
        };
        let prepared = prep(&settle);
        // Everything up to here ran in the page after the action's settle
        // arm (see `mark_action_posted`); the press must not overtake it.
        self.arm_answered();
        self.login_window_gone();
        let mut point = prepared?;
        // An engine that keeps its first layout (Moli) shows no box for an
        // element a script added while the click waited for it: once more
        // after laying the page out again, with no second wait.
        if point.get("hidden").and_then(Value::as_bool) == Some(true) && self.fresh_layout(timeout) {
            point = prep(&json!(0))?;
        }
        // A cover with controls that stayed put is reported early, unless
        // the page is still fetching: then it may be a loading overlay
        // about to go, and the rest of the element wait is spent on it.
        // Once the fetches it waited on are in, one more look: the page's
        // own handler takes the overlay away in a task after the response,
        // which a loaded machine runs after navigera saw the response end
        // (a macOS runner: refused at 2.6 s on a 2.5 s fetch).
        let mut look_again = false;
        while point.get("persistent").and_then(Value::as_bool) == Some(true) {
            if self.shared.fetching(&self.session_id) > 0 {
                look_again = true;
            } else if !std::mem::take(&mut look_again) {
                break;
            }
            let Some(left) = wait.checked_sub(started.elapsed()).filter(|l| *l > Duration::from_millis(200)) else {
                break;
            };
            point = prep(&json!(left.as_millis() as u64))?;
        }
        if point.get("covered").and_then(Value::as_bool) == Some(true) {
            point["waited"] = json!(started.elapsed().as_millis() as u64);
        }
        if point.get("disabled").and_then(Value::as_bool) == Some(true) {
            bail!("the element is disabled (waited {settle} ms for it to be enabled); a user can't click it");
        }
        if point.get("hidden").and_then(Value::as_bool) == Some(true) {
            let instead = point.get("instead").and_then(Value::as_str);
            bail!(
                "a user can't click the element: {}{}. \
                 To click it anyway, --force sends the click to the element without the mouse",
                match point.get("at").and_then(Value::as_str) {
                    Some(at) => format!("it isn't visible, and a click at its place lands on {at}"),
                    // Nothing stands for it: it was waited for, as long as
                    // the element wait.
                    None if instead.is_none() => format!("it has no box on screen (waited {settle} ms for it to show)"),
                    None => "it has no box on screen".to_string(),
                },
                instead.map(|i| format!("; click what stands for it: {i}")).unwrap_or_default()
            );
        }
        if point.get("covered").and_then(Value::as_bool) == Some(true)
            && point.get("synthetic").and_then(Value::as_bool) != Some(true)
        {
            let controls: Vec<String> = point
                .get("controls")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                // As a command to run: an agent that was only told the
                // control's name (Claude Haiku in the agent eval) gave up
                // instead of looking its ref up.
                .map(|c| format!("`click --text {}`", serde_json::to_string(c).unwrap_or_default()))
                .collect();
            let persistent = point.get("persistent").and_then(Value::as_bool) == Some(true);
            bail!(
                "the element is covered by {} at its centre ({} {} ms; a user's click would land there). \
                 {}; to click anyway, --force sends the click to the element without the mouse",
                point.get("covered_by").and_then(Value::as_str).unwrap_or("another element"),
                if persistent { "it stayed put with controls of its own for" } else { "waited" },
                point.get("waited").and_then(Value::as_u64).unwrap_or(settle.as_u64().unwrap_or(0)),
                if controls.is_empty() {
                    "Close it or wait for it to go".to_string()
                } else {
                    format!("Close it with one of its controls ({}) or wait for it to go", controls.join(", "))
                }
            );
        }
        if point.get("xframe").and_then(Value::as_bool) == Some(true) {
            // Inside a cross-origin iframe the page can't see its frame's
            // offset; CDP reports the box in top-level coordinates.
            let in_frame = point.get("__frame").and_then(Value::as_i64);
            match target {
                _ if in_frame.is_some() => {
                    match self.center_in_frame(in_frame.unwrap_or_default(), target, &point, timeout) {
                        Some((x, y)) => {
                            point["x"] = json!(x);
                            point["y"] = json!(y);
                        }
                        None => return dom(self),
                    }
                }
                Target::Ref(node) => match self.content_quad_center(*node, timeout) {
                    Some((x, y)) => {
                        point["x"] = json!(x);
                        point["y"] = json!(y);
                    }
                    None => return dom(self),
                },
                _ => return dom(self),
            }
        }
        let armed = point.get("effects").and_then(Value::as_bool) == Some(true);
        let young = point.get("young").and_then(Value::as_bool) == Some(true);
        let nav = point.get("nav").and_then(Value::as_bool) == Some(true);
        if point.get("shadow").and_then(Value::as_bool) == Some(true)
            && self.shared.press_shadow_mode.load(std::sync::atomic::Ordering::Relaxed)
                == super::events::PRESS_SHADOW_PAGE
        {
            // This engine's press stops at the shadow host: the element's
            // own events come from the page, its checks above passed.
            if armed {
                self.drop_effects(timeout);
            }
            if nav {
                self.nav_planned(timeout);
            }
            let mut res = dom(self)?;
            res["shadow_page"] = json!(true);
            return Ok(res);
        }
        let before = (self.shared.activity(&self.session_id), self.shared.logs.lock().unwrap().requests_started());
        let pressed_at = Instant::now();
        let busy = self.shared.login_windows.busy(&self.session_id);
        match self.mouse_click(&point, &opts.button, timeout) {
            Ok(true) => {}
            other => {
                if armed {
                    self.drop_effects(timeout);
                }
                if nav {
                    self.nav_planned(timeout);
                }
                // Engine without the Input domain: DOM events.
                other?;
                return dom(self);
            }
        }
        if let Some(late) = click_read_delay() {
            std::thread::sleep(late);
        }
        // What listened for the click (the element, its ancestors, its
        // document and window), read with the press's arrival in the same
        // round trip: counted in the page as the press came (CLICK_PREP), so
        // a listener the page adds after it isn't. A handler the click
        // itself added is, which only ever stops another click.
        let check = point.get("check").and_then(Value::as_bool) == Some(true) && !click_check_off(); // diagnostic knob
        let Arrival { arrived, half, heard, missed, mut off, nav: mut nav_read, effect: mut first_effect } = if check {
            self.press_arrived(young, nav, armed, timeout)
        } else {
            Arrival { arrived: true, half: false, heard: None, missed: None, off: None, nav: None, effect: None }
        };
        if let Some(instead) = missed {
            // The element moved as it was pressed: the press reached
            // something else, which the page never saw. Press again where
            // the element is now, while the element wait lasts.
            if armed {
                self.drop_effects(timeout);
            }
            if nav {
                self.nav_planned(timeout);
            }
            let left = wait.saturating_sub(started.elapsed());
            if moved < MOVED_TRIES && !left.is_zero() {
                let tries = Tries { again, first, moved: moved + 1 };
                return self.click_once(target, opts, left.max(Duration::from_millis(500)), timeout, tries);
            }
            bail!(
                "the element kept moving as it was pressed: the press landed on {instead} instead ({} tries), \
                 and nothing was clicked. Wait for it to settle, or --force sends the click to the element without the mouse",
                moved + 1
            );
        }
        if !arrived {
            eprintln!(
                "[click] the browser did not deliver the mouse events at ({}, {}); sending them again",
                point["x"], point["y"]
            );
            // Chrome acked the mouse events without delivering them: no
            // pointerdown/mousedown/mouseup/click reached the page. Seen in
            // CI right after a tab switch, when the tab has no hit-test data
            // yet and the browser finds no target for the event, and when a
            // window for a login opens at that moment. Nothing happened on
            // the page, so sending it again can't double-click.
            self.block_on(super::login_window::undelivered(&self.shared, &self.session_id));
            self.wait_frame(Duration::from_millis(500));
            self.mouse_click(&point, &opts.button, timeout)?;
            let resent = self.press_arrived(false, false, false, timeout);
            off = resent.off;
            if !resent.arrived {
                eprintln!("[click] still not delivered; dispatching DOM events");
                if armed {
                    self.drop_effects(timeout);
                }
                if nav {
                    self.nav_planned(timeout);
                }
                let mut res = dom(self)?;
                res["dropped"] = json!(true);
                res["login_window"] = json!(self.shared.login_windows.over(&self.session_id));
                return Ok(res);
            }
            point["redelivered"] = json!(true);
        }
        if check && !half {
            self.shared.login_windows.input_came(&self.session_id);
        }
        if half && self.block_on(super::login_window::undelivered(&self.shared, &self.session_id)) {
            // A window for a login opened between the press and its release,
            // and took that. By another one the page has its click.
            self.mouse_release(&point, &opts.button, timeout)?;
            let whole = self.press_arrived(false, nav, armed, timeout);
            (off, nav_read, first_effect) = (whole.off, whole.nav, whole.effect);
        }
        drop(busy);
        if let Some(on) = off {
            // The page has already reacted to this press: not pressed again.
            point["click_off"] = json!(on);
        }
        if nav {
            let verdict = nav_read.unwrap_or_else(|| self.nav_planned(timeout));
            if verdict.go == Some(false) {
                // The page cancelled what the click would have loaded (a
                // router's link, a submit a script handles) or the form
                // failed validation: no navigation to wait for.
                point["nav"] = json!(false);
            }
            if !verdict.invalid.is_empty() {
                point["invalid"] = json!({ "fields": verdict.invalid, "more": verdict.more });
            }
        }
        if armed {
            let effect = self.click_effect(&before, first_effect, timeout);
            if std::env::var_os("NAVIGERA_TRACE_EFFECT").is_some() {
                point["effect_trace"] = json!(format!("{effect:?}")); // diagnostic knob
            }
            if effect == Effect::Gone {
                point["tab_gone"] = json!(true);
            }
            if let Effect::Nothing { watched_ms, requests } = effect {
                // Nothing heard it, so no script of the page ran for it:
                // a listener the page adds later is the page wiring up.
                // Anything that did hear it (analytics, a script that
                // records clicks to replay them once the page is wired)
                // may act on it later, unseen: never sent again then.
                if heard == Some(0) {
                    let until = (started + wait).min(pressed_at + WIRING_MAX);
                    let watch = Wiring { pressed_at, until, activity: before.0 };
                    if let Some(seen) = self.wired_later(&watch, timeout) {
                        let first = first.unwrap_or(pressed_at);
                        // The element is there and was hittable a moment
                        // ago: what is left of the wait, enough to settle.
                        let left = wait.saturating_sub(started.elapsed()).max(Duration::from_secs(1));
                        let tries = Tries { again: again - 1, first: Some(first), moved };
                        let mut point = self.click_once(target, opts, left, timeout, tries)?;
                        if point.get("clicked_again").is_none() {
                            point["clicked_again"] = json!(seen.duration_since(first).as_millis() as u64);
                        }
                        return Ok(point);
                    }
                }
                point["no_effect"] = json!({ "watched_ms": watched_ms, "requests": requests });
            }
        }
        Ok(point)
    }

    /// After a click that changed nothing and that nothing listened for
    /// (`__nvPath`, see [`PATH_LISTENERS`]): does the page wire it up while
    /// it settles? When it saw that, or None when the page stayed without a
    /// script or data request in flight for [`WIRING_QUIET`] since the
    /// press, the time ran out, the element left the page, or the browser
    /// saw it navigate, open a dialog, a tab or a download.
    fn wired_later(&self, watch: &Wiring, timeout: Duration) -> Option<Instant> {
        let expression = path_listeners(false);
        let mut quiet = Quiet::since(watch.pressed_at, Instant::now());
        let wired = loop {
            let listening = self
                .send(
                    "Runtime.evaluate",
                    json!({ "expression": expression, "includeCommandLineAPI": true, "returnByValue": true }),
                    timeout,
                )
                .ok()
                .and_then(|r| r.pointer("/result/value").and_then(Value::as_u64));
            let Some(listening) = listening else { break None };
            if self.shared.activity(&self.session_id) != watch.activity {
                break None;
            }
            if listening > 0 {
                break Some(Instant::now());
            }
            if self.shared.net_state(&self.session_id).0 > 0
                || self.shared.logs.lock().unwrap().scripts_loading(&self.session_id) > 0
            {
                quiet.broken();
            }
            if quiet.look(Instant::now()) >= WIRING_QUIET || Instant::now() >= watch.until {
                break None;
            }
            std::thread::sleep(Duration::from_millis(25));
        };
        self.forget_path(timeout);
        wired
    }

    /// End the path a young page's click kept (see CLICK_PREP).
    fn forget_path(&self, timeout: Duration) {
        let _ = self.send(
            "Runtime.evaluate",
            json!({ "expression": "window.__nvPath && window.__nvPath.end()", "returnByValue": true }),
            timeout,
        );
    }

    /// Did a delivered click change anything? Polls what CLICK_PREP set up
    /// in the page (DOM changes, events, focus, form values, URL, scroll,
    /// clipboard writes) and what only the browser sees (navigations,
    /// dialogs, new tabs, downloads, requests) for [`EFFECT_WINDOW`]. Many
    /// pages report every click: a beacon or an analytics service's request
    /// isn't an effect, and a first-party one that reads like reporting
    /// (`/event/…`) is waited for ([`REQUEST_WAIT`]), then judged by what
    /// the page does with the answer ([`AFTER_RESPONSE`]).
    /// After a click that went to a fragment of its document: until the
    /// page's `hashchange` listeners have run, up to [`HASH_WAIT`] (see
    /// CLICK_PREP's `__nvHash`). Read before then, a hash-routed page still
    /// showed the old view (TodoMVC's filters: 34 reads in 40 locally).
    fn hash_settled(&self, timeout: Duration) {
        let expression = format!("window.__nvHash ? window.__nvHash.wait({}) : true", HASH_WAIT.as_millis());
        let _ = self.send(
            "Runtime.evaluate",
            json!({ "expression": expression, "awaitPromise": true, "returnByValue": true }),
            timeout,
        );
    }

    fn click_effect(&self, before: &([u64; 5], u64), mut first: Option<Value>, timeout: Duration) -> Effect {
        let started = Instant::now();
        let mut deadline = started + EFFECT_WINDOW;
        let mut settled: Option<(usize, Instant)> = None; // requests seen, all finished at
        loop {
            let now = Instant::now();
            let requests = self.shared.logs.lock().unwrap().requests_after(&self.session_id, before.1);
            if let Some(r) = requests.iter().find(|r| r.report == Report::No) {
                self.drop_effects(timeout);
                return Effect::Changed(format!("request {}", r.label));
            }
            // Reporting that might also be the action (`/events` can be an
            // app's own API): wait for the answer and what the page does.
            let maybe: Vec<_> = requests.iter().filter(|r| r.report == Report::Maybe).collect();
            let pending = maybe.iter().any(|r| !r.done);
            if pending {
                settled = None;
                deadline = deadline.max(now + Duration::from_millis(30));
            } else if !maybe.is_empty() {
                let at = match settled {
                    Some((n, at)) if n == maybe.len() => at,
                    _ => now,
                };
                settled = Some((maybe.len(), at));
                deadline = deadline.max(at + AFTER_RESPONSE);
            }
            let gave_up = pending && now >= started + REQUEST_WAIT;
            let last = now >= deadline || gave_up;
            // The first look came with the press's arrival, a moment ago.
            let v = match first.take().filter(|v| !last && v.is_object()) {
                Some(v) => v,
                None => {
                    let expr = format!("window.__nvFx ? window.__nvFx.check({last}) : null");
                    let answer =
                        self.send("Runtime.evaluate", json!({ "expression": expr, "returnByValue": true }), timeout);
                    if answer.as_ref().is_err_and(super::client::session_gone) {
                        // The click closed its own tab (a Close button).
                        return Effect::Gone;
                    }
                    let Some(v) =
                        answer.ok().and_then(|r| r.pointer("/result/value").cloned()).filter(Value::is_object)
                    else {
                        return Effect::Unknown;
                    };
                    v
                }
            };
            if v.get("hash").and_then(Value::as_bool) == Some(true) {
                self.hash_settled(timeout);
            }
            if let Some(what) = v.get("what").and_then(Value::as_str).filter(|w| !w.is_empty()) {
                return Effect::Changed(what.to_string());
            }
            if v.get("skip").and_then(Value::as_bool) == Some(true) {
                return Effect::Unknown;
            }
            if self.shared.activity(&self.session_id) != before.0 {
                if !last {
                    self.drop_effects(timeout);
                }
                return Effect::Changed(format!(
                    "browser {:?} -> {:?}",
                    before.0,
                    self.shared.activity(&self.session_id)
                ));
            }
            if last {
                if gave_up || v.get("unsure").and_then(Value::as_bool) == Some(true) {
                    return Effect::Unknown;
                }
                return Effect::Nothing {
                    watched_ms: started.elapsed().as_millis() as u64,
                    requests: requests.into_iter().map(|r| r.label).collect(),
                };
            }
            std::thread::sleep(Duration::from_millis(15));
        }
    }

    /// Did the click on a link or a submit button plan a navigation (see
    /// `armNav` in CLICK_PREP)? Stops watching.
    fn nav_planned(&self, timeout: Duration) -> NavVerdict {
        let read = self.glance(json!({ "expression": NAV_READ, "returnByValue": true }), timeout);
        NavVerdict::from_page(read.ok().as_ref().and_then(|r| r.pointer("/result/value")))
    }

    /// Stop watching a click's effects (see [`Page::click_effect`]).
    fn drop_effects(&self, timeout: Duration) {
        let _ = self.glance(
            json!({
                "expression": "window.__nvFx && window.__nvFx.check(true), window.__nvPath && window.__nvPath.end(), 0",
                "returnByValue": true,
            }),
            timeout,
        );
    }

    /// How long a click waits for its element to stop moving and become
    /// hittable (covered by a closing overlay, not laid out yet): the
    /// element wait. Lightpanda has no layout that could change: its boxes
    /// are synthetic, and inside shadow roots its hit test never matches,
    /// so waiting there only delays the same DOM-event click.
    fn hit_settle_ms(&self, wait: Duration) -> u64 {
        if self.shared.is_single_target() {
            0
        } else {
            wait.as_millis() as u64
        }
    }

    /// Did the click's press reach the page (`__nvSeen`, set by CLICK_PREP)?
    /// An error (the click navigated away, the context is gone) counts as
    /// arrived: only a definite "nothing came" triggers a resend.
    /// A slow page gets 300 ms to process the events before "nothing came"
    /// is believed (a dropped event never arrives; a queued one does).
    /// With `listeners`, the first look also counts what listens for the
    /// click ([`PATH_LISTENERS`]). Then what the press landed on instead
    /// of the element when it moved before the press (`__nvMissed`), and
    /// where its click event went when not to the element (`__nvOff`).
    /// The release counts [`RELEASED`] or more.
    fn press_arrived(&self, listeners: bool, nav: bool, effect: bool, timeout: Duration) -> Arrival {
        let deadline = std::time::Instant::now() + Duration::from_millis(300);
        let mut heard = None;
        let (mut missed, mut off) = (None, None);
        let (mut nav_read, mut first_effect) = (None, None);
        let mut first = listeners;
        // With the first look, what the click's next two reads would ask
        // (`nav`: the navigation's verdict; `effect`: what changed so far),
        // once the press is seen to have arrived on the element: one round
        // trip for the three. A press not there yet, or one that landed on
        // something else, leaves both for later, as before.
        let mut more = nav || effect;
        loop {
            let also = if more {
                format!(
                    ", (window.__nvSeen >= {RELEASED} && !window.__nvMissed) ? [{}, {}] : null",
                    if nav { NAV_READ } else { "0" },
                    if effect { "(window.__nvFx ? window.__nvFx.check(false) : null)" } else { "0" },
                )
            } else {
                String::new()
            };
            let listened = if first { path_listeners(true) } else { "null".to_string() };
            let api = first;
            // The state the answer reports, read with this look (the last
            // one may be the action's last read; see `want_tail`).
            let tail = self.tail_expression();
            let (also, tail_part) = match &tail {
                Some(t) => (if also.is_empty() { ", null".to_string() } else { also }, format!(", {t}, {TURN_QUIET}")),
                None => (also, String::new()),
            };
            let expression = format!(
                "[window.__nvSeen, window.__nvMissed, window.__nvOff && window.__nvOff(), {listened}{also}{tail_part}]"
            );
            let before = [self.client.commands_sent(), self.client.events_sent()];
            let look = json!({ "expression": expression, "includeCommandLineAPI": api, "returnByValue": true });
            let seen = self.glance(look, timeout).ok().map(|r| {
                let v = r.pointer("/result/value");
                if let Some(read) = v.and_then(|v| v.get(5)).filter(|t| tail.is_some() && t.is_array()) {
                    let quiet = v.and_then(|v| v.get(6)).and_then(Value::as_bool) == Some(true);
                    *self.tail_read.lock().unwrap() = Some((before, read.clone(), quiet));
                }
                if first {
                    heard = v.and_then(|v| v.get(3)).and_then(Value::as_u64);
                }
                if let Some(read) = v.and_then(|v| v.get(4)).and_then(Value::as_array).filter(|_| more) {
                    if nav {
                        nav_read = Some(NavVerdict::from_page(read.first()));
                    }
                    if effect {
                        first_effect = read.get(1).cloned();
                    }
                }
                missed = v.and_then(|v| v.get(1)).and_then(Value::as_str).map(str::to_string);
                off = v.and_then(|v| v.get(2)).and_then(Value::as_str).map(str::to_string);
                v.and_then(|v| v.get(0)).and_then(Value::as_u64)
            });
            first = false;
            more = false;
            match seen {
                Some(Some(0)) if std::time::Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
                Some(Some(0)) => {
                    return Arrival { arrived: false, half: false, heard, missed, off, nav: None, effect: None }
                }
                _ => {
                    let half = seen.flatten().is_some_and(|seen| seen < RELEASED) && missed.is_none();
                    return Arrival { arrived: true, half, heard, missed, off, nav: nav_read, effect: first_effect };
                }
            }
        }
    }

    /// `a11y`: axe-core run in an isolated world of the top document (the
    /// page sees no `window.axe`; it is loaded once per document), its
    /// violations, and per flagged element its ref (`backendNodeId`).
    pub fn a11y(&self, run_js: &str, timeout: Duration) -> Result<(Value, Vec<Option<u64>>)> {
        let tree = self.send("Page.getFrameTree", json!({}), timeout)?;
        let frame =
            |k: &str| tree.pointer(&format!("/frameTree/frame/{k}")).and_then(Value::as_str).map(str::to_string);
        let (Some(id), Some(loader)) = (frame("id"), frame("loaderId")) else {
            bail!("a11y: the page has no document yet");
        };
        let cached = self.worlds.lock().unwrap().get(&id).filter(|(l, _)| *l == loader).map(|(_, c)| *c);
        let context = match cached {
            Some(c) => c,
            None => {
                let r =
                    self.send("Page.createIsolatedWorld", json!({ "frameId": id, "worldName": "navigera" }), timeout)?;
                let c = r
                    .get("executionContextId")
                    .and_then(Value::as_i64)
                    .ok_or_else(|| anyhow::anyhow!("a11y: no world"))?;
                self.worlds.lock().unwrap().insert(id.clone(), (loader, c));
                c
            }
        };
        if self.evaluate_in(context, &crate::a11y::load_js(), timeout)? != Value::Bool(true) {
            bail!("a11y: axe-core did not load in the page");
        }
        let rules = self.evaluate_in(context, run_js, timeout)?;
        // The flagged elements, kept by the run, as node ids.
        let session = Some(self.session_id.as_str());
        let refs = self.block_on(async {
            let kept = self
                .client
                .send(
                    "Runtime.evaluate",
                    json!({ "expression": "globalThis.__nv_axe_nodes", "contextId": context, "objectGroup": "nv-axe" }),
                    session,
                    timeout,
                )
                .await
                .ok()?;
            let array = kept.pointer("/result/objectId")?.as_str()?.to_string();
            let props = self
                .client
                .send("Runtime.getProperties", json!({ "objectId": array, "ownProperties": true }), session, timeout)
                .await
                .ok()?;
            let mut slots: Vec<(usize, String)> = props["result"]
                .as_array()?
                .iter()
                .filter_map(|p| {
                    Some((p["name"].as_str()?.parse().ok()?, p.pointer("/value/objectId")?.as_str()?.to_string()))
                })
                .collect();
            slots.sort();
            let size = slots.last().map_or(0, |(i, _)| i + 1);
            let described = futures_util::future::join_all(
                slots
                    .iter()
                    .map(|(_, o)| self.client.send("DOM.describeNode", json!({ "objectId": o }), session, timeout)),
            )
            .await;
            let mut refs = vec![None; size];
            for ((i, _), d) in slots.iter().zip(described) {
                refs[*i] = d.ok().and_then(|d| d.pointer("/node/backendNodeId").and_then(Value::as_u64));
            }
            let _ = self
                .client
                .send("Runtime.releaseObjectGroup", json!({ "objectGroup": "nv-axe" }), session, timeout)
                .await;
            Some(refs)
        });
        let _ = self.evaluate_in(context, "delete globalThis.__nv_axe_nodes", timeout);
        Ok((rules, refs.unwrap_or_default()))
    }

    /// Each node's first content quad as `(id, x, y, width, height)` in
    /// top-level viewport CSS pixels, asked for all at once; a node with
    /// no box (hidden, gone) is left out.
    pub fn content_boxes(&self, ids: &[u64], timeout: Duration) -> Vec<(u64, f64, f64, f64, f64)> {
        let session = Some(self.session_id.as_str());
        let answers = self.block_on(futures_util::future::join_all(
            ids.iter()
                .map(|&id| self.client.send("DOM.getContentQuads", json!({ "backendNodeId": id }), session, timeout)),
        ));
        ids.iter()
            .zip(answers)
            .filter_map(|(&id, r)| {
                let q: Vec<f64> =
                    r.ok()?.get("quads")?.as_array()?.first()?.as_array()?.iter().filter_map(Value::as_f64).collect();
                if q.len() != 8 {
                    return None;
                }
                let (xs, ys) = ([q[0], q[2], q[4], q[6]], [q[1], q[3], q[5], q[7]]);
                let min = |v: [f64; 4]| v.into_iter().fold(f64::INFINITY, f64::min);
                let max = |v: [f64; 4]| v.into_iter().fold(f64::NEG_INFINITY, f64::max);
                let (x, y) = (min(xs), min(ys));
                let (w, h) = (max(xs) - x, max(ys) - y);
                (w >= 1.0 && h >= 1.0).then_some((id, x, y, w, h))
            })
            .collect()
    }

    /// Centre of a node's first content quad, in top-level viewport
    /// coordinates (works inside cross-origin iframes).
    fn content_quad_center(&self, backend_node_id: u64, timeout: Duration) -> Option<(f64, f64)> {
        let res = self.send("DOM.getContentQuads", json!({ "backendNodeId": backend_node_id }), timeout).ok()?;
        let quad: Vec<f64> =
            res.get("quads")?.as_array()?.first()?.as_array()?.iter().filter_map(Value::as_f64).collect();
        if quad.len() != 8 {
            return None;
        }
        let x = (quad[0] + quad[2] + quad[4] + quad[6]) / 4.0;
        let y = (quad[1] + quad[3] + quad[5] + quad[7]) / 4.0;
        Some((x, y))
    }

    /// The release of a press at `point`, once more.
    fn mouse_release(&self, point: &Value, button: &str, timeout: Duration) -> Result<()> {
        let button = if matches!(button, "right" | "middle") { button } else { "left" };
        let (x, y) = (&point["x"], &point["y"]);
        let release =
            json!({ "type": "mouseReleased", "x": x, "y": y, "button": button, "buttons": 0, "clickCount": 1 });
        self.send("Input.dispatchMouseEvent", release, timeout).map(drop)
    }

    /// Dispatch a real mouse click at `point.{x,y}`. Ok(false) when the
    /// engine has no Input domain (the very first event fails), so the
    /// caller can fall back to DOM events without ever clicking twice; a
    /// failure after the press is an error. No-op (Ok(true)) when the page
    /// already used DOM events.
    fn mouse_click(&self, point: &Value, button: &str, timeout: Duration) -> Result<bool> {
        let (Some(x), Some(y)) = (point.get("x").and_then(Value::as_f64), point.get("y").and_then(Value::as_f64))
        else {
            return Ok(true);
        };
        self.moved_to(x, y);
        self.shared.login_windows.input(&self.session_id);
        let (button, held) = match button {
            "right" => ("right", 2),
            "middle" => ("middle", 4),
            _ => ("left", 1),
        };
        let event = |kind: &str, button: &str, buttons: u32| {
            json!({
                "type": kind, "x": x, "y": y,
                "button": button, "buttons": buttons, "clickCount": 1,
            })
        };
        if !self.shared.is_single_target() {
            // Chrome: all three at once. They reach the page in the order
            // sent, the move first (its handlers run before the press is hit
            // tested), but no round trip waits for the move's frame-aligned
            // dispatch before the press goes out: one wait for the three.
            let session = Some(self.session_id.as_str());
            let send =
                |params: Value| self.client.send("Input.dispatchMouseEvent", self.with_held(params), session, timeout);
            self.shared.action_acts(&self.session_id);
            let (moved, pressed, released) = self.block_on(async {
                tokio::join!(
                    send(event("mouseMoved", "none", 0)),
                    send(event("mousePressed", button, held)),
                    send(event("mouseReleased", button, 0))
                )
            });
            use std::sync::atomic::Ordering;
            let unanswered = |r: &Result<Value>| {
                r.as_ref().err().is_some_and(|e| format!("{e:#}").contains(super::client::NO_ANSWER))
            };
            let stalled = unanswered(&moved) || unanswered(&pressed) || unanswered(&released);
            self.stalled.store(stalled, Ordering::SeqCst);
            // Still waiting when the tab's session ended: written to a live
            // tab (its closing is likely the release's doing), not refused.
            let ended = |r: &Result<Value>| {
                r.as_ref().is_err_and(|e| format!("{e:#}").contains(super::client::ENDED_WHILE_PENDING))
            };
            // Refused outright, all three (no Input domain): nothing was
            // pressed, so the caller's DOM-event click can't double it.
            if !stalled
                && ![&moved, &pressed, &released].into_iter().any(ended)
                && moved.is_err()
                && pressed.is_err()
                && released.is_err()
            {
                return Ok(false);
            }
            // Answered or ended while waiting: the press reached the page.
            if pressed.is_ok() || ended(&pressed) {
                PRESSES.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
            pressed?;
            released?;
            return Ok(true);
        }
        for (i, (kind, button, buttons)) in
            [("mouseMoved", "none", 0), ("mousePressed", button, held), ("mouseReleased", button, 0)]
                .into_iter()
                .enumerate()
        {
            match self.send("Input.dispatchMouseEvent", event(kind, button, buttons), timeout) {
                Ok(_) if i == 1 => {
                    PRESSES.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
                Ok(_) => {}
                Err(_) if i == 0 => return Ok(false),
                Err(e) => return Err(e),
            }
        }
        Ok(true)
    }

    /// Double click: two trusted presses at the element's centre (the
    /// browser fires click, click, dblclick), or DOM events where no trusted
    /// click is possible.
    pub fn dblclick(&self, target: &Target, wait: Duration, timeout: Duration) -> Result<Value> {
        let settle = json!(self.hit_settle_ms(wait));
        let strict = json!(!self.shared.is_single_target());
        let held = json!(self.held_modifiers());
        let mut point = self.on_element(
            target,
            "dblclick",
            CLICK_PREP,
            &[json!(false), settle.clone(), strict.clone(), json!("left"), held.clone()],
            wait,
            timeout,
        )?;
        if point.get("hidden").and_then(Value::as_bool) == Some(true) {
            bail!(
                "a user can't double-click the element: it isn't visible at its place{}",
                point.get("instead").and_then(Value::as_str).map(|i| format!(" (try {i})")).unwrap_or_default()
            );
        }
        if point.get("covered").and_then(Value::as_bool) == Some(true)
            && point.get("synthetic").and_then(Value::as_bool) != Some(true)
        {
            bail!(
                "the element is covered by {} at its centre; close it or wait for it to go",
                point.get("covered_by").and_then(Value::as_str).unwrap_or("another element")
            );
        }
        if point.get("xframe").and_then(Value::as_bool) == Some(true) {
            let in_frame = point.get("__frame").and_then(Value::as_i64);
            match target {
                _ if in_frame.is_some() => {
                    match self.center_in_frame(in_frame.unwrap_or_default(), target, &point, timeout) {
                        Some((x, y)) => point = json!({ "x": x, "y": y }),
                        None => bail!("dblclick: element inside a cross-origin iframe has no box"),
                    }
                }
                Target::Ref(node) => match self.content_quad_center(*node, timeout) {
                    Some((x, y)) => point = json!({ "x": x, "y": y }),
                    None => bail!("dblclick: element is inside a cross-origin iframe without a box"),
                },
                _ => bail!("dblclick: element is inside a cross-origin iframe; target it by ref from `ax`"),
            }
        }
        if point.get("synthetic").and_then(Value::as_bool) == Some(true) {
            // CLICK_PREP already sent the first click's events.
            self.on_element(target, "dblclick", DBLCLICK_REST, std::slice::from_ref(&held), wait, timeout)?;
            return Ok(point);
        }
        let (Some(x), Some(y)) = (point.get("x").and_then(Value::as_f64), point.get("y").and_then(Value::as_f64))
        else {
            return Ok(point);
        };
        let steps = [
            ("mouseMoved", "none", 0, 0),
            ("mousePressed", "left", 1, 1),
            ("mouseReleased", "left", 0, 1),
            ("mousePressed", "left", 1, 2),
            ("mouseReleased", "left", 0, 2),
        ];
        for (i, (kind, button, buttons, count)) in steps.into_iter().enumerate() {
            let sent = self.send(
                "Input.dispatchMouseEvent",
                json!({ "type": kind, "x": x, "y": y, "button": button, "buttons": buttons, "clickCount": count }),
                timeout,
            );
            match sent {
                Ok(_) => {}
                Err(_) if i == 0 => {
                    self.on_element(
                        target,
                        "dblclick",
                        CLICK_PREP,
                        &[json!(true), settle.clone(), strict.clone(), json!("left"), held.clone()],
                        wait,
                        timeout,
                    )?;
                    self.on_element(target, "dblclick", DBLCLICK_REST, std::slice::from_ref(&held), wait, timeout)?;
                    return Ok(json!({ "synthetic": true }));
                }
                Err(e) => return Err(e),
            }
        }
        Ok(point)
    }

    /// Drag `from` onto `to`.
    ///
    /// The drag is a real one, as Playwright's: a trusted press over `from`
    /// and moves in steps, with Chrome told to hand a drag it starts to us
    /// (`Input.setInterceptDrags`). Chrome starts no native drag from
    /// synthetic mouse input on its own; when the page makes the source
    /// draggable (a `draggable` attribute, or one set on pointer down, as
    /// React Aria does) it reports the drag it would have started
    /// (`Input.dragIntercepted`), and the rest of the path is driven with
    /// `Input.dispatchDragEvent`: enter and over at each point, drop at the
    /// target. Returns `{html5: true, dropped, path: "drag"}`, `dropped`
    /// being whether the page took the drop.
    ///
    /// No drag started (a slider, a pointer-driven sortable list): the held
    /// mouse was a plain mouse drag and is released over `to`: `{from, to,
    /// path: "mouse"}`.
    ///
    /// The page cancelled the browser's drag (`dragstart`), to follow the mouse
    /// itself: the same, and no drag events of ours on top.
    ///
    /// An engine that cannot intercept drags (no `Input.setInterceptDrags`,
    /// or one that never reports a drag) gets the events a browser fires,
    /// dragstart through dragend, from the page, for a `draggable` source
    /// (`{html5: true, dropped, path: "synthetic"}`), with one DataTransfer
    /// shared from start to drop.
    ///
    /// The target is scrolled into view only once the source is held, as
    /// Playwright does: scrolling it into view first could move the source
    /// out from under the press point, and the press would then land on (and
    /// drag) whatever had scrolled there.
    pub fn drag(
        &self,
        from: &Target,
        to: &Target,
        from_at: Option<[f64; 2]>,
        to_at: Option<[f64; 2]>,
        wait: Duration,
        timeout: Duration,
    ) -> Result<Value> {
        let settle = json!(self.hit_settle_ms(wait));
        let prep = [settle, json!(self.held_modifiers())];
        let a = self.on_element(from, "drag", HOVER_PREP, &prep, wait, timeout)?;
        let resolve_to = || self.on_element(to, "drag", HOVER_PREP, &prep, wait, timeout).map(|b| at_offset(b, to_at));
        let a = at_offset(a, from_at);
        let Some((ax, ay)) = drag_point(&a) else {
            // No on-screen point for the source (a covered element, a frame
            // out of reach): a draggable source still gets the page-side drag.
            if let Some(synthetic) = self.drag_synthetic(from, to, wait, timeout)? {
                return Ok(synthetic);
            }
            resolve_to()?;
            bail!("drag: no on-screen point for both elements (inside a cross-origin iframe?)");
        };
        let held = match self.send("Input.setInterceptDrags", json!({ "enabled": true }), timeout) {
            Ok(_) => {
                let r = self.drag_with_intercept((ax, ay), &resolve_to, timeout);
                // Whatever happened, Chrome gets its own drags back.
                let _ = self.send("Input.setInterceptDrags", json!({ "enabled": false }), timeout);
                let js = format!(
                    "(() => {{ {IN_EACH_FRAME} const d = window.__nvDragStart; if (!d) return; \
                     each((w) => w.removeEventListener('dragstart', d.on, true)); delete window.__nvDragStart; }})()"
                );
                self.client.post_harmless("Runtime.evaluate", json!({ "expression": js }), Some(&self.session_id));
                r?
            }
            Err(_) => {
                if let Some(synthetic) = self.drag_synthetic(from, to, wait, timeout)? {
                    return Ok(synthetic);
                }
                self.drag_mouse((ax, ay), &resolve_to, timeout)?
            }
        };
        match held {
            Held::Done(r, (bx, by)) => {
                self.moved_to(bx, by);
                // An engine can take the command and still never report a
                // drag (Lightpanda): a source that is draggable after the
                // held mouse gets the page-side drag.
                if r["path"] == "mouse" {
                    if let Some(synthetic) = self.drag_synthetic(from, to, wait, timeout)? {
                        return Ok(synthetic);
                    }
                }
                Ok(r)
            }
            Held::Refused(r, (bx, by)) => {
                self.moved_to(bx, by);
                Ok(r)
            }
            Held::NoTarget(b) => {
                // No on-screen point for the target (a drop zone that appears
                // only once the drag starts, a covered target, a frame out
                // of reach): the held drag was let go; a draggable source
                // still gets the page-side drag.
                if let Some(synthetic) = self.drag_synthetic(from, to, wait, timeout)? {
                    return Ok(synthetic);
                }
                b?;
                bail!("drag: no on-screen point for both elements (inside a cross-origin iframe?)");
            }
        }
    }

    /// The page-side drag for a `draggable` source: the events a browser
    /// fires, dragstart through dragend, with one DataTransfer shared from
    /// start to drop. `None` when the source is not draggable, or the page
    /// cancels the drag.
    fn drag_synthetic(&self, from: &Target, to: &Target, wait: Duration, timeout: Duration) -> Result<Option<Value>> {
        if self.on_element(from, "drag", DRAG_IS_HTML5, &[], wait, timeout)? != Value::Bool(true) {
            return Ok(None);
        }
        let held = [json!(self.held_modifiers())];
        if self.on_element(from, "drag", DRAG_START, &held, wait, timeout)? == Value::Bool(false) {
            return Ok(None);
        }
        let dropped = self.on_element(to, "drag", DRAG_DROP, &held, wait, timeout)?;
        Ok(Some(json!({ "html5": true, "dropped": dropped, "path": "synthetic" })))
    }

    /// Press at `a`, move off it past the drag threshold, find the target
    /// (scrolling it into view), move in steps to it, release: the held mouse.
    fn drag_mouse(&self, a: (f64, f64), resolve_to: &dyn Fn() -> Result<Value>, timeout: Duration) -> Result<Held> {
        self.mouse_event("mouseMoved", a.0, a.1, "none", 0, timeout)?;
        self.mouse_event("mousePressed", a.0, a.1, "left", 1, timeout)?;
        let mut at = a;
        for (dx, dy) in DRAG_START_STEPS {
            at = (a.0 + dx, a.1 + dy);
            self.mouse_event("mouseMoved", at.0, at.1, "left", 1, timeout)?;
        }
        let to = resolve_to();
        let Some(b) = to.as_ref().ok().and_then(drag_point) else {
            self.mouse_event("mouseReleased", at.0, at.1, "left", 0, timeout)?;
            return Ok(Held::NoTarget(to));
        };
        for i in 1..=DRAG_STEPS {
            let t = i as f64 / DRAG_STEPS as f64;
            self.mouse_event("mouseMoved", at.0 + (b.0 - at.0) * t, at.1 + (b.1 - at.1) * t, "left", 1, timeout)?;
        }
        self.mouse_event("mouseReleased", b.0, b.1, "left", 0, timeout)?;
        let r = json!({ "from": { "x": a.0, "y": a.1 }, "to": { "x": b.0, "y": b.1 }, "path": "mouse" });
        Ok(Held::Done(r, b))
    }

    fn mouse_event(&self, kind: &str, x: f64, y: f64, button: &str, buttons: u8, timeout: Duration) -> Result<Value> {
        self.send(
            "Input.dispatchMouseEvent",
            json!({ "type": kind, "x": x, "y": y, "button": button, "buttons": buttons, "clickCount": 1 }),
            timeout,
        )
    }

    /// The drag with `Input.setInterceptDrags` on: see [`Page::drag`].
    fn drag_with_intercept(
        &self,
        a: (f64, f64),
        resolve_to: &dyn Fn() -> Result<Value>,
        timeout: Duration,
    ) -> Result<Held> {
        let mut events = self.client.subscribe();
        let session = self.session_id.clone();
        let js = format!(
            "(() => {{ {IN_EACH_FRAME} const d = {{ e: null, on: (e) => {{ d.e = e; }} }}; \
             each((w) => w.addEventListener('dragstart', d.on, true)); \
             Object.defineProperty(window, '__nvDragStart', {{ value: d, configurable: true }}); }})()"
        );
        self.client.post_harmless("Runtime.evaluate", json!({ "expression": js }), Some(&self.session_id));
        // The drag Chrome would have started, if it has, from what has come in.
        let intercepted = |events: &mut tokio::sync::broadcast::Receiver<Value>| -> Option<Value> {
            loop {
                match events.try_recv() {
                    Ok(e)
                        if e.get("method").and_then(Value::as_str) == Some("Input.dragIntercepted")
                            && e.get("sessionId").and_then(Value::as_str) == Some(session.as_str()) =>
                    {
                        return Some(e["params"]["data"].clone());
                    }
                    Ok(_) | Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => continue,
                    Err(_) => return None,
                }
            }
        };
        self.mouse_event("mouseMoved", a.0, a.1, "none", 0, timeout)?;
        self.mouse_event("mousePressed", a.0, a.1, "left", 1, timeout)?;
        // What the page has seen of a drag since the press: `dragstart` comes
        // within the move that starts one. Lightpanda takes the command, and
        // never starts a drag from the mouse.
        let begun = || -> Begun {
            if self.shared.is_single_target() {
                return Begun::No;
            }
            let js = "(() => { const d = window.__nvDragStart; return d && d.e ? (d.e.defaultPrevented ? 'refused' : 'yes') : 'no'; })()";
            let r = self.send("Runtime.evaluate", json!({ "expression": js, "returnByValue": true }), timeout);
            match r.ok().as_ref().and_then(|r| r["result"]["value"].as_str()) {
                Some("yes") => Begun::Yes,
                Some("refused") => Begun::Refused,
                _ => Begun::No,
            }
        };
        let refused = std::cell::Cell::new(false);
        // One move: the drag Chrome started on it, if any. Its report can come
        // a moment after the move's answer, and on a busy machine much later.
        let step = |x: f64, y: f64, events: &mut tokio::sync::broadcast::Receiver<Value>| -> Result<Option<Value>> {
            self.mouse_event("mouseMoved", x, y, "left", 1, timeout)?;
            let data = intercepted(events);
            if data.is_some() || refused.get() {
                return Ok(data);
            }
            match begun() {
                Begun::No => return Ok(intercepted(events)),
                Begun::Refused => {
                    refused.set(true);
                    return Ok(None);
                }
                Begun::Yes => {}
            }
            Ok(self.block_on(async {
                let wait = async {
                    loop {
                        match events.recv().await {
                            Ok(e)
                                if e.get("method").and_then(Value::as_str) == Some("Input.dragIntercepted")
                                    && e.get("sessionId").and_then(Value::as_str) == Some(session.as_str()) =>
                            {
                                return Some(e["params"]["data"].clone());
                            }
                            Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                            Err(_) => return None,
                        }
                    }
                };
                tokio::time::timeout(DRAG_REPORT, wait).await.ok().flatten()
            }))
        };
        // Off the source past the drag threshold, where Chrome starts a drag.
        let mut data = None;
        let mut at = a;
        for (dx, dy) in DRAG_START_STEPS {
            if data.is_some() {
                break;
            }
            at = (a.0 + dx, a.1 + dy);
            data = step(at.0, at.1, &mut events)?;
            if data.is_some() {
                self.drag_event("dragEnter", at.0, at.1, data.as_ref(), timeout)?;
            }
        }
        // The source is held: now the target may scroll into view.
        let to = resolve_to();
        let Some(b) = to.as_ref().ok().and_then(drag_point) else {
            if let Some(data) = data.as_ref() {
                let _ = self.drag_event("dragCancel", at.0, at.1, Some(data), timeout);
            }
            self.mouse_event("mouseReleased", at.0, at.1, "left", 0, timeout)?;
            return Ok(Held::NoTarget(to));
        };
        let mut path = Vec::new();
        for i in 1..=DRAG_STEPS {
            let t = i as f64 / DRAG_STEPS as f64;
            let (x, y) = (at.0 + (b.0 - at.0) * t, at.1 + (b.1 - at.1) * t);
            if data.is_none() {
                data = step(x, y, &mut events)?;
                if data.is_some() {
                    self.drag_event("dragEnter", x, y, data.as_ref(), timeout)?;
                }
            } else {
                path.push((x, y));
            }
        }
        let Some(data) = data else {
            // A drag may start with the last step: one more look, then it was a plain mouse drag.
            std::thread::sleep(Duration::from_millis(30));
            if let Some(data) = intercepted(&mut events) {
                return Ok(Held::Done(self.finish_drag(&data, &[], b, timeout)?, b));
            }
            self.mouse_event("mouseReleased", b.0, b.1, "left", 0, timeout)?;
            let r = json!({ "from": { "x": a.0, "y": a.1 }, "to": { "x": b.0, "y": b.1 }, "path": "mouse" });
            return Ok(if refused.get() { Held::Refused(r, b) } else { Held::Done(r, b) });
        };
        Ok(Held::Done(self.finish_drag(&data, &path, b, timeout)?, b))
    }

    /// The rest of an intercepted drag: over at each point, then the drop.
    fn finish_drag(&self, data: &Value, path: &[(f64, f64)], b: (f64, f64), timeout: Duration) -> Result<Value> {
        // Whether the page took the drop: Chrome sends `drop` only to a target
        // that accepted the last `dragover`.
        let js = format!(
            "(() => {{ {IN_EACH_FRAME} window.__nvDropped = false; \
             each((w) => w.addEventListener('drop', () => {{ window.__nvDropped = true; }}, {{ capture: true, once: true }})); }})()"
        );
        let _ = self.send("Runtime.evaluate", json!({ "expression": js }), timeout);
        for (x, y) in path {
            self.drag_event("dragOver", *x, *y, Some(data), timeout)?;
        }
        self.drag_event("dragOver", b.0, b.1, Some(data), timeout)?;
        self.drag_event("drop", b.0, b.1, Some(data), timeout)?;
        let dropped = self
            .send("Runtime.evaluate", json!({ "expression": "!!window.__nvDropped", "returnByValue": true }), timeout)
            .ok()
            .and_then(|v| v["result"]["value"].as_bool())
            .unwrap_or(false);
        Ok(json!({ "html5": true, "dropped": dropped, "path": "drag" }))
    }

    fn drag_event(&self, kind: &str, x: f64, y: f64, data: Option<&Value>, timeout: Duration) -> Result<Value> {
        self.send("Input.dispatchDragEvent", json!({ "type": kind, "x": x, "y": y, "data": data }), timeout)
    }

    fn moved_to(&self, x: f64, y: f64) {
        if let Ok(mut p) = self.pointer.lock() {
            p.x = x;
            p.y = y;
        }
    }

    /// Raw mouse input at viewport coordinates (CSS pixels, as in a
    /// screenshot at scale 1), for what has no element to aim at: a canvas,
    /// a map, a game. `move` goes from where the pointer is in `steps` events
    /// (held buttons stay held, so down, moves, up draws); `down`/`up` press
    /// and release at the pointer; `click` moves there and presses and
    /// releases `count` times; `wheel` scrolls by `delta` at the pointer.
    #[allow(clippy::too_many_arguments)]
    pub fn mouse(
        &self,
        action: &str,
        at: Option<(f64, f64)>,
        button: &str,
        count: u32,
        steps: u32,
        delta: (f64, f64),
        timeout: Duration,
    ) -> Result<Value> {
        let (name, bit) = match button {
            "right" => ("right", 2u8),
            "middle" => ("middle", 4u8),
            "left" | "" => ("left", 1u8),
            other => bail!("mouse --button takes left, right or middle, not {other:?}"),
        };
        let held = |b: u8| match () {
            _ if b & 1 != 0 => "left",
            _ if b & 2 != 0 => "right",
            _ if b & 4 != 0 => "middle",
            _ => "none",
        };
        let send = |kind: &str, x: f64, y: f64, button: &str, buttons: u8, clicks: u32| {
            self.send(
                "Input.dispatchMouseEvent",
                json!({ "type": kind, "x": x, "y": y, "button": button, "buttons": buttons, "clickCount": clicks }),
                timeout,
            )
        };
        let mut p = self.pointer.lock().map(|p| *p).unwrap_or_default();
        if matches!(action, "move" | "click") && at.is_none() {
            bail!("mouse {action} needs x and y");
        }
        // A point: the pointer goes there first (`down`, `up` and `wheel`
        // over a target go to its center).
        if let Some((x, y)) = at {
            let n = steps.max(1);
            for i in 1..=n {
                let t = i as f64 / n as f64;
                send("mouseMoved", p.x + (x - p.x) * t, p.y + (y - p.y) * t, held(p.buttons), p.buttons, 0)?;
            }
            p.x = x;
            p.y = y;
        }
        match action {
            "move" => {}
            "down" => {
                p.buttons |= bit;
                send("mousePressed", p.x, p.y, name, p.buttons, 1)?;
            }
            "up" => {
                p.buttons &= !bit;
                send("mouseReleased", p.x, p.y, name, p.buttons, 1)?;
            }
            "click" => {
                for c in 1..=count.max(1) {
                    send("mousePressed", p.x, p.y, name, p.buttons | bit, c)?;
                    send("mouseReleased", p.x, p.y, name, p.buttons, c)?;
                }
            }
            "wheel" => {
                self.send(
                    "Input.dispatchMouseEvent",
                    json!({ "type": "mouseWheel", "x": p.x, "y": p.y, "deltaX": delta.0, "deltaY": delta.1,
                            "button": "none", "buttons": p.buttons }),
                    timeout,
                )?;
            }
            other => bail!("mouse takes move, down, up, click or wheel, not {other:?}"),
        }
        if let Ok(mut slot) = self.pointer.lock() {
            *slot = p;
        }
        let buttons: Vec<&str> = [(1u8, "left"), (2, "right"), (4, "middle")]
            .iter()
            .filter(|(b, _)| p.buttons & b != 0)
            .map(|(_, n)| *n)
            .collect();
        Ok(json!({ "x": p.x, "y": p.y, "held": buttons }))
    }

    /// Put the focus on `target` before something is typed, or leave it
    /// where it is: whether the element took it, and whether what is typed
    /// now is a secret (see [`secret_js`]).
    fn focus_to_type(
        &self,
        target: Option<&Target>,
        what: &str,
        wait: Duration,
        timeout: Duration,
    ) -> Result<(bool, bool)> {
        let (took, secret) = match target {
            Some(target) => {
                let v = self.on_element(target, what, FOCUS_EL, &[], wait, timeout)?;
                (v["took"] == true, v["secret"].as_bool())
            }
            None => match self.evaluate_raw(TYPES_SECRET_COUNTED, timeout) {
                Err(e) if !navigated_away(&e) => return Err(e),
                v => (true, v.ok().and_then(|v| v.as_bool())),
            },
        };
        // The focus is in a frame of another site: that frame knows. One in
        // another process (a user's browser) can't be asked: taken for one,
        // a value left out does less harm than a password shown.
        let secret = secret.or_else(|| {
            let ask = format!("document.hasFocus() ? {TYPES_SECRET} : null");
            let mut frames = self.foreign_frames(timeout).into_iter();
            frames.find_map(|(_, context)| self.evaluate_in(context, &ask, timeout).ok()?.as_bool())
        });
        Ok((took, secret.unwrap_or(true)))
    }

    /// Press or release one key (`down`), without the other half. Whether
    /// it is a character of a secret.
    pub fn key_event(&self, name: &str, down: bool, timeout: Duration) -> Result<bool> {
        let (key, code, vk, text) = key_info(name).ok_or_else(|| {
            anyhow::anyhow!("unknown key {name:?} (use Shift, Control, ArrowDown, a single character, …)")
        })?;
        let mut held = self.shared.held_keys(&self.session_id);
        // (Named by its place on the keyboard: `a` and `A` are one key.)
        let this = (if code.is_empty() { key.clone() } else { code.clone() }, modifier_bit(&key).unwrap_or(0));
        // Down already: what a key does that is not let go of.
        let repeats = down && held.contains(&this);
        held.retain(|key| *key != this);
        if down {
            held.push(this);
        }
        let modifiers = held.iter().fold(0, |bits, (_, bit)| bits | bit);
        let (key, text) = with_modifiers(key, text, modifiers);
        let secret = types_a_character(&text) && self.focus_to_type(None, "keydown", timeout, timeout)?.1;
        let mut event = json!({
            "type": if !down { "keyUp" } else if text.is_some() { "keyDown" } else { "rawKeyDown" },
            "key": key, "code": code, "windowsVirtualKeyCode": vk, "modifiers": modifiers, "autoRepeat": repeats,
        });
        if let (true, Some(t)) = (down, &text) {
            event["text"] = json!(t);
        }
        self.send("Input.dispatchKeyEvent", event, timeout)?;
        self.shared.hold_keys(&self.session_id, held);
        Ok(secret)
    }

    /// Insert text at the caret in one go (`Input.insertText`): like a paste
    /// or an IME commit, no per-key events. Whether it is a secret.
    pub fn insert_text(&self, target: Option<&Target>, text: &str, wait: Duration, timeout: Duration) -> Result<bool> {
        let (_, secret) = self.focus_to_type(target, "insert-text", wait, timeout)?;
        self.send("Input.insertText", json!({ "text": text }), timeout)?;
        Ok(secret)
    }

    /// Move the mouse over the element (opens hover menus and tooltips).
    /// Returns `{synthetic: true}` when only DOM events could be sent.
    pub fn hover(&self, target: &Target, wait: Duration, timeout: Duration) -> Result<Value> {
        let settle = json!(self.hit_settle_ms(wait));
        let mut point =
            self.on_element(target, "hover", HOVER_PREP, &[settle, json!(self.held_modifiers())], wait, timeout)?;
        if point.get("xframe").and_then(Value::as_bool) == Some(true) {
            let center = match (target, point.get("__frame").and_then(Value::as_i64)) {
                (_, Some(context)) => self.center_in_frame(context, target, &point, timeout),
                (Target::Ref(node), None) => self.content_quad_center(*node, timeout),
                _ => None,
            };
            match center {
                Some((x, y)) => point = json!({ "x": x, "y": y }),
                None => bail!("hover: element is inside a cross-origin iframe; target it by ref from `ax`"),
            }
        }
        if let (Some(x), Some(y)) = (point.get("x").and_then(Value::as_f64), point.get("y").and_then(Value::as_f64)) {
            self.moved_to(x, y);
            self.send(
                "Input.dispatchMouseEvent",
                json!({ "type": "mouseMoved", "x": x, "y": y, "button": "none", "buttons": 0 }),
                timeout,
            )?;
            // :hover styles apply on the next frame; let two pass so an `ax`
            // right after sees the opened menu.
            self.evaluate_raw(
                &format!("new Promise((r) => {{ {OWN_TIME} requestAnimationFrame(() => requestAnimationFrame(() => r(true))); setTimeout(() => r(false), 250); }})"),
                timeout,
            )?;
        }
        Ok(point)
    }

    /// Set an input/textarea/contenteditable's value (native setter + events).
    /// One round trip when the field is ready at once (the usual case):
    /// [`FILL_READY_EL`] checks and fills in the same call. A field that
    /// is not ready yet takes the two-step path, which finds the element
    /// again after the wait (a page can replace a field as it enables it).
    /// Whether the value is a secret.
    pub fn fill(&self, target: &Target, value: &str, force: bool, wait: Duration, timeout: Duration) -> Result<bool> {
        if !force {
            let check_box = json!(!self.shared.is_single_target());
            let done = self.on_element(target, "fill", &FILL_READY_EL, &[json!(value), check_box], wait, timeout)?;
            if done != json!(NOT_READY) {
                return Ok(done == true);
            }
        }
        self.field_ready(target, force, wait, timeout)?;
        Ok(self.on_element(target, "fill", FILL_EL, &[json!(value)], wait, timeout)? == true)
    }

    /// Wait for a field a user could type into (see [`FIELD_READY`]), unless
    /// `force`. Waits as long as the element wait.
    pub fn field_ready(&self, target: &Target, force: bool, wait: Duration, timeout: Duration) -> Result<()> {
        if force {
            return Ok(());
        }
        let settle = json!(wait.as_millis() as u64);
        let check_box = json!(!self.shared.is_single_target());
        self.on_element(target, "fill", FIELD_READY, &[settle, check_box], wait, timeout)?;
        Ok(())
    }

    /// Pick `<select>` options by value or label; returns the chosen labels.
    pub fn select(
        &self,
        target: &Target,
        values: &[String],
        add: bool,
        wait: Duration,
        timeout: Duration,
    ) -> Result<Value> {
        self.on_element(target, "select", SELECT_EL, &[json!(values), json!(add)], wait, timeout)
    }

    /// Scroll: an element into view (or inside it by `dy`), else the window.
    pub fn scroll(
        &self,
        target: Option<&Target>,
        dy: Option<f64>,
        to: Option<&str>,
        wait: Duration,
        timeout: Duration,
    ) -> Result<Value> {
        if let Some(target) = target {
            if let Some(to) = to.filter(|t| !matches!(*t, "top" | "bottom")) {
                bail!("scroll --to takes top|bottom, got {to:?}");
            }
            let args = [json!(dy.unwrap_or(0.0)), json!(to), json!(LAZY_GROW.as_millis() as u64)];
            return self.on_element(target, "scroll", SCROLL_EL, &args, wait, timeout);
        }
        let action = match to {
            Some("top") => "window.scrollTo({ top: 0, behavior: 'instant' })".to_string(),
            // At the end already: wait for a page that loads more to grow.
            Some("bottom") => format!(
                "{OWN_TIME} const d = document.documentElement, h = d.scrollHeight, until = Date.now() + {}; \
                 if (window.scrollY + window.innerHeight >= h - 2) \
                   while (d.scrollHeight <= h && Date.now() < until) await new Promise((r) => setTimeout(r, 50)); \
                 window.scrollTo({{ top: d.scrollHeight, behavior: 'instant' }})",
                LAZY_GROW.as_millis()
            ),
            Some(other) => bail!("scroll --to takes top|bottom, got {other:?}"),
            None => format!("window.scrollBy({{ top: {}, behavior: 'instant' }})", dy.unwrap_or(800.0)),
        };
        self.evaluate_raw(
            &format!("(async () => {{ {action}; return {{ scrollY: Math.round(window.scrollY), scrollHeight: document.documentElement.scrollHeight, viewport: window.innerHeight }}; }})()"),
            timeout,
        )
    }

    /// Focus `target` (if any), then press a key or chord like `Enter`,
    /// `Control+a`, `Shift+Tab`.
    /// Says whether the key may start a navigation (Enter on a form field,
    /// link or button, unless the page handled the form's submit or its
    /// checks held it back), so the caller knows to wait for one; other
    /// keys cost no navigation grace. And the fields that failed.
    pub fn press(&self, target: Option<&Target>, chord: &str, wait: Duration, timeout: Duration) -> Result<Pressed> {
        let enter = matches!(chord.to_ascii_lowercase().as_str(), "enter" | "return");
        let parts: Vec<&str> = chord.split('+').filter(|p| !p.is_empty()).collect();
        let parts = if chord.ends_with("++") || chord == "+" {
            let mut p = parts;
            p.push("+");
            p
        } else {
            parts
        };
        let Some((last, mods)) = parts.split_last() else {
            bail!("press needs a key, e.g. Enter, Tab, Control+a");
        };
        // Those held with `keydown` apply, as on a real keyboard.
        let mut modifiers = self.held_modifiers();
        for m in mods {
            modifiers |= modifier_bit(m)
                .ok_or_else(|| anyhow::anyhow!("press: unknown modifier {m:?} (use Control, Shift, Alt, Meta)"))?;
        }
        let (key, code, vk, text) = key_info(last).ok_or_else(|| {
            anyhow::anyhow!("press: unknown key {last:?} (use Enter, Tab, Escape, ArrowDown, a single character, …)")
        })?;
        let (key, text) = with_modifiers(key, text, modifiers);
        // Which field gets a character is asked; any other key says nothing.
        let types = types_a_character(&text);
        let secret = (types || target.is_some()) && self.focus_to_type(target, "press", wait, timeout)?.1 && types;
        // Enter navigates only from a form control, a link or a button.
        // (Cross-origin frames hide their focus: assume it might.) Asked
        // once the key is known to be sent: a form's watch is read after.
        let (may_navigate, hash, form) = if enter {
            match self.evaluate_raw(&format!("(() => {{ {OWN_TIME} return {ENTER_MAY_NAVIGATE}; }})()"), timeout).ok() {
                Some(Value::Bool(b)) => (b, false, false),
                Some(Value::String(s)) if s == "hash" => (true, true, false),
                Some(Value::String(s)) if s == "form" => (true, false, true),
                _ => (true, false, false),
            }
        } else {
            (false, false, false)
        };
        let mut down = json!({
            "type": if text.is_some() { "keyDown" } else { "rawKeyDown" },
            "key": key, "code": code, "windowsVirtualKeyCode": vk, "modifiers": modifiers,
        });
        if let Some(t) = &text {
            down["text"] = json!(t);
            down["unmodifiedText"] = json!(t);
        }
        let up =
            json!({ "type": "keyUp", "key": key, "code": code, "windowsVirtualKeyCode": vk, "modifiers": modifiers });
        let counted = types || self.shared.login_windows.may_open(&self.session_id);
        if counted && !types {
            let _ = self.evaluate_raw(TYPES_SECRET_COUNTED, timeout);
        }
        let sent = self.send_keys(&[(down, up)], counted, timeout);
        // The form's watch: what the page did with the submit (and stop
        // watching, the key sent or not).
        let verdict = form.then(|| self.nav_planned(timeout));
        sent?;
        // A hash-routed page renders the view the link names in its
        // `hashchange` listener, a task after the URL changed: a read right
        // after the press saw the old view (25 reads in 39 here).
        if hash {
            self.hash_settled(timeout);
        }
        let Some(verdict) = verdict else {
            return Ok(Pressed { may_navigate, invalid: None, secret });
        };
        Ok(Pressed {
            may_navigate: verdict.go != Some(false),
            invalid: (!verdict.invalid.is_empty()).then(|| json!({ "fields": verdict.invalid, "more": verdict.more })),
            secret,
        })
    }

    /// Type text key by key into `target` (or the focused element): real
    /// keyDown/keyUp per character, so key listeners and autocomplete fire.
    /// Whether any of it is a secret.
    pub fn type_text(&self, target: Option<&Target>, text: &str, wait: Duration, timeout: Duration) -> Result<bool> {
        let (took, mut secret) = self.focus_to_type(target, "type", wait, timeout)?;
        // Keys go to whatever has focus: typing after a focus that didn't
        // take would land in another field.
        if !took {
            bail!("the element did not take focus (disabled, hidden, or not focusable); nothing was typed");
        }
        let keys = |c: char| {
            let s = c.to_string();
            let (key, code, vk, _) = key_info(&s).unwrap_or((s.clone(), String::new(), 0, None));
            let key = |kind: &str| json!({ "type": kind, "key": key, "code": code, "windowsVirtualKeyCode": vk });
            let (mut down, up) = (key("keyDown"), key("keyUp"));
            (down["text"], down["unmodifiedText"]) = (json!(s), json!(s));
            (down, up)
        };
        for (n, line) in text.split('\n').enumerate() {
            if n > 0 {
                self.press(None, "Enter", wait, timeout)?;
                // Enter may bring the next field (the password after the name).
                if !line.is_empty() {
                    secret |= self.focus_to_type(None, "type", wait, timeout)?.1;
                }
            }
            self.send_keys(&line.chars().map(keys).collect::<Vec<_>>(), true, timeout)?;
        }
        Ok(secret)
    }

    /// Keys, one after the other: each its press and its release. `counted`:
    /// the page counts them (see [`Page::keys_lost`]).
    fn send_keys(&self, keys: &[(Value, Value)], counted: bool, timeout: Duration) -> Result<()> {
        let _busy = self.shared.login_windows.busy(&self.session_id);
        // `pressed`: the page has the press of the first of them already.
        let (mut from, mut pressed) = (0, false);
        let counted = counted && self.shared.login_windows.is_nobody_there();
        let all = format!("window.__nvKeys ? window.__nvKeys.all({}) : null", keys.len());
        let all = json!({ "expression": all, "awaitPromise": true, "returnByValue": true });
        while from < keys.len() {
            let mut came = None;
            for (n, (down, up)) in keys.iter().enumerate().skip(from) {
                if !(pressed && n == from) {
                    self.send("Input.dispatchKeyEvent", down.clone(), timeout)?;
                }
                // Asked before the last one goes out: the page's word is here
                // with that one's answer, and costs no round trip.
                if counted && n + 1 == keys.len() {
                    came = Some(self.client.post_kept("Runtime.evaluate", all.clone(), Some(&self.session_id)));
                }
                self.send("Input.dispatchKeyEvent", up.clone(), timeout)?;
            }
            let Some(came) = came else { break };
            let came = self.block_on(came.answer(ALL_CAME));
            if came.is_ok_and(|r| r.pointer("/result/value") == Some(&json!(true))) {
                self.shared.login_windows.input_came(&self.session_id);
                break;
            }
            match self.keys_lost(keys.len(), timeout)? {
                Some((down, up)) if up >= from && (up..=up + 1).contains(&down) => (from, pressed) = (up, down > up),
                _ => break,
            }
        }
        Ok(())
    }

    /// A window for a login that opens while keys are sent takes the rest of
    /// them. How many presses and releases of these `sent` had come before one
    /// that is closed by now; None when nothing was lost by one. The page is
    /// asked even while no request seems to be open: Chrome tells of one that
    /// the last key made by the time the answer is here.
    fn keys_lost(&self, sent: usize, timeout: Duration) -> Result<Option<(usize, usize)>> {
        let windows = &self.shared.login_windows;
        let came = self.evaluate_raw("window.__nvKeys ? window.__nvKeys(false) : null", timeout).ok();
        let count = |at: usize| came.as_ref()?.get(at)?.as_u64().map(|n| n as usize);
        let (Some(down), Some(up)) = (count(0), count(1)) else { return Ok(None) };
        if down >= sent && up >= sent {
            windows.input_came(&self.session_id);
            return Ok(None);
        }
        if self.block_on(super::login_window::undelivered(&self.shared, &self.session_id)) {
            return Ok(Some((down, up)));
        }
        match windows.over(&self.session_id) {
            Some(why) if down < sent => bail!("{why}: {down} of {sent} keys reached it"),
            _ => Ok(None),
        }
    }

    /// Set the files of an `<input type=file>`. The browser takes them from
    /// this machine's disk by their path. One that can't read them there (in
    /// the cloud, in a container, in a package that keeps to a folder of its
    /// own) is sent what is in them.
    pub fn upload(&self, target: &Target, files: &[String], wait: Duration, timeout: Duration) -> Result<()> {
        let files: Vec<Handed> = files.iter().map(|f| Handed::of(f)).collect::<Result<_>>()?;
        let result = self.hand_over(target, &files, wait, timeout);
        for group in ["nv-upload", "nv-ref"] {
            self.post("Runtime.releaseObjectGroup", json!({ "objectGroup": group }));
        }
        result
    }

    fn hand_over(&self, target: &Target, files: &[Handed], wait: Duration, timeout: Duration) -> Result<()> {
        // The field, if it takes these files, as a remote object.
        let folder = files.iter().find(|f| f.folder).map(|f| f.name.as_str());
        let asked = [json!(files.len()), json!(folder)];
        let field = match target {
            Target::Ref(node) => {
                let look = format!("function (...asked) {{ return ({UPLOAD_FIELD})(this, ...asked); }}");
                self.call_on_ref(*node, &look, &asked, false, timeout)?.1.context(UPLOAD_GONE)?
            }
            _ => {
                let finder = finder_expr(target, wait_budget_ms(wait, timeout), "upload");
                let [count, folder] = &asked;
                self.kept(
                    &format!(
                        "(async () => {{ {OWN_TIME} return ({UPLOAD_FIELD})(await {finder}, {count}, {folder}); }})()"
                    ),
                    None,
                    timeout,
                )?
            }
        };
        let (read, types) = self.reads_files(files, timeout)?;
        if !read {
            return self.send_files(&field, files, &types);
        }
        let paths: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
        self.send("DOM.setFileInputFiles", json!({ "files": paths, "objectId": field }), timeout)
            .map_err(|e| anyhow::anyhow!("upload: {e:#}"))?;
        Ok(())
    }

    /// Whether the browser reads these files where they are, and the type it
    /// gives each, if it gives any. Asked on a file input that isn't in the
    /// page, so the page hears nothing of it. For a path that isn't there,
    /// Chrome makes a `File` too, of size 0 and with the time of now, and
    /// the other engines refuse the command. Not every engine makes one of a
    /// folder, so a file in it stands for it.
    fn reads_files(&self, files: &[Handed], timeout: Duration) -> Result<(bool, Vec<String>)> {
        let asked: Vec<Handed> =
            files.iter().filter_map(|f| if f.folder { f.file_in() } else { Some(f.clone()) }).collect();
        if asked.is_empty() {
            return Ok((true, Vec::new()));
        }
        let paths: Vec<&str> = asked.iter().map(|f| f.path.as_str()).collect();
        let input = match self.files_there(&paths, timeout).map_err(|e| format!("{e:#}")) {
            Ok(input) => input,
            // -32601: the browser has no such command, for no file.
            Err(e) if e.contains("the browser refused DOM.setFileInputFiles") && !e.contains("-32601") => {
                return Ok((false, Vec::new()));
            }
            Err(e) => bail!("upload: {e}"),
        };
        let known: Vec<Value> = asked.iter().map(|f| json!([f.size, f.time])).collect();
        let seen = self.call_on(&input, UPLOAD_SEEN, json!([{ "value": known }]), timeout)?;
        let types = seen["types"].as_array().into_iter().flatten();
        Ok((seen["read"] == true, types.map(|t| t.as_str().unwrap_or_default().to_string()).collect()))
    }

    /// Give the field files made in the page of what is in ours: for a
    /// browser that can't read them on this machine's disk.
    fn send_files(&self, field: &str, files: &[Handed], types: &[String]) -> Result<()> {
        if let Some(folder) = files.iter().find(|f| f.folder) {
            bail!(
                "upload: the browser can't read this machine's disk, and a folder can't be sent to it: {}",
                folder.name
            );
        }
        let size: u64 = files.iter().map(|f| f.size).sum();
        if size > SEND_FILES_MAX {
            let what = match files {
                [one] => format!("{} ({} MB) is", one.name, size.div_ceil(1_000_000)),
                _ => format!("these {} files ({} MB) are", files.len(), size.div_ceil(1_000_000)),
            };
            bail!(
                "upload: the browser can't read this machine's disk, and {what} too much to send to it: \
                 {} MB at most",
                SEND_FILES_MAX / 1_000_000
            );
        }
        // The parts wait in an array that only this call knows of.
        let object = self.send(
            "Runtime.callFunctionOn",
            json!({ "objectId": field, "functionDeclaration": "function () { return []; }", "objectGroup": "nv-upload" }),
            CMD_TIMEOUT,
        )?;
        let parts = object.pointer("/result/objectId").and_then(Value::as_str).unwrap_or_default().to_string();
        for (i, f) in files.iter().enumerate() {
            use base64::Engine as _;
            use std::io::Read as _;
            let at = |e: std::io::Error| anyhow::anyhow!("upload: {}: {e}", f.path);
            let mut file = std::fs::File::open(&f.path).map_err(at)?;
            let mut left = f.size;
            while left > 0 {
                // A file that has shrunk ends too early: that is an error.
                let mut part = vec![0; left.min(SEND_FILES_PART as u64) as usize];
                file.read_exact(&mut part).map_err(at)?;
                left -= part.len() as u64;
                let part = base64::engine::general_purpose::STANDARD.encode(&part);
                self.call_on(&parts, UPLOAD_PART, json!([{ "value": i }, { "value": part }]), CMD_TIMEOUT)?;
            }
        }
        let kind = |i: usize| match types.get(i) {
            Some(told) if types.len() == files.len() => told,
            _ => crate::http::media_type(&files[i].name).unwrap_or_default(),
        };
        let about: Vec<Value> =
            files.iter().enumerate().map(|(i, f)| json!({ "name": f.name, "type": kind(i), "time": f.time })).collect();
        let given =
            self.call_on(field, UPLOAD_GIVE, json!([{ "objectId": parts }, { "value": about }]), CMD_TIMEOUT)?;
        if given.as_u64() != Some(size) {
            bail!("upload: the page didn't take the files (its field holds {given} bytes of {size})");
        }
        Ok(())
    }

    /// A file input with files of the browser's own disk, as a remote object
    /// of the group `nv-upload`. It is in no page, and in a world of
    /// navigera's own where there is one, so the page can't look into them.
    fn files_there(&self, paths: &[&str], timeout: Duration) -> Result<String> {
        let world = self.send(
            "Page.createIsolatedWorld",
            json!({ "frameId": self.target_id, "worldName": "navigera" }),
            timeout,
        );
        let world = world.ok().and_then(|w| w["executionContextId"].as_i64());
        let input = self.kept(
            "(() => { const i = document.createElementNS('http://www.w3.org/1999/xhtml', 'input'); \
             i.type = 'file'; i.multiple = true; return i; })()",
            world,
            timeout,
        )?;
        self.send("DOM.setFileInputFiles", json!({ "files": paths, "objectId": input }), timeout)?;
        Ok(input)
    }

    /// Whether the browser sees what is in `folder` on this machine.
    pub fn sees_folder(&self, folder: &std::path::Path) -> Result<bool> {
        let file = folder.join(format!(".navigera-{}", std::process::id()));
        std::fs::write(&file, "?")?;
        let sees = Handed::of(&file.display().to_string()).and_then(|f| self.reads_files(&[f], CMD_TIMEOUT));
        let _ = std::fs::remove_file(&file);
        self.post("Runtime.releaseObjectGroup", json!({ "objectGroup": "nv-upload" }));
        Ok(sees?.0)
    }

    /// Copy a file of `size` bytes from the browser's disk, where it is
    /// `there`, to `to` on this one.
    pub fn bring_file(&self, there: &str, size: u64, to: &std::path::Path) -> Result<()> {
        if size > SEND_FILES_MAX {
            bail!(
                "{} MB is too much to bring here ({} MB at most)",
                size.div_ceil(1_000_000),
                SEND_FILES_MAX / 1_000_000
            );
        }
        let copy = || -> Result<()> {
            use base64::Engine as _;
            use std::io::Write as _;
            let input = self.files_there(&[there], CMD_TIMEOUT)?;
            let mut file = std::fs::File::create(to)?;
            let mut at = 0;
            while at < size {
                let ends = (at + SEND_FILES_PART as u64).min(size);
                let part =
                    self.call_on(&input, BRING_PART, json!([{ "value": at }, { "value": ends }]), CMD_TIMEOUT)?;
                let part = base64::engine::general_purpose::STANDARD.decode(part.as_str().unwrap_or_default())?;
                if part.len() as u64 != ends - at {
                    bail!("the browser can't read it");
                }
                file.write_all(&part)?;
                at = ends;
            }
            Ok(())
        };
        let copied = copy();
        self.post("Runtime.releaseObjectGroup", json!({ "objectGroup": "nv-upload" }));
        if copied.is_err() {
            let _ = std::fs::remove_file(to);
        }
        copied
    }

    /// Evaluate `expression` (in `world`, or the page's own) and keep what
    /// it gives there, as a remote object of the group `nv-upload`.
    fn kept(&self, expression: &str, world: Option<i64>, timeout: Duration) -> Result<String> {
        let mut params = json!({ "expression": expression, "awaitPromise": true, "objectGroup": "nv-upload" });
        if let Some(world) = world {
            params["contextId"] = json!(world);
        }
        let res = self.send("Runtime.evaluate", params, timeout)?;
        if let Some(details) = res.get("exceptionDetails") {
            bail!("{}", exception_message(details));
        }
        let object = res.pointer("/result/objectId").and_then(Value::as_str);
        object.map(str::to_string).ok_or_else(|| anyhow::anyhow!(UPLOAD_GONE))
    }

    /// Call `function` on a kept object; `args` as the protocol has them.
    fn call_on(&self, object: &str, function: &str, args: Value, timeout: Duration) -> Result<Value> {
        let res = self.send(
            "Runtime.callFunctionOn",
            json!({ "objectId": object, "functionDeclaration": function, "arguments": args, "returnByValue": true, "awaitPromise": true }),
            timeout,
        )?;
        if let Some(details) = res.get("exceptionDetails") {
            bail!("{}", exception_message(details));
        }
        Ok(res.pointer("/result/value").cloned().unwrap_or(Value::Null))
    }

    /// First matching element's textContent, if present.
    /// An app window as the app shows it: whether it is hidden (an Electron
    /// app's helper or dropdown window, made with `show: false`), and its
    /// area, to pick the window a user would look at.
    pub fn window_shown(&self, timeout: Duration) -> Option<(bool, f64, String)> {
        let v = self
            .evaluate_raw(
                "[document.visibilityState === 'hidden', window.innerWidth * window.innerHeight, location.href]",
                timeout,
            )
            .ok()?;
        Some((v[0].as_bool()?, v[1].as_f64().unwrap_or(0.0), v[2].as_str().unwrap_or_default().to_string()))
    }

    /// The document has loaded and shows something to read or use (text,
    /// or a control): an app that boots its UI after the window opens is
    /// past its empty shell.
    pub fn shows_content(&self, timeout: Duration) -> bool {
        self.evaluate_raw(
            "document.readyState === 'complete' && !!document.body && (document.body.innerText.trim().length > 0 \
             || !!document.querySelector('input:not([type=hidden]),button,a[href],select,textarea,[role=button],[role=link],[contenteditable]'))",
            timeout,
        )
        .ok()
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    }

    /// The page's `navigator.userAgent`.
    pub fn user_agent(&self, timeout: Duration) -> Result<String> {
        Ok(self.evaluate_raw("navigator.userAgent", timeout)?.as_str().unwrap_or_default().to_string())
    }

    /// The page's whole text as it reads (the body's, open shadow roots
    /// included: see FLAT_TEXT).
    pub fn page_text(&self, timeout: Duration) -> Result<String> {
        self.fresh_layout(timeout);
        let by_tag = self.shared.is_single_target();
        let value = self.flat_text(
            |f| {
                format!(
                    "(() => {{ const f = {f}; return f ? f(document.body || document.documentElement, {by_tag}) : false; }})()"
                )
            },
            timeout,
        )?;
        Ok(value.as_str().unwrap_or_default().to_string())
    }

    /// The first match's text as it reads (`innerText`, open shadow roots
    /// included: a list reads as lines, as the page's whole `text` does), or its `textContent` when
    /// it is not rendered (hidden, a script, or an engine without layout).
    pub fn text_content(&self, selector: &str, timeout: Duration) -> Result<Option<String>> {
        let sel = serde_json::to_string(selector)?;
        let by_tag = self.shared.is_single_target();
        self.fresh_layout(timeout);
        // Code and styles inside the element aren't text a user reads (an
        // element that is itself a script, e.g. a JSON blob, keeps its own).
        let value = self.flat_text(
            |f| {
                format!(
                    "(() => {{ const el = {DEEP}.first({sel}); if (!el) return null; \
                     if (typeof el.innerText === 'string' && el.getClientRects().length) {{ const f = {f}; return f ? f(el, {by_tag}) : false; }} \
                     if (!el.querySelector || !el.querySelector('script, style, template, noscript')) return el.textContent; \
                     const c = el.cloneNode(true); \
                     for (const n of c.querySelectorAll('script, style, template, noscript')) n.remove(); \
                     return c.textContent; }})()"
                )
            },
            timeout,
        )?;
        Ok(value.as_str().map(str::to_string))
    }

    /// Evaluate `script(f)`, where `f` is an expression for FLAT_TEXT and
    /// the script answers `false` when `f` is null (and never otherwise).
    /// In a document this tab already sent the source to, `f` is the kept
    /// copy by name ([`flat_text_kept`]); else, or when that missed (a
    /// navigation the generation has not caught up with, a page that
    /// replaced it), the source itself ([`flat_text_fn`]), which keeps a copy.
    fn flat_text(&self, script: impl Fn(&str) -> String, timeout: Duration) -> Result<Value> {
        let generation = self.nav_generation() + 1;
        if *self.text_fn.lock().unwrap() == (generation, true) {
            let value = from_ascii_safe(self.evaluate_raw(&ascii_safe(&script(&flat_text_kept())), timeout)?)?;
            if value != Value::Bool(false) {
                return Ok(value);
            }
            *self.text_fn.lock().unwrap() = (generation, false);
        }
        let value = from_ascii_safe(self.evaluate_raw(&ascii_safe(&script(&flat_text_fn())), timeout)?)?;
        let mut sent = self.text_fn.lock().unwrap();
        if sent.0 != generation {
            *sent = (generation, true);
        }
        Ok(value)
    }

    /// One poll of a `wait` condition; true when satisfied.
    pub fn check(&self, js_predicate: &str, timeout: Duration) -> Result<bool> {
        Ok(self.evaluate_raw(js_predicate, timeout)?.as_bool().unwrap_or(false))
    }

    /// [`Page::check`] with the page's element searches (`DEEP`) scoped to
    /// the frame a `--frame` chain names; in that frame itself when it is of
    /// another origin. False while the frame isn't there.
    pub fn check_in_frame(&self, chain: &str, js_predicate: &str, timeout: Duration) -> Result<bool> {
        let scoped = format!(
            "(() => {{ const __nvStart = () => ({FRAME_DOC})({}); return !!({js_predicate}); }})()",
            json!(chain)
        );
        match self.check(&scoped, timeout) {
            Err(e) if format!("{e:#}").contains("(navigera:xo ") => {
                let context = self.foreign_frame_context(chain, timeout)?;
                Ok(self.evaluate_in(context, &format!("!!({js_predicate})"), timeout)?.as_bool() == Some(true))
            }
            other => other,
        }
    }

    /// [`Page::check_in_frame`], watching in the frame for up to `chunk` at a
    /// time: the predicate is checked again on the frame after each change
    /// there (`DEEP`'s wake, scoped to the same frame) and at least every
    /// 100 ms. False when the chunk ends unmet, or while the frame isn't
    /// there. A frame of another origin is out of the observer's reach: it
    /// is checked from here once and, unmet, waited on for the old 100 ms.
    pub fn watch_in_frame(&self, chain: &str, js_predicate: &str, chunk: Duration, timeout: Duration) -> Result<bool> {
        let watched = format!(
            "(() => {{ {KEPT} const __nvStart = () => ({FRAME_DOC})({}); const __nvDeep = {}, __nvEnd = __nvT.D.now() + {}; \
             return (async () => {{ for (;;) {{ if (await ({js_predicate}\n)) return true; const __nvLeft = __nvEnd - __nvT.D.now(); \
             if (__nvLeft <= 0) return false; await __nvDeep.wake(Math.min(100, __nvLeft)); }} }})(); }})()",
            json!(chain),
            super::own_time::deep(),
            chunk.as_millis()
        );
        match self.check(&watched, timeout + chunk) {
            Err(e) if format!("{e:#}").contains("(navigera:xo ") => {
                let context = self.foreign_frame_context(chain, timeout)?;
                let met = self.evaluate_in(context, &format!("!!({js_predicate})"), timeout)?.as_bool() == Some(true);
                if !met {
                    std::thread::sleep(Duration::from_millis(100));
                }
                Ok(met)
            }
            other => other,
        }
    }

    /// PNG screenshot bytes; `full_page` captures beyond the viewport.
    pub fn screenshot_png(&self, timeout: Duration, full_page: bool) -> Result<Vec<u8>> {
        self.screenshot_as(timeout, full_page, None)
    }

    /// Screenshot bytes: a JPEG at `quality` (1-100) when given, else a PNG.
    pub fn screenshot_as(&self, timeout: Duration, full_page: bool, quality: Option<u8>) -> Result<Vec<u8>> {
        self.screenshot_clip(timeout, full_page, quality, None)
    }

    /// [`Self::screenshot_as`] of one region: `clip` is `{x, y, width,
    /// height}` in CSS pixels of the document (not the viewport).
    pub fn screenshot_clip(
        &self,
        timeout: Duration,
        full_page: bool,
        quality: Option<u8>,
        clip: Option<Value>,
    ) -> Result<Vec<u8>> {
        let mut params = match quality {
            Some(q) => json!({ "format": "jpeg", "quality": q }),
            None => json!({ "format": "png" }),
        };
        let emulated = full_page || clip.is_some() || self.metrics.load(std::sync::atomic::Ordering::Relaxed);
        if full_page || clip.is_some() {
            params["captureBeyondViewport"] = Value::Bool(true);
        } else if quality.is_none() {
            // A viewport PNG is encoded for speed: the same pixels, a larger
            // file. At 1280x720 on Chrome 153, Chrome's CPU per capture
            // 21.5 -> 14.0 ms, the call 32.6 -> 24.6 ms, the file 1.2-1.4x
            // on content pages and up to 5x on a full-view gradient (781 KiB).
            // An agent pays for an image by its pixels, and the viewport
            // bounds the file. A full page or an element, which can be as
            // large as the page, keeps the compact encoding (a full page:
            // 3.9 MB, 4.6 MB encoded for speed).
            params["optimizeForSpeed"] = Value::Bool(true);
        }
        if let Some(mut clip) = clip {
            clip["scale"] = json!(1);
            params["clip"] = clip;
        }
        // The tab's last command went unanswered: it is asked something small
        // first. A page that answers again has the whole time for its
        // capture; one that still hangs is said to in a few seconds.
        if self.hangs() {
            self.send("Runtime.evaluate", json!({ "expression": "1", "returnByValue": true }), timeout)?;
        }
        // A capture asked for while the page is replacing its document (a click
        // that confirm()s, posts and reloads) can be lost: Chrome never answers it,
        // and the next capture works at once. So with no answer after 400 ms
        // ($NAVIGERA_SCREENSHOT_RESEND_MS) it is asked for again, and whichever
        // answers first is taken: a slow capture that is only slow still answers
        // in its own time.
        //
        // Not a capture Chrome emulates for: a clip, a full page, or any capture
        // under a device metrics override. Chrome sets the emulation for it and
        // keeps what was set before, to put back after; a second capture asked
        // while the first is out keeps the FIRST capture's emulation as "before"
        // and puts that back, so the tab stays emulated, across navigations too.
        // Seen on macOS with a just-launched Chrome, where an element shot can
        // take over 400 ms: the next page's viewport captures came out blank
        // white, the page shown 1,500 px down (44 of 89 runs with an element
        // shot before a navigation, each with that shot over 400 ms; 0 of 121
        // runs without). Forcing the second capture does the same on Linux.
        let resend = Duration::from_millis(
            std::env::var("NAVIGERA_SCREENSHOT_RESEND_MS").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(400),
        );
        let started = std::time::Instant::now();
        let res = self.block_on(async {
            let first = self.send_page_op("Page.captureScreenshot", params.clone(), timeout);
            let first = self.unseen.answered(first);
            if emulated {
                return first.await;
            }
            tokio::pin!(first);
            tokio::select! {
                r = &mut first => return r,
                _ = tokio::time::sleep(timeout.min(resend)) => {}
            }
            let left = timeout.saturating_sub(started.elapsed());
            if left.is_zero() {
                return first.await;
            }
            let second = self.send_page_op("Page.captureScreenshot", params, left);
            tokio::pin!(second);
            tokio::select! {
                r = &mut first => match r {
                    Ok(v) => Ok(v),
                    Err(_) => second.await,
                },
                r = &mut second => r,
            }
        });
        if let Err(e) = &res {
            self.note_stall("Page.captureScreenshot", timeout, e);
        }
        let res = res?;
        let data =
            res.get("data").and_then(Value::as_str).ok_or_else(|| anyhow::anyhow!("captureScreenshot: no data"))?;
        base64::engine::general_purpose::STANDARD.decode(data).context("screenshot base64 decode")
    }

    /// Child frames' AX trees, each keyed by its owner `<iframe>` node. None
    /// from an engine that answers for a frame with the page's own tree.
    fn frame_trees(&self, timeout: Duration) -> Vec<ax::Frame> {
        let ignores_frames = &self.shared.ax_ignores_frames;
        if ignores_frames.load(std::sync::atomic::Ordering::Relaxed) {
            return Vec::new();
        }
        let Ok(tree) = self.send("Page.getFrameTree", json!({}), timeout) else {
            return Vec::new();
        };
        let mut ids = Vec::new();
        fn collect(node: &Value, out: &mut Vec<String>) {
            for child in node.get("childFrames").and_then(Value::as_array).into_iter().flatten() {
                if let Some(id) = child.get("frame").and_then(|f| f.get("id")).and_then(Value::as_str) {
                    out.push(id.to_string());
                }
                collect(child, out);
            }
        }
        collect(tree.get("frameTree").unwrap_or(&Value::Null), &mut ids);
        let mut frames = Vec::new();
        for id in ids.into_iter().take(20) {
            let Ok(owner) = self.send("DOM.getFrameOwner", json!({ "frameId": id }), timeout) else {
                continue;
            };
            let Some(owner_backend_id) = owner.get("backendNodeId").and_then(Value::as_u64) else {
                continue;
            };
            // Out-of-process frames live in another target; skipped here.
            let Ok(res) = self.send("Accessibility.getFullAXTree", json!({ "frameId": id }), timeout) else {
                continue;
            };
            let nodes = res.get("nodes").and_then(Value::as_array).cloned().unwrap_or_default();
            let frame = ax::Frame { owner_backend_id, nodes };
            if frame.is_a_parents() {
                ignores_frames.store(true, std::sync::atomic::Ordering::Relaxed);
                return Vec::new();
            }
            frames.push(frame);
        }
        frames
    }

    /// What a user could click that the accessibility tree doesn't call
    /// actionable: elements with a click, mousedown or mouseup listener of
    /// their own (Chrome's `isClickable`), and the outermost element of a
    /// `cursor: pointer` area (a card, a row, an icon in a `<span>`). Only
    /// what a user's click could land on counts: an element with a box of
    /// some size, not `pointer-events: none`, not fully transparent (nor
    /// inside something that is), in a document of the page's own origin
    /// (an ad's or a widget's frame is someone else's). A list or table
    /// that listens for its items' clicks marks the items, not itself: its
    /// own ref would click whichever item is in the middle. Also `#id` /
    /// `.class` for each element, to tell apart actionable elements that
    /// have no name or text.
    fn clickables(&self, timeout: Duration) -> ax::Clickables {
        match self.dom_snapshot(timeout).as_ref().and_then(snap_from_raw) {
            Some(snap) => clickables_from(&snap),
            None => ax::Clickables::default(),
        }
    }

    /// `DOMSnapshot.captureSnapshot` with the styles [`clickables_from`]
    /// and the tree built from the snapshot read (cursor, pointer-events,
    /// opacity, visibility, display, content), and `content-visibility`
    /// to drop what a display lock skips. No `includeDOMRects`: `layout.bounds`
    /// is always there, and the extra offset/client/scroll rects were about
    /// two thirds of the call's time on a 2,000-row table.
    /// The answer comes as Chrome wrote it ([`CdpClient::send_raw`]): read
    /// it with [`snap_from_raw`].
    fn dom_snapshot(&self, timeout: Duration) -> Option<RawResult> {
        let params = json!({ "computedStyles": CAPTURE_STYLES });
        self.send_raw("DOMSnapshot.captureSnapshot", params, timeout).ok()
    }
}

/// A capture's columns from its answer as Chrome wrote it: read straight
/// into them, or, if Chrome's answer has a shape the typed read doesn't
/// take, through JSON values as before. A page text with a lone surrogate
/// is read with U+FFFD in its place (CBOR's reader does that itself).
fn snap_from_raw(raw: &RawResult) -> Option<Snap> {
    match raw {
        RawResult::Json(text) => {
            let read =
                |text: &str| Snap::from_json(text).or_else(|| Snap::from_value(&serde_json::from_str(text).ok()?));
            read(text).or_else(|| read(&super::client::lone_surrogates_replaced(text)?))
        }
        RawResult::Cbor(bytes, span) => {
            let result = &bytes[span.clone()];
            Snap::from_cbor(result).or_else(|| Snap::from_value(&super::cbor::to_value(result).ok()?))
        }
    }
}

/// Whether a DOM snapshot holds a closed shadow root: the page's scripts
/// can't reach one, so neither can the change journal (see
/// [`JOURNAL_ARM`]).
fn has_closed_shadow_root(snap: &Snap) -> bool {
    snap.has_closed_shadow_root()
}

/// Whether a read after an action patches the last read's snapshot (see
/// [`Page::read_delta`]); `NAVIGERA_DELTA_READ=0` captures the page whole
/// every time, to compare against.
fn delta_reads() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("NAVIGERA_DELTA_READ").map_or(true, |v| v.trim() != "0"))
}

/// Whether navigera's own functions are called with their values as
/// arguments (see [`Page::call_fn`]); `NAVIGERA_CONST_CALLS=0` writes the
/// values into the script text every time, to compare against.
fn const_calls() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("NAVIGERA_CONST_CALLS").map_or(true, |v| v.trim() != "0"))
}

/// Whether a read from the DOM snapshot makes only the tree nodes its
/// printer reaches (see [`domax::Lazy`]); `NAVIGERA_LAZY_BUILD=0` makes
/// the whole tree first, to compare against.
pub(crate) fn lazy_build() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("NAVIGERA_LAZY_BUILD").map_or(true, |v| v.trim() != "0"))
}

/// Whether element `i` of document `d` is `isClickable` without a
/// listener, as Chrome tells it: a link with an address, an enabled
/// field, a label of one, the summary that opens its `<details>`,
/// editable content. None where the snapshot can't tell (a field in a
/// disabled fieldset).
fn clickable_by_rule(snap: &Snap, d: usize, i: usize) -> Option<bool> {
    let doc = &snap.docs[d];
    let attr = |k: usize, name: &str| {
        doc.attrs[k]
            .chunks(2)
            .find(|p| snap.at(p[0]).eq_ignore_ascii_case(name))
            .map(|p| snap.at(p.get(1).copied().unwrap_or(-1)))
    };
    let has = |k: usize, name: &str| attr(k, name).is_some();
    let tag = snap.at(doc.name[i]);
    // The nearest `contenteditable` decides.
    let mut at = i as i64;
    for _ in 0..256 {
        if at < 0 {
            break;
        }
        if let Some(v) = attr(at as usize, "contenteditable") {
            if !v.trim().eq_ignore_ascii_case("false") {
                return Some(true);
            }
            break;
        }
        at = doc.parent[at as usize];
    }
    let within = |k: usize, root: usize| {
        let mut at = doc.parent[k];
        for _ in 0..256 {
            if at < 0 {
                return false;
            }
            if at as usize == root {
                return true;
            }
            at = doc.parent[at as usize];
        }
        false
    };
    match tag {
        "A" | "AREA" | "a" | "area" => Some(has(i, "href") || has(i, "xlink:href")),
        "LABEL" => {
            // Its control: the element `for` names, else the first field inside.
            let control = match attr(i, "for") {
                Some(id) => (0..doc.parent.len()).find(|&k| doc.ty[k] == 1 && attr(k, "id") == Some(id)),
                None => (i + 1..doc.parent.len()).take_while(|&k| within(k, i)).find(|&k| {
                    matches!(
                        snap.at(doc.name[k]),
                        "INPUT" | "SELECT" | "TEXTAREA" | "BUTTON" | "METER" | "OUTPUT" | "PROGRESS"
                    )
                }),
            };
            match control {
                Some(c) if snap.at(doc.name[c]) == "INPUT" => clickable_by_rule(snap, d, c),
                _ => Some(false),
            }
        }
        "INPUT" => {
            if has(i, "disabled") {
                return Some(false);
            }
            let mut at = doc.parent[i];
            for _ in 0..256 {
                if at < 0 {
                    return Some(true);
                }
                if snap.at(doc.name[at as usize]) == "FIELDSET" && has(at as usize, "disabled") {
                    return None;
                }
                at = doc.parent[at as usize];
            }
            None
        }
        // A submit or reset button with a form (Chrome's
        // `HTMLButtonElement::WillRespondToMouseClickEvents`): its form
        // the one its `form` attribute names, else the form it is in.
        "BUTTON" => {
            if has(i, "disabled") {
                return Some(false);
            }
            if attr(i, "type").is_some_and(|t| t.trim().eq_ignore_ascii_case("button")) {
                return Some(false);
            }
            let form = match attr(i, "form") {
                Some(id) => (0..doc.parent.len())
                    .find(|&k| doc.ty[k] == 1 && attr(k, "id") == Some(id))
                    .is_some_and(|k| snap.at(doc.name[k]) == "FORM"),
                None => {
                    let mut at = doc.parent[i];
                    let mut found = false;
                    for _ in 0..256 {
                        if at < 0 {
                            break;
                        }
                        if snap.at(doc.name[at as usize]) == "FORM" {
                            found = true;
                            break;
                        }
                        at = doc.parent[at as usize];
                    }
                    found
                }
            };
            // A disabled fieldset around it: this can't tell (its legend's
            // first one stays enabled).
            let mut at = doc.parent[i];
            for _ in 0..256 {
                if at < 0 {
                    break;
                }
                if snap.at(doc.name[at as usize]) == "FIELDSET" && has(at as usize, "disabled") {
                    return None;
                }
                at = doc.parent[at as usize];
            }
            Some(form)
        }
        "SUMMARY" => {
            let p = doc.parent[i];
            if p < 0 || snap.at(doc.name[p as usize]) != "DETAILS" {
                return Some(false);
            }
            let first = (0..doc.parent.len()).find(|&k| doc.parent[k] == p && snap.at(doc.name[k]) == "SUMMARY");
            Some(first == Some(i))
        }
        _ => Some(false),
    }
}

/// The elements a page's script can attach a shadow root to, custom
/// elements (a dash in the name) aside.
const SHADOW_HOSTS: [&str; 18] = [
    "article",
    "aside",
    "blockquote",
    "body",
    "div",
    "footer",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "main",
    "nav",
    "p",
    "section",
    "span",
];

/// A node a delta read left, as the browser gives it: its id, and the rest
/// for [`given_attributes`].
struct Given<'a> {
    id: i64,
    node: &'a Value,
}

/// The nodes a delta read left (see [`DELTA_NODES`]), in their order, from
/// the answer to [`Page::delta_nodes`]. Why not where one has no id, or
/// holds a shadow root the page's scripts can't reach (a closed one; the
/// browser's own, in a text field, say, are listed closed too).
fn delta_given(answer: &Value) -> std::result::Result<Vec<Given<'_>>, &'static str> {
    let list = answer.pointer("/result/deepSerializedValue/value").and_then(Value::as_array).ok_or("no node ids")?;
    list.iter()
        .map(|v| {
            let node = v.get("value").ok_or("a node without an id")?;
            let host = || {
                let name = node.get("localName").and_then(Value::as_str).unwrap_or("");
                SHADOW_HOSTS.contains(&name) || name.contains('-')
            };
            if node.get("shadowRoot").is_some_and(|r| !r.is_null()) && host() {
                return Err("a shadow root");
            }
            let id = node.get("backendNodeId").and_then(Value::as_i64).ok_or("a node without an id")?;
            Ok(Given { id, node })
        })
        .collect()
}

/// One node's attributes, by the browser's word and not the page's: a page
/// may have put a `getAttribute` of its own in place. By name, not in the
/// element's order: they are only ever looked up by name (of two with one
/// name, which only a script's `setAttributeNS` makes, one is given).
/// Why not where the page's facts `f`, which list `kids` children, are not
/// of the node the browser has: a page can replace what gave those too.
fn given_attributes(f: &Value, kids: usize, node: &Value) -> std::result::Result<Vec<(String, String)>, &'static str> {
    let same_type = f.get("t").and_then(Value::as_i64) == node.get("nodeType").and_then(Value::as_i64);
    let same_kids = node.get("childNodeCount").and_then(Value::as_u64) == Some(kids as u64);
    // `n` is the name with its prefix, upper case in an HTML document.
    let same_name = node.get("localName").and_then(Value::as_str).is_none_or(|local| {
        let name = f.get("n").and_then(Value::as_str).unwrap_or("");
        let end = name.len().checked_sub(local.len()).and_then(|at| name.get(at..));
        end.is_some_and(|end| end.eq_ignore_ascii_case(local))
    });
    if !(same_type && same_kids && same_name) {
        return Err("the page moved under the read");
    }
    let given = node.get("attributes").and_then(Value::as_object).into_iter().flatten();
    given.map(|(k, v)| Ok((k.clone(), v.as_str().ok_or("attributes")?.to_string()))).collect()
}

/// The nodes of one subtree as [`Snap::patch`] takes them: the page's
/// facts ([`JOURNAL_DELTA`], preorder, each with its parent's place), each
/// with its id and attributes (`given`, in the same order), and the ids of
/// the pseudo-elements a node shows, from its `DOM.describeNode` (`shown`,
/// by the node's id).
fn read_facts(
    facts: &[Value],
    given: &[Given],
    shown: &FxMap<i64, Value>,
    listened: &dyn Fn(i64) -> bool,
) -> std::result::Result<Vec<NewNode>, &'static str> {
    let str_of = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
    let layout_of = |f: &Value, text: Option<String>, bounds: Option<&Value>| -> Option<NewLayout> {
        if f.get("l").and_then(Value::as_bool) != Some(true) && f.get("pt").is_none() {
            return None;
        }
        let mut styles: [String; STYLES] = Default::default();
        for (slot, v) in styles.iter_mut().zip(f.get("s").and_then(Value::as_array).into_iter().flatten()) {
            *slot = v.as_str().unwrap_or("").to_string();
        }
        let mut b = [0.0; 4];
        for (slot, v) in b.iter_mut().zip(bounds.or(f.get("b")).and_then(Value::as_array).into_iter().flatten()) {
            *slot = v.as_f64().unwrap_or(0.0);
        }
        Some(NewLayout { text, styles, bounds: b })
    };
    // Each fact's parent, and how many children the facts list for each.
    let mut parents: Vec<usize> = Vec::with_capacity(facts.len());
    let mut kids = vec![0; facts.len()];
    for (i, f) in facts.iter().enumerate() {
        parents.push(match f.get("p").and_then(Value::as_i64) {
            Some(-1) if i == 0 => usize::MAX,
            Some(p) if (0..i as i64).contains(&p) => p as usize,
            _ => return Err("facts out of order"),
        });
        if let Some(n) = kids.get_mut(parents[i]) {
            *n += 1;
        }
    }
    let mut out: Vec<NewNode> = Vec::with_capacity(facts.len());
    // Where each fact's node is in `out`, which has pseudo-elements between.
    let mut place: Vec<usize> = Vec::with_capacity(facts.len());
    for (i, (f, &Given { id: backend, node })) in facts.iter().zip(given).enumerate() {
        let parent = place.get(parents[i]).copied().unwrap_or(usize::MAX);
        let ty = f.get("t").and_then(Value::as_i64).ok_or("facts")?;
        let at = out.len();
        place.push(at);
        out.push(NewNode {
            parent,
            ty,
            value: if ty == 3 || ty == 8 { Some(str_of(f, "v").unwrap_or_default()) } else { None },
            name: str_of(f, "n").ok_or("facts")?,
            backend,
            attrs: given_attributes(f, kids[i], node)?,
            pseudo: None,
            input_value: str_of(f, "iv"),
            text_value: str_of(f, "tv"),
            checked: f.get("ck").is_some(),
            selected: f.get("sel").is_some(),
            clickable: f.get("c").and_then(Value::as_bool) == Some(true) || (ty == 1 && listened(backend)),
            layout: layout_of(f, (ty == 3).then(|| str_of(f, "lt")).flatten(), None),
        });
        // Pseudo-elements come first among an element's children, in
        // the order both the snapshot and describeNode give them.
        let read: &[Value] = f.get("ps").and_then(Value::as_array).map_or(&[], Vec::as_slice);
        if read.is_empty() {
            continue;
        }
        let shown = shown.get(&backend).and_then(|d| d.get("pseudoElements")).and_then(Value::as_array);
        let shown = shown.filter(|shown| shown.len() == read.len()).ok_or("pseudo-elements")?;
        for dp in shown {
            let pt = dp.get("pseudoType").and_then(Value::as_str).ok_or("pseudo-elements")?.to_string();
            let fp = read
                .iter()
                .find(|fp| fp.get("pt").and_then(Value::as_str) == Some(pt.as_str()))
                .ok_or("pseudo-elements")?;
            out.push(NewNode {
                parent: at,
                ty: 1,
                name: str_of(dp, "nodeName").unwrap_or_else(|| format!("::{pt}")),
                backend: dp.get("backendNodeId").and_then(Value::as_i64).ok_or("no id")?,
                layout: layout_of(fp, str_of(fp, "lt"), f.get("b")),
                pseudo: Some(pt),
                ..NewNode::default()
            });
        }
    }
    Ok(out)
}

/// A delta read's ops ([`JOURNAL_DELTA`]) as [`Snap::patch`] takes them:
/// `given` are its nodes, `shown` as [`read_facts`] takes it, `doc` the
/// document they change.
fn delta_ops(
    js_ops: &[Value],
    given: &[Given],
    shown: &FxMap<i64, Value>,
    doc: &SnapDoc,
    listened: &dyn Fn(i64) -> bool,
) -> std::result::Result<Vec<Op>, &'static str> {
    // The nodes are listed in the ops' order: each op takes its own.
    let mut left = given;
    let read = |op: &Value, left: &mut &[Given]| -> std::result::Result<(i64, Vec<NewNode>), &'static str> {
        let facts = op.get("f").and_then(Value::as_array).ok_or("facts")?;
        let (own, rest) = left.split_at_checked(facts.len()).ok_or("fewer nodes than facts")?;
        *left = rest;
        Ok((own.first().ok_or("facts")?.id, read_facts(facts, own, shown, listened)?))
    };
    let mut index: Option<FxMap<i64, usize>> = None;
    let mut ops = Vec::with_capacity(js_ops.len());
    for op in js_ops {
        match op.get("k").and_then(Value::as_str) {
            Some("r") => {
                let (backend, nodes) = read(op, &mut left)?;
                ops.push(Op::Replace { backend, nodes });
            }
            Some("c") => {
                let backend = left.split_off_first().ok_or("fewer nodes than facts")?.id;
                let index = index.get_or_insert_with(|| doc.backend.iter().enumerate().map(|(i, &b)| (b, i)).collect());
                let parent = *index.get(&backend).ok_or("parent not in the snapshot")?;
                let gone: Option<FxSet<i64>> = op
                    .get("gone")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .map(|i| i.as_u64().and_then(|i| given.get(i as usize)).map(|g| g.id))
                    .collect();
                let gone = gone.ok_or("a node without an id")?;
                // Its children in the read that are still there, in order
                // (not its pseudo-elements).
                let old = doc.dom_children(parent).ok_or("a shadow tree")?;
                let old: Vec<i64> = old.into_iter().map(|k| doc.backend[k]).filter(|b| !gone.contains(b)).collect();
                let mut old = old.as_slice();
                let mut children = Vec::new();
                for c in op.get("ch").and_then(Value::as_array).into_iter().flatten() {
                    if let Some(run) = c.as_u64() {
                        let (kept, rest) = old.split_at_checked(run as usize).ok_or("children moved")?;
                        children.extend(kept.iter().map(|&b| Child::Keep(b)));
                        old = rest;
                        continue;
                    }
                    let (id, nodes) = read(c, &mut left)?;
                    // Whitespace text read again in place of the read's own.
                    if c.get("own").is_some() && old.split_off_first() != Some(&id) {
                        return Err("children moved");
                    }
                    children.push(Child::New(nodes));
                }
                if !old.is_empty() {
                    return Err("children moved");
                }
                ops.push(Op::Children { backend, children });
            }
            _ => return Err("op"),
        }
    }
    Ok(ops)
}

/// The values of `names` among one element's attribute pairs (name,
/// value, name, value...), read in one pass: each the first pair of its
/// name, as a lookup by name finds it, and "" where there is none.
fn attrs_of<'a, const N: usize>(snap: &'a Snap, pairs: &[i64], names: [&str; N]) -> [&'a str; N] {
    let mut out = [""; N];
    let mut found = [false; N];
    for p in pairs.chunks(2) {
        let name = snap.at(p[0]);
        if let Some(k) = (0..N).find(|&k| !found[k] && names[k] == name) {
            out[k] = snap.at(p.get(1).copied().unwrap_or(-1));
            found[k] = true;
        }
    }
    out
}

/// What a snapshot shows a user could click (see [`Page::clickables`]).
fn clickables_from(snap: &Snap) -> ax::Clickables {
    {
        let mut out = ax::Clickables::default();
        let text = |i: i64| snap.at(i);
        let page_origin = snap.docs.first().and_then(|d| http_origin(text(d.url)));
        for doc in &snap.docs {
            let foreign = match (&page_origin, http_origin(text(doc.url))) {
                (Some(page), Some(own)) => *page != own,
                _ => false,
            };
            let (parents, types, backends, names, values) = (&doc.parent, &doc.ty, &doc.backend, &doc.name, &doc.value);
            // Per node, by index (every node is looked at, most more than
            // once: arrays, not maps).
            let n = parents.len();
            let at = |v: i64| usize::try_from(v).ok().filter(|&i| i < n);
            // Each element's element children and its own text nodes, in
            // order: one list of each for the document, cut by offsets
            // (node p's are `at[p]..at[p + 1]`), not a list per node.
            let mut kid_at = vec![0u32; n + 1];
            let mut text_at = vec![0u32; n + 1];
            // Text nodes with something besides white space.
            let mut worded = vec![false; n];
            // Elements with text of their own somewhere inside.
            let mut texted = vec![false; n];
            for (i, &parent) in parents.iter().enumerate() {
                let Some(p) = at(parent) else { continue };
                match types.get(i) {
                    Some(&1) => kid_at[p + 1] += 1,
                    Some(&3) if !values.get(i).map_or("", |&v| text(v)).trim().is_empty() => {
                        text_at[p + 1] += 1;
                        worded[i] = true;
                        let mut up = parent;
                        for _ in 0..64 {
                            match at(up) {
                                Some(u) if !texted[u] => texted[u] = true,
                                _ => break,
                            }
                            up = parents[up as usize];
                        }
                    }
                    _ => {}
                }
            }
            for p in 0..n {
                kid_at[p + 1] += kid_at[p];
                text_at[p + 1] += text_at[p];
            }
            // Filled through each node's offset, which then holds the next
            // node's: moved back one place after.
            let mut kids = vec![0i64; kid_at[n] as usize];
            let mut own_text = vec![""; text_at[n] as usize];
            for (i, &parent) in parents.iter().enumerate() {
                let Some(p) = at(parent) else { continue };
                if types.get(i) == Some(&1) {
                    kids[kid_at[p] as usize] = i as i64;
                    kid_at[p] += 1;
                } else if worded[i] {
                    own_text[text_at[p] as usize] = values.get(i).map_or("", |&v| text(v));
                    text_at[p] += 1;
                }
            }
            for offsets in [&mut kid_at, &mut text_at] {
                offsets.copy_within(0..n, 1);
                offsets[0] = 0;
            }
            let children_of =
                |i: i64| -> &[i64] { at(i).map_or(&[], |i| &kids[kid_at[i] as usize..kid_at[i + 1] as usize]) };
            let own_text_of =
                |i: i64| -> &[&str] { at(i).map_or(&[], |i| &own_text[text_at[i] as usize..text_at[i + 1] as usize]) };
            let texted = |i: i64| at(i).is_some_and(|i| texted[i]);
            let mut listening = vec![false; n];
            for &i in doc.clickable.iter().filter(|&&i| i < n) {
                listening[i] = true;
            }
            // Per laid-out node: (cursor, pointer-events, opacity, has an area,
            // visibility).
            let mut boxes = vec![None; n];
            for l in doc.layout.iter().filter(|l| l.node < n) {
                let style = |k: usize| text(l.styles[k]);
                let area = l.bounds[2] > 0.0 && l.bounds[3] > 0.0;
                boxes[l.node] = Some((style(0), style(1), style(2), area, style(3)));
            }
            let box_of = |i: i64| at(i).and_then(|i| boxes[i]);
            let pointer = |i: i64| box_of(i).is_some_and(|b| b.0 == "pointer");
            let transparent = |mut i: i64| {
                for _ in 0..64 {
                    if box_of(i).is_some_and(|b| b.2 == "0") {
                        return true;
                    }
                    match parents.get(i as usize) {
                        Some(&p) if p >= 0 => i = p,
                        _ => break,
                    }
                }
                false
            };
            let tag_of = |i: i64| names.get(i as usize).map_or("", |&n| text(n));
            let pairs_of = |i: i64| -> &[i64] { doc.attrs.get(i as usize).map_or(&[], Vec::as_slice) };
            let attr_of = |i: i64, name: &str| -> &str {
                pairs_of(i).chunks(2).find(|p| text(p[0]) == name).map_or("", |p| text(p.get(1).copied().unwrap_or(-1)))
            };
            let first_class = |i: i64| attr_of(i, "class").split_whitespace().next().unwrap_or("");
            // A list item or table row by its tag or role. The parts of one
            // row (its cells, a name beside a date) do what the row does.
            let item = |i: i64| {
                matches!(tag_of(i), "LI" | "TR")
                    || matches!(
                        attr_of(i, "role"),
                        "listitem"
                            | "row"
                            | "option"
                            | "menuitem"
                            | "menuitemradio"
                            | "menuitemcheckbox"
                            | "tab"
                            | "treeitem"
                    )
            };
            let boxed = |i: &i64| box_of(*i).is_some_and(|b| b.3);
            // The items of a list or rows of a table that `i` holds (through
            // wrappers of one child each): two or more list items or rows of
            // one tag and class, most of its children, each with text.
            let items = |mut i: i64| -> Option<Vec<i64>> {
                for _ in 0..4 {
                    let kids: Vec<i64> = children_of(i).iter().copied().filter(boxed).collect();
                    match kids.as_slice() {
                        [] => return None,
                        [only] => i = *only,
                        _ => {
                            let mut groups: std::collections::HashMap<(&str, &str), Vec<i64>> =
                                std::collections::HashMap::new();
                            for &k in &kids {
                                groups.entry((tag_of(k), first_class(k))).or_default().push(k);
                            }
                            let group = groups.into_values().max_by_key(Vec::len)?;
                            let listed = group.len() >= 2
                                && group.len() * 2 > kids.len()
                                && group.iter().all(|&k| item(k) && texted(k));
                            return listed.then_some(group);
                        }
                    }
                }
                None
            };
            let has_attr = |i: i64, name: &str| pairs_of(i).chunks(2).any(|p| text(p[0]) == name);
            // `i` and its ancestors, nearest first.
            let parent_of: &[i64] = parents;
            let up = move |mut i: i64| {
                std::iter::from_fn(move || {
                    let at = i;
                    i = parent_of.get(at as usize).copied().unwrap_or(-1);
                    (at >= 0).then_some(at)
                })
                .take(64)
            };
            // Kept from the user on purpose: `aria-hidden` or `inert`, on it
            // or around it (the page behind a modal, a menu toggle's real
            // checkbox).
            let hidden = |i: i64| up(i).any(|a| attr_of(a, "aria-hidden").trim() == "true" || has_attr(a, "inert"));
            // Inside a link or a button, which has a ref of its own and is
            // where the click goes (an image card in an article link, a
            // toolbar icon in a `role=button`).
            let in_control = |i: i64| {
                up(i).skip(1).any(|a| {
                    matches!(
                        attr_of(a, "role").trim(),
                        "button" | "link" | "menuitem" | "menuitemcheckbox" | "menuitemradio" | "tab" | "option"
                    ) || match tag_of(a) {
                        "A" => has_attr(a, "href"),
                        "BUTTON" => true,
                        _ => false,
                    }
                })
            };
            // Only a label asks (the last element with an id wins).
            let by_id = std::cell::OnceCell::new();
            let by_id = || {
                by_id.get_or_init(|| -> std::collections::HashMap<&str, i64> {
                    (0..names.len() as i64)
                        .filter(|&i| types.get(i as usize) == Some(&1))
                        .map(|i| (attr_of(i, "id"), i))
                        .filter(|(id, _)| !id.is_empty())
                        .collect()
                })
            };
            // A label clicks its control, which has a ref of its own, unless
            // the control is hidden: then the label is what a user clicks.
            let control_hidden = |label: i64| {
                let control = by_id().get(attr_of(label, "for")).copied().or_else(|| {
                    let mut stack = vec![(label, 0)];
                    while let Some((at, depth)) = stack.pop() {
                        for &k in children_of(at) {
                            if matches!(tag_of(k), "INPUT" | "SELECT" | "TEXTAREA") {
                                return Some(k);
                            }
                            if depth < 8 {
                                stack.push((k, depth + 1));
                            }
                        }
                    }
                    None
                });
                control.is_some_and(|c| hidden(c) || !boxed(&c) || transparent(c))
            };
            // A user's click could land on it.
            let landable = |i: i64| {
                let Some((_, events, _, area, visibility)) = box_of(i) else { return false };
                let tag = tag_of(i);
                !foreign
                    && !matches!(tag, "HTML" | "BODY")
                    && (tag != "LABEL" || control_hidden(i))
                    && events != "none"
                    && area
                    && matches!(visibility, "" | "visible")
                    && !transparent(i)
                    && !hidden(i)
                    && !in_control(i)
            };
            // An element's text, its descendants' included, cut short.
            let text_in = |i: i64| -> String {
                let mut words = String::new();
                let mut stack = vec![(i, 0)];
                while let Some((at, depth)) = stack.pop() {
                    for value in own_text_of(at) {
                        words.push(' ');
                        words.push_str(value.trim());
                    }
                    if words.len() > 80 || depth >= 8 {
                        continue;
                    }
                    for &k in children_of(at).iter().rev() {
                        stack.push((k, depth + 1));
                    }
                }
                words.split_whitespace().collect::<Vec<_>>().join(" ")
            };
            // What an element with no text is, by the page's own markup: a
            // tooltip attribute, else its icon (an icon font's class, an SVG
            // sprite's symbol, an image's file name), its own or inside it.
            // `queue` is the walk's, kept from one element to the next.
            let icon_hint = |i: i64, queue: &mut Vec<(i64, i32)>| -> Option<String> {
                let short = |v: &str| {
                    let v = v.split_whitespace().collect::<Vec<_>>().join(" ");
                    let cut: String = v.chars().take(60).collect();
                    serde_json::to_string(&cut).unwrap_or_default()
                };
                for (name, v) in TOOLTIP_ATTRS.iter().zip(attrs_of(snap, pairs_of(i), TOOLTIP_ATTRS)) {
                    let v = v.trim();
                    if !v.is_empty() {
                        return Some(format!("{name}={}", short(v)));
                    }
                }
                queue.clear();
                queue.push((i, 0));
                let mut next = 0;
                let mut img = None;
                // Last resorts: a vector icon with nothing to call it by, an
                // inline (`data:`) image. They still say it is an icon.
                let mut bare = None;
                let file_of = |url: &str| -> String {
                    url.split(['?', '#']).next().unwrap_or("").rsplit('/').next().unwrap_or("").trim().to_string()
                };
                while let Some(&(at, depth)) = queue.get(next) {
                    next += 1;
                    if next > 24 {
                        break;
                    }
                    let [icon, class, testid, style, href, xlink_href, src] = attrs_of(
                        snap,
                        pairs_of(at),
                        ["data-icon", "class", "data-testid", "style", "href", "xlink:href", "src"],
                    );
                    let icon = icon.trim();
                    if !icon.is_empty() {
                        return Some(format!("icon={}", short(icon)));
                    }
                    if let Some(class) = class.split_whitespace().find(|c| icon_class(c)) {
                        return Some(format!("icon={}", short(class)));
                    }
                    // An icon component's test id (`<svg data-testid="DeleteIcon">`).
                    let testid = testid.trim();
                    if !testid.is_empty() && matches!(tag_of(at), "svg" | "SVG") {
                        return Some(format!("icon={}", short(testid)));
                    }
                    // A background image set on the element itself.
                    if img.is_none() && style.contains("url(") {
                        let url = style.split("url(").nth(1).unwrap_or("").split(')').next().unwrap_or("");
                        let url = url.trim().trim_matches(['"', '\'']);
                        let file = file_of(url);
                        if !file.is_empty() && !url.starts_with("data:") {
                            img = Some(format!("img={}", short(&file)));
                        }
                    }
                    match tag_of(at) {
                        "use" | "USE" => {
                            let href = Some(href).filter(|h| !h.is_empty()).unwrap_or(xlink_href);
                            let symbol = href.rsplit(['#', '/']).next().unwrap_or("").trim();
                            if !symbol.is_empty() {
                                return Some(format!("icon={}", short(symbol)));
                            }
                        }
                        "IMG" if img.is_none() => {
                            let file = file_of(src);
                            if !file.is_empty() && !src.starts_with("data:") {
                                img = Some(format!("img={}", short(&file)));
                            } else if bare.is_none() {
                                bare = Some(format!("img={}", short("inline")));
                            }
                        }
                        "svg" | "SVG" if bare.is_none() => bare = Some(format!("icon={}", short("svg"))),
                        _ => {}
                    }
                    if depth < 4 {
                        queue.extend(children_of(at).iter().map(|&k| (k, depth + 1)));
                    }
                }
                // A description says it better than "an icon" does.
                img.or(bare.filter(|_| attr_of(i, "aria-describedby").trim().is_empty()))
            };
            let mut queue = Vec::new();
            out.hints.reserve(types.iter().filter(|&&t| t == 1).count());
            for (i, &backend) in backends.iter().enumerate() {
                if types.get(i) != Some(&1) {
                    continue;
                }
                let index = i as i64;
                let backend = backend as u64;
                // With no text inside (an icon button): what the page says it is.
                let what = if texted(index) { None } else { icon_hint(index, &mut queue) };
                // `#id`, else `.class` (the first), then what it is: one
                // string, made once.
                let [id, class, draggable] = attrs_of(snap, pairs_of(index), ["id", "class", "draggable"]);
                let id = id.trim();
                let (sign, selector) =
                    if id.is_empty() { ('.', class.split_whitespace().next().unwrap_or("")) } else { ('#', id) };
                let hint = match (selector, what) {
                    ("", what) => what,
                    (selector, what) => {
                        let mut hint =
                            String::with_capacity(1 + selector.len() + what.as_ref().map_or(0, |w| 1 + w.len()));
                        hint.push(sign);
                        hint.push_str(selector);
                        if let Some(what) = what {
                            hint.push(' ');
                            hint.push_str(&what);
                        }
                        Some(hint)
                    }
                };
                if let Some(hint) = hint {
                    out.hints.insert(backend, hint);
                }
                let parent = parents.get(i).copied().unwrap_or(-1);
                // `draggable=true` is a handle a user grabs, handler or not.
                // The cheap tests first: most elements fail them, and
                // whether a click could land walks the ancestors.
                if (listening[i] || (pointer(index) && !pointer(parent)) || draggable.trim() == "true")
                    && landable(index)
                {
                    match items(index) {
                        Some(items) => out.nodes.extend(
                            items
                                .into_iter()
                                .filter(|&k| landable(k))
                                .filter_map(|k| backends.get(k as usize))
                                .map(|&b| b as u64),
                        ),
                        None => {
                            out.nodes.insert(backend);
                            let words = text_in(index);
                            if !words.is_empty() {
                                out.texts.insert(backend, words);
                            }
                        }
                    }
                }
            }
        }
        out
    }
}

impl Page {
    /// Backend node id (an `ax` ref) of the element `target` names now, so
    /// a later op can follow that element while its text or name changes.
    pub fn element_ref(&self, target: &Target, wait: Duration, timeout: Duration) -> Result<u64> {
        self.backend_id(target, wait, timeout)
    }

    /// Backend node id of the element `target` names (for `ax --selector`).
    fn backend_id(&self, target: &Target, wait: Duration, timeout: Duration) -> Result<u64> {
        if let Target::Ref(node) = target {
            return Ok(*node);
        }
        let finder = finder_expr(target, wait_budget_ms(wait, timeout), "ax");
        let res = self.send(
            "Runtime.evaluate",
            json!({ "expression": format!("(async () => {{ {OWN_TIME} return await {finder}; }})()"), "awaitPromise": true, "objectGroup": "nv-ax" }),
            timeout,
        )?;
        if let Some(details) = res.get("exceptionDetails") {
            bail!("{}", exception_message(details));
        }
        let object = res
            .get("result")
            .and_then(|r| r.get("objectId"))
            .and_then(Value::as_str)
            .ok_or_else(|| {
                anyhow::anyhow!("ax: the element to scope to is gone from the page; run `ax` for fresh refs")
            })?
            .to_string();
        let described = self.send("DOM.describeNode", json!({ "objectId": object }), timeout);
        let _ = self.send("Runtime.releaseObjectGroup", json!({ "objectGroup": "nv-ax" }), timeout);
        described?.get("node").and_then(|n| n.get("backendNodeId")).and_then(Value::as_u64).ok_or_else(|| {
            anyhow::anyhow!("ax: the element to scope to is gone from the page; run `ax` for fresh refs")
        })
    }

    /// Lightpanda gives every password field the value `*****`, typed into or
    /// not, so an empty one read as filled. Each such field is asked what it
    /// holds instead, and shows Chrome's form: a dot per character, or no
    /// value when it is empty. A field that cannot be asked keeps the stars.
    fn unmask_passwords(&self, nodes: &mut [Value], timeout: Duration) {
        for node in nodes.iter_mut() {
            let masked = node.get("value").and_then(|v| v.get("value")).and_then(Value::as_str) == Some("*****");
            let Some(id) = node.get("backendDOMNodeId").and_then(Value::as_u64) else {
                continue;
            };
            if !masked {
                continue;
            }
            let Ok((len, _)) = self.call_on_ref(
                id,
                "function () { return this.type === 'password' ? String(this.value).length : -1; }",
                &[],
                true,
                timeout,
            ) else {
                continue;
            };
            match len.as_i64() {
                Some(0) => {
                    if let Some(o) = node.as_object_mut() {
                        o.remove("value");
                    }
                }
                Some(n) if n > 0 => node["value"] = json!({ "type": "string", "value": "•".repeat(n as usize) }),
                _ => {}
            }
        }
    }

    /// Lightpanda takes a native checkbox's or radio's state in its
    /// accessibility tree from the `checked` attribute, the state the page
    /// loaded with, rather than from the element: after a click the tree
    /// still showed the old state. In the DeepSeek eval (run 39691526622) an
    /// agent on the preferences form read a box it had ticked as unticked,
    /// clicked it again, and ran out of turns with both boxes as they began.
    /// The states are read from the elements, in one call for all of them,
    /// and written into the nodes.
    fn live_checked(&self, nodes: &mut [Value], timeout: Duration) {
        let boxes: Vec<(usize, u64)> = nodes
            .iter()
            .enumerate()
            .filter_map(|(i, n)| {
                let role = n.get("role").and_then(|r| r.get("value")).and_then(Value::as_str)?;
                if role != "checkbox" && role != "radio" {
                    return None;
                }
                Some((i, n.get("backendDOMNodeId").and_then(Value::as_u64)?))
            })
            .collect();
        if boxes.is_empty() {
            return;
        }
        let session = Some(self.session_id.as_str());
        let states: Option<Vec<Value>> = self.block_on(async {
            let resolved = futures_util::future::join_all(boxes.iter().map(|&(_, id)| {
                self.client.send(
                    "DOM.resolveNode",
                    json!({ "backendNodeId": id, "objectGroup": "nv-live" }),
                    session,
                    timeout,
                )
            }))
            .await;
            let ids: Vec<Option<String>> = resolved
                .iter()
                .map(|r| r.as_ref().ok()?.get("object")?.get("objectId")?.as_str().map(str::to_string))
                .collect();
            let this = ids.iter().flatten().next()?.clone();
            let arguments: Vec<Value> = ids
                .iter()
                .map(|id| match id {
                    Some(id) => json!({ "objectId": id }),
                    None => json!({ "value": null }),
                })
                .collect();
            let res = self
                .client
                .send(
                    "Runtime.callFunctionOn",
                    json!({
                        "objectId": this,
                        "functionDeclaration": "function (...els) { return els.map(e => e && e.tagName === 'INPUT' \
                            && (e.type === 'checkbox' || e.type === 'radio') ? e.checked : null); }",
                        "arguments": arguments,
                        "returnByValue": true,
                    }),
                    session,
                    timeout,
                )
                .await;
            let _ = self
                .client
                .send("Runtime.releaseObjectGroup", json!({ "objectGroup": "nv-live" }), session, timeout)
                .await;
            res.ok()?.get("result")?.get("value")?.as_array().cloned()
        });
        let Some(states) = states else { return };
        for (&(i, _), state) in boxes.iter().zip(states.iter()) {
            let Some(checked) = state.as_bool() else { continue };
            let value = json!({ "type": "tristate", "value": if checked { "true" } else { "false" } });
            let node = &mut nodes[i];
            if !node.get("properties").is_some_and(Value::is_array) {
                node["properties"] = json!([]);
            }
            let props = node["properties"].as_array_mut().expect("an array");
            match props.iter_mut().find(|p| p.get("name").and_then(Value::as_str) == Some("checked")) {
                Some(p) => p["value"] = value,
                None => props.push(json!({ "name": "checked", "value": value })),
            }
        }
    }

    /// Read a large page ahead of its first `ax`, while the agent reads
    /// what `goto` said: a journal armed and primed, then the page
    /// captured, and the snapshot kept as a read keeps it, unprinted. The
    /// `ax` that comes next is then patched with what changed since (see
    /// [`Page::read_delta`]) instead of capturing the page itself. Not on
    /// a page small enough to capture quickly, nor where a read would not
    /// keep its snapshot, nor one whose capture would take longer than
    /// `budget`. Says why not, or "" once kept.
    pub fn pre_read(&self, budget: Duration, timeout: Duration) -> &'static str {
        if !delta_reads() || !rest_prime() || self.shared.is_single_target() {
            return "off";
        }
        let generation = self.nav_generation();
        let Some(nodes) = self.dom_nodes(timeout) else { return "no node count" };
        if nodes <= JOURNAL_NODES {
            return "small page";
        }
        if Duration::from_micros(nodes * PRE_READ_NODE_US) > budget {
            return "too large for the client's pause";
        }
        let Some((id, watched, rested)) = self.arm_journal(timeout) else { return "no journal" };
        if !rested {
            return "not primed";
        }
        // The read that patches this asks for the document's listeners with
        // its first command: its handle is asked for here, while the client
        // pauses.
        let _ = self.kept_object(&self.document, "document", timeout);
        let started = std::time::Instant::now();
        let Some(raw) = self.dom_snapshot(timeout) else { return "no snapshot" };
        let Some(snap) = snap_from_raw(&raw) else { return "no document" };
        drop(std::thread::spawn(move || drop(raw)));
        crate::timing::record("pre_read", started);
        if watched < snap.docs.len() as u64 || has_closed_shadow_root(&snap) {
            return "not watched whole";
        }
        *self.kept.lock().unwrap() = Some(Kept { journal: id, snap, rested: true, generation, print: None });
        self.pre_journal.store(id, std::sync::atomic::Ordering::Relaxed);
        ""
    }

    /// The snapshot [`Page::pre_read`] kept is still there: no read took it.
    pub fn pre_read_unused(&self) -> bool {
        let pre = self.pre_journal.load(std::sync::atomic::Ordering::Relaxed);
        pre != 0 && self.kept.lock().unwrap().as_ref().is_some_and(|k| k.journal == pre)
    }

    /// Accessibility snapshot for agents (see [`ax`]): an indented text
    /// tree with `[ref=N]` on actionable nodes, iframes included. `json`
    /// keeps the older flat `[{ref, role, name, value?}]` list.
    pub fn ax_tree(&self, timeout: Duration, opts: &AxOptions) -> Result<Value> {
        let started = std::time::Instant::now();
        let result = self.ax_tree_inner(timeout, opts);
        crate::timing::record("ax_total", started);
        result
    }

    fn ax_tree_inner(&self, timeout: Duration, opts: &AxOptions) -> Result<Value> {
        let tree = self.ax_tree_read(timeout, opts);
        // A delta read written ahead that the read did not use (it read
        // whole, or Chrome's tree).
        *self.delta_started.lock().unwrap() = None;
        let tree = tree?;
        // An engine whose tree leaves shadow roots out (Obscura 0.2.7, see
        // `events::AX_SHADOW_PAGE`): what they hold is listed from the page,
        // and the documents of frames too where no `Iframe` line holds one.
        let page_side =
            self.shared.ax_shadow_mode.load(std::sync::atomic::Ordering::Relaxed) == super::events::AX_SHADOW_PAGE;
        match tree {
            Value::String(text) if page_side && !opts.json => {
                let frames = !text.lines().any(|l| l.trim_start().starts_with("- Iframe") && l.ends_with(':'));
                Ok(Value::String(self.page_side_ax(text, opts, frames, timeout)))
            }
            tree => Ok(tree),
        }
    }

    fn ax_tree_read(&self, timeout: Duration, opts: &AxOptions) -> Result<Value> {
        self.fresh_layout(timeout);
        // Only a read that arms a journal leaves one standing for itself,
        // and its snapshot.
        *self.journal.lock().unwrap() = None;
        // A snapshot kept in another document is no base for this one: its
        // journal is gone with that document, so a patch could only fail
        // (after asking for the listeners and sending the delta function
        // with the arming, 27 KB on a new document) and capture whole.
        let generation = self.nav_generation();
        let prior = self.kept.lock().unwrap().take().filter(|k| k.generation == generation);
        let tree_opts = !opts.json && opts.max_depth.is_none() && !self.shared.is_single_target();
        // A large page's tree is built from the DOM snapshot; anything that
        // path can't serve falls back to Chrome's tree below.
        // `NAVIGERA_AX_SOURCE=chrome|dom` picks one (for comparing them).
        let forced = ax_source();
        // A read that may be patched asks for the document's listeners in
        // the same round trip as the node count (see `read_delta`).
        *self.listeners_started.lock().unwrap() = None;
        let patching = tree_opts && forced.is_none() && opts.journal && delta_reads();
        let mut counted = None;
        if let Some(prior) = prior.as_ref().filter(|_| patching) {
            let generation = self.nav_generation();
            let document = self.document.lock().unwrap().clone().filter(|(g, _)| *g == generation);
            if let Some((_, object)) = document {
                *self.listeners_started.lock().unwrap() = Some(self.start(
                    "DOMDebugger.getEventListeners",
                    json!({ "objectId": object, "depth": -1, "pierce": true }),
                    timeout,
                ));
            }
            // The node count, then the delta read itself, in the same
            // round trip: it was one of its own after the count.
            counted = Some(self.start("Memory.getDOMCounters", json!({}), timeout));
            self.delta_ahead(prior, timeout);
        }
        let nodes = match counted {
            Some(counted) => self.finish(counted).ok().and_then(|c| c.get("nodes").and_then(Value::as_u64)),
            None if tree_opts && forced.is_none() => self.dom_nodes(timeout),
            None => None,
        };
        // `both`: Chrome's tree, a separator line, then the snapshot's, of
        // the same page load (for checking one against the other).
        if tree_opts && forced.map(str::trim) == Some("both") {
            let chrome = self.ax_tree_full(timeout, opts, None)?;
            let dom = self.ax_tree_dom(timeout, opts, None, false)?;
            return Ok(Value::String(format!(
                "{}\n=== DOM snapshot tree ===\n{}",
                chrome.as_str().unwrap_or(""),
                dom.as_str().unwrap_or("")
            )));
        }
        let from_dom = tree_opts
            && match forced.map(str::trim) {
                Some("dom") => true,
                Some(_) => false,
                None => nodes.is_some(),
            };
        if from_dom {
            // A journal pays where reading again costs more than keeping it.
            let journal = opts.journal && nodes.is_some_and(|n| n > JOURNAL_NODES);
            // A small page reads Chrome's tree where the snapshot's would
            // print otherwise (see DOM_TREE_NODES).
            let small = forced.is_none() && nodes.is_some_and(|n| n <= DOM_TREE_NODES);
            match self.ax_tree_dom(timeout, &AxOptions { journal, ..opts.clone() }, prior, small) {
                Ok(text) => return Ok(text),
                Err(e) => crate::timing::log(&format!("[ax] DOM snapshot tree failed, reading Chrome's: {e:#}")),
            }
        }
        // The text tree stops at the output limit, so on a large page it
        // need not read the whole tree: fetch lazily from the root and
        // stop. Anything the lazy path cannot serve (JSON, a depth cap,
        // no limit, a browser without the lazy calls) reads the full tree
        // exactly as before, and a failed lazy fetch falls back to it.
        if tree_opts && opts.limit > 0 {
            // A scoped snapshot reads its subtree lazily, whatever the page;
            // a whole page is read lazily when it is well past the limit,
            // and only while the walk costs less than one full read would
            // (see LAZY_CALLS_PER_NODE).
            let nodes = if forced.is_some() { self.dom_nodes(timeout) } else { nodes };
            let (lazy, budget) = match &opts.scope {
                Some(_) => (true, None),
                None => match nodes {
                    Some(nodes) => (nodes > opts.limit as u64 * 4, Some((nodes as f64 * LAZY_CALLS_PER_NODE) as usize)),
                    // An unknown count: the lazy walk, as before.
                    None => (true, None),
                },
            };
            if lazy {
                // What the walk reads first (frames, clickable elements) is
                // the full read's too: read once, kept if the walk gives up.
                let mut parts = None;
                if let Ok(text) = self.ax_tree_lazy(timeout, opts, budget, &mut parts) {
                    return Ok(text);
                }
                return self.ax_tree_full(timeout, opts, parts);
            }
        }
        self.ax_tree_full(timeout, opts, None)
    }

    /// The text tree built from the DOM snapshot (see `domax`): one
    /// snapshot serves the tree and the clickable elements.
    /// `small`: the page is small enough that Chrome's tree is read instead
    /// where the snapshot's would print otherwise (see DOM_TREE_NODES).
    fn ax_tree_dom(&self, timeout: Duration, opts: &AxOptions, prior: Option<Kept>, small: bool) -> Result<Value> {
        // Taken before anything is armed: a navigation from here on leaves
        // what this read keeps older than the next read's document.
        let generation = self.nav_generation();
        // A scope is found first: only its subtree is built.
        let root_backend_id = match &opts.scope {
            Some(target) => Some(self.backend_id(target, DEFAULT_ELEMENT_WAIT, timeout)?),
            None => None,
        };
        // After an action, the last read's snapshot with what changed
        // since read again; else the page captured whole.
        let mut armed = None;
        let mut patched = None;
        self.prime_settled();
        let primed = self.primed.lock().unwrap().take();
        // An action primed the journal, or its arming did: patched.
        let mut prior = prior
            .filter(|k| opts.journal && delta_reads() && (primed == Some(k.journal) || (primed.is_none() && k.rested)));
        // The last print, to reuse what nothing changed in when the
        // snapshot is patched.
        let last_print = prior.as_mut().and_then(|k| k.print.take());
        let mut dirt = None;
        if let Some(prior) = prior {
            let started = std::time::Instant::now();
            match self.read_delta(prior, timeout) {
                Ok((snap, changed, arming)) => {
                    patched = Some(snap);
                    dirt = Some(changed);
                    armed = arming;
                }
                Err((why, arming)) => {
                    crate::timing::log(&format!("[delta] captured whole: {why}"));
                    armed = arming;
                }
            }
            crate::timing::record("ax_delta", started);
        }
        let snap = match patched {
            Some(snap) => snap,
            None => {
                // Armed before the capture: a change between the two leaves the
                // journal dirty (a read again), never unseen.
                if opts.journal && armed.is_none() {
                    // The next read here is patched, and asks for the
                    // document's listeners with its first command: the
                    // document's handle comes in the arming's first round
                    // trip, not one of its own then.
                    let known = self.document.lock().unwrap().as_ref().is_some_and(|(g, _)| *g == generation);
                    let document = (!known).then(|| {
                        self.start(
                            "Runtime.evaluate",
                            json!({ "expression": "document", "objectGroup": "nv-global" }),
                            timeout,
                        )
                    });
                    armed = self.arm_journal(timeout);
                    let id = document
                        .and_then(|d| self.finish(d).ok())
                        .and_then(|v| v.pointer("/result/objectId").and_then(Value::as_str).map(str::to_string));
                    if let Some(id) = id {
                        *self.document.lock().unwrap() = Some((generation, id));
                    }
                }
                let started = std::time::Instant::now();
                let raw = self.dom_snapshot(timeout).ok_or_else(|| anyhow::anyhow!("no DOM snapshot"))?;
                crate::timing::record("ax_dom_snapshot", started);
                let started = std::time::Instant::now();
                let snap = snap_from_raw(&raw).ok_or_else(|| anyhow::anyhow!("the snapshot has no document"))?;
                crate::timing::record("ax_dom_columns", started);
                snap
            }
        };
        if let Some(why) = small.then(|| snap.reads_unlike_chrome()).flatten() {
            anyhow::bail!("{why}: Chrome's tree prints it");
        }
        // It speaks for the read only if it watched every document the
        // snapshot holds (a frame of another origin in the page's process
        // can't be watched from the page).
        let docs = snap.docs.len() as u64;
        // Nor can it watch inside a closed shadow root, which the snapshot
        // reads.
        let closed = armed.is_some() && has_closed_shadow_root(&snap);
        let journal = armed.filter(|&(_, watched, _)| watched >= docs && !closed).map(|(id, _, rested)| (id, rested));
        *self.journal.lock().unwrap() = journal.map(|(id, _)| id);
        let started = std::time::Instant::now();
        // The whole page's tree is made only to compare against; a scope and
        // the normal read both make the nodes the walk reaches, and stop at
        // the limit.
        let whole = !lazy_build();
        let strings = domax::strings(&snap);
        // The clickable elements and the tree read the same snapshot, side
        // by side.
        let (clicks, built, source) = std::thread::scope(|s| {
            let clicks = s.spawn(|| clickables_from(&snap));
            let (built, source) = match root_backend_id {
                Some(backend) => (None, domax::Lazy::scoped(&snap, &strings, backend)),
                None if whole => (domax::build(&snap), None),
                None => (None, domax::Lazy::new(&snap, &strings)),
            };
            (clicks.join(), built, source)
        });
        let clicks = clicks.map_err(|_| anyhow::anyhow!("reading the snapshot's clickable elements failed"))?;
        if built.is_none() && source.is_none() {
            bail!("the snapshot has no document");
        }
        crate::timing::record("ax_dom_build", started);
        // `Lazy::scoped` is `None` only when the scope's backend is not in
        // the snapshot at all; an empty root is a hidden scope, which
        // `build_scoped` also rendered as an empty tree.
        if let (Some(_backend), None) = (root_backend_id, &built) {
            if source.is_none() {
                bail!("the scope is not in the snapshot's tree");
            }
        }
        let (title, url) = match (&built, &source) {
            (Some(b), _) => (b.title.clone(), b.url.clone()),
            (None, Some(l)) => (l.title.clone(), l.url.clone()),
            (None, None) => unreachable!(),
        };
        let (origin, page) = ax::origin_and_page(&url);
        let started = std::time::Instant::now();
        let header = page_line(&title, &url);
        let mut render_opts = ax::Options {
            full_text: opts.full_text,
            all_refs: opts.all_refs,
            limit: opts.limit,
            root_backend_id,
            origin,
            page,
            clicks,
            lazy_budget: None,
        };
        // A whole-page print from the snapshot reuses the last print's
        // lines where nothing changed, and records its own for the next.
        let mut print = None;
        let rendered = match (&built, &source) {
            (Some(b), _) => ax::render_nodes(&header, &b.nodes, &b.frames, &render_opts),
            (None, Some(l)) if root_backend_id.is_none() && journal.is_some() => {
                let facts = l.facts();
                let plan = match (&last_print, &dirt) {
                    (Some(last), Some(dirt)) => {
                        l.plan(dirt, &last.facts, &facts, &clicks_changed(&last.clicks, &render_opts.clicks))
                    }
                    _ => None,
                };
                let old =
                    last_print.as_ref().zip(plan.as_ref()).map(|(last, plan)| (&last.spans, plan as &dyn ax::Dirty));
                let (rendered, spans) = ax::render_source_reusing(&header, l, &render_opts, old);
                print = Some((spans, facts));
                rendered
            }
            (None, Some(l)) => ax::render_source(&header, l, &render_opts),
            (None, None) => unreachable!(),
        };
        crate::timing::record("ax_render", started);
        drop(source);
        drop(strings);
        let print =
            print.map(|(spans, facts)| KeptPrint { spans, facts, clicks: std::mem::take(&mut render_opts.clicks) });
        // Freeing a large tree or snapshot takes milliseconds: not on the
        // way to the answer.
        std::thread::spawn(move || drop((built, render_opts, last_print)));
        match journal {
            Some((journal, rested)) => {
                *self.kept.lock().unwrap() = Some(Kept { journal, snap, rested, generation, print })
            }
            None => drop(std::thread::spawn(move || drop(snap))),
        }
        self.remember_refs(&rendered.refs, &url, root_backend_id);
        Ok(Value::String(rendered.text))
    }

    /// The elements with a click, mousedown or mouseup listener of their
    /// own (what `isClickable` counts besides links, fields and editable
    /// text), in every document: one call, ~5 ms on a 10,000-row page.
    fn listeners(&self, timeout: Duration) -> Option<FxSet<i64>> {
        let started = std::time::Instant::now();
        // The document is kept between reads (see `kept_object`); one from
        // a document since replaced is refused, and asked for again.
        let mut got = None;
        // Asked for ahead, with the read's first command: its answer is here.
        if let Some(early) = self.listeners_started.lock().unwrap().take() {
            match self.finish(early) {
                Err(e) if global_gone(&e) => *self.document.lock().unwrap() = None,
                other => got = other.ok(),
            }
        }
        for _ in 0..2 {
            if got.is_some() {
                break;
            }
            let object = self.kept_object(&self.document, "document", timeout).ok()??;
            match self.send(
                "DOMDebugger.getEventListeners",
                json!({ "objectId": object, "depth": -1, "pierce": true }),
                timeout,
            ) {
                Err(e) if global_gone(&e) => *self.document.lock().unwrap() = None,
                other => {
                    got = other.ok();
                    break;
                }
            }
        }
        crate::timing::record("ax_listeners", started);
        let got = got?;
        Some(
            got.get("listeners")?
                .as_array()?
                .iter()
                .filter(|l| l.get("type").and_then(Value::as_str).is_some_and(|t| CLICK_LISTENERS.contains(&t)))
                .filter_map(|l| l.get("backendNodeId").and_then(Value::as_i64))
                .collect(),
        )
    }

    /// The delta read [`Self::read_delta`] would send for `prior`, written
    /// now, behind the listeners and the node count, so it shares their
    /// round trip. Only where the read will be patched as things stand
    /// (`ax_tree_dom`'s test); a read that ends up whole or from Chrome's
    /// tree lets it go ([`Self::ax_tree_inner`]): it armed a journal that
    /// the read's own arming replaces, as after a delta read that failed.
    fn delta_ahead(&self, prior: &Kept, timeout: Duration) {
        self.prime_settled();
        let primed = *self.primed.lock().unwrap();
        let Some(doc) = prior.snap.docs.first() else { return };
        if !(primed == Some(prior.journal) || (primed.is_none() && prior.rested)) {
            return;
        }
        let max = (doc.parent.len() / 8).max(500);
        let id = JOURNAL_IDS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let args = [json!(prior.journal), json!(max), json!(id)];
        if let Some(call) = self.call_fn_start(delta_fn(), &args, false, timeout) {
            let nodes = self.delta_nodes(timeout);
            *self.delta_started.lock().unwrap() = Some(DeltaAhead { journal: prior.journal, max, id, call, nodes });
        }
    }

    /// The tree read after an action, as the last read's snapshot (`prior`)
    /// with what changed since read again from the page (see
    /// [`JOURNAL_DELTA`]): the cost of the change, not of the page. The new
    /// journal is armed in the same evaluation (its id and documents come
    /// back either way, for the whole capture to reuse). Why not when the
    /// journal can't say what changed, the change is too big to read
    /// faster than a capture, or the page moved under the reading.
    fn read_delta(
        &self,
        prior: Kept,
        timeout: Duration,
    ) -> std::result::Result<(Snap, Dirt, Arming), (String, Arming)> {
        if prior.snap.docs.is_empty() {
            return Err(("no document".into(), None));
        }
        // A listener added or taken off since the read changes no DOM: the
        // elements with one now, against what the snapshot marked.
        let listened = self.listeners(timeout).ok_or_else(|| ("no listeners".to_string(), None))?;
        let mut ops = Vec::new();
        // Clickable then, not listened now, and not by its kind: fine where
        // the node is read again or gone, else a listener came off.
        let mut unsure = Vec::new();
        for (d, doc) in prior.snap.docs.iter().enumerate() {
            let mut was = vec![false; doc.parent.len()];
            for &i in &doc.clickable {
                was[i] = true;
            }
            for (i, &b) in doc.backend.iter().enumerate() {
                if doc.ty[i] != 1 {
                    continue;
                }
                // Listened now: clickable. Not clickable then, nor listened
                // now: still not (what else makes it clickable is its kind,
                // and a change to that is read again). Clickable then and
                // not listened now: still, if its kind makes it so; else a
                // listener came off, or it is a kind this can't tell.
                let now = if listened.contains(&b) {
                    true
                } else if !was[i] || clickable_by_rule(&prior.snap, d, i) == Some(true) {
                    continue;
                } else if d == 0 {
                    unsure.push(b);
                    continue;
                } else {
                    return Err(("a listener taken off in a frame".into(), None));
                };
                if now != was[i] {
                    if d > 0 {
                        return Err(("a listener in a frame".into(), None));
                    }
                    ops.push(Op::Clickable { backend: b, on: now });
                }
            }
        }
        let doc = &prior.snap.docs[0];
        // Reading a node here costs more than capturing one does (about
        // 10 us against 6.5 on a 10,000-row page, Chrome 153), and both
        // then build the whole tree: past an eighth of the page, capture.
        let max = (doc.parent.len() / 8).max(500);
        // Written ahead with the listeners (see `delta_ahead`), else now.
        let ahead = self.delta_started.lock().unwrap().take().filter(|a| a.journal == prior.journal && a.max == max);
        let id =
            ahead.as_ref().map_or_else(|| JOURNAL_IDS.fetch_add(1, std::sync::atomic::Ordering::Relaxed), |a| a.id);
        let started = std::time::Instant::now();
        // The ids of the nodes it leaves are asked for behind it, in its
        // round trip.
        let delta_args = [json!(prior.journal), json!(max), json!(id)];
        let (call, mut nodes) = match ahead {
            Some(ahead) => (Some(ahead.call), Some(ahead.nodes)),
            None => {
                let call = self.call_fn_start(delta_fn(), &delta_args, false, timeout);
                let nodes = call.is_some().then(|| self.delta_nodes(timeout));
                (call, nodes)
            }
        };
        let r = match call {
            Some(started) => match self.finish(started) {
                Err(e) if global_gone(&e) => {
                    self.forget_global();
                    nodes = None;
                    self.call_fn(delta_fn(), &delta_args, false, timeout)
                }
                other => other,
            },
            None => self.call_fn(delta_fn(), &delta_args, false, timeout),
        };
        crate::timing::record("delta_read", started);
        let v = r.map_err(|e| (format!("{e:#}"), None))?;
        if let Some(details) = v.get("exceptionDetails") {
            return Err((exception_message(details), None));
        }
        let v = v.pointer("/result/value").ok_or_else(|| ("no answer".to_string(), None))?;
        let arm = &v["a"];
        let armed = arming_of(id, arm);
        let fail = |why: String| (why, armed);
        let d = &v["d"];
        if let Some(why) = d.as_str() {
            return Err(fail(why.to_string()));
        }
        let js_ops = d.get("ops").and_then(Value::as_array).ok_or_else(|| fail("no ops".into()))?;
        let started = std::time::Instant::now();
        let nodes = nodes.unwrap_or_else(|| self.delta_nodes(timeout));
        let nodes = self.finish(nodes).map_err(|e| fail(format!("{e:#}")))?;
        let given = delta_given(&nodes).map_err(|e| fail(e.into()))?;
        let shown = self.pseudo_elements(d.get("ps"), &given, timeout).map_err(|e| fail(format!("{e:#}")))?;
        crate::timing::record("delta_ids", started);
        ops.extend(delta_ops(js_ops, &given, &shown, doc, &|b| listened.contains(&b)).map_err(|e| fail(e.into()))?);
        let mut read: FxSet<i64> = FxSet::default();
        if !unsure.is_empty() {
            for op in &ops {
                let nodes: Box<dyn Iterator<Item = &NewNode>> = match op {
                    Op::Replace { nodes, .. } => Box::new(nodes.iter()),
                    Op::Children { children, .. } => Box::new(children.iter().flat_map(|c| match c {
                        Child::New(nodes) => nodes.as_slice(),
                        Child::Keep(_) => &[],
                    })),
                    Op::Clickable { .. } => Box::new(std::iter::empty()),
                };
                read.extend(nodes.map(|n| n.backend));
            }
        }
        let started = std::time::Instant::now();
        let (snap, dirt) = prior.snap.patch_dirt(ops).map_err(|e| fail(e.into()))?;
        crate::timing::record("delta_patch", started);
        if !unsure.is_empty() {
            let kept: FxSet<i64> = snap.docs[0].backend.iter().copied().collect();
            if unsure.iter().any(|b| kept.contains(b) && !read.contains(b)) {
                return Err(fail("a listener taken off".into()));
            }
        }
        crate::timing::log(&format!("[delta] read {} nodes", d.get("n").and_then(Value::as_u64).unwrap_or(0)));
        Ok((snap, dirt, armed))
    }

    /// The nodes [`JOURNAL_DELTA`] left, asked for: each with its id and
    /// attributes, which Chrome gives for a node in a value it serializes
    /// deep (see [`delta_given`]). Written behind the delta read, in its round trip,
    /// and let go behind itself.
    fn delta_nodes(&self, timeout: Duration) -> Started {
        let nodes = self.start(
            "Runtime.evaluate",
            json!({
                "expression": DELTA_NODES,
                "objectGroup": "nv-delta",
                "serializationOptions": {
                    "serialization": "deep",
                    "maxDepth": 2,
                    "additionalParameters": { "maxNodeDepth": 0, "includeShadowTree": "all" },
                },
            }),
            timeout,
        );
        self.post("Runtime.releaseObjectGroup", json!({ "objectGroup": "nv-delta" }));
        nodes
    }

    /// `DOM.describeNode` of the nodes a delta read pseudo-elements of (`at`:
    /// their places among its nodes, `given`), by id: a page's scripts
    /// can't hold a pseudo-element, so its id comes from here.
    fn pseudo_elements(&self, at: Option<&Value>, given: &[Given], timeout: Duration) -> Result<FxMap<i64, Value>> {
        let of = at.and_then(Value::as_array).into_iter().flatten();
        let of: Vec<i64> = of.filter_map(|i| Some(given.get(i.as_u64()? as usize)?.id)).collect();
        if of.is_empty() {
            return Ok(FxMap::default());
        }
        let asked: Vec<Started> = of
            .iter()
            .map(|b| self.start("DOM.describeNode", json!({ "backendNodeId": b, "depth": 0 }), timeout))
            .collect();
        let nodes = self.block_on(futures_util::future::join_all(asked));
        of.into_iter().zip(nodes).map(|(b, v)| Ok((b, v?.get("node").cloned().context("no node")?))).collect()
    }

    /// The page's DOM node count (`Memory.getDOMCounters`), what one full
    /// read of the tree costs in proportion to.
    fn dom_nodes(&self, timeout: Duration) -> Option<u64> {
        self.send("Memory.getDOMCounters", json!({}), timeout).ok().and_then(|c| c.get("nodes").and_then(Value::as_u64))
    }

    /// Text tree from a lazy fetch: the root (or the partial tree around
    /// a scope) plus children on demand, in sibling windows, until the
    /// output limit is reached. Errors, and any failed child fetch, bail
    /// so [`Self::ax_tree`] falls back to the full tree.
    fn ax_tree_lazy(
        &self,
        timeout: Duration,
        opts: &AxOptions,
        budget: Option<usize>,
        parts: &mut Option<(Vec<ax::Frame>, ax::Clickables)>,
    ) -> Result<Value> {
        // getRootAXNode and getChildAXNodes answer -32000 until the domain
        // is enabled; getFullAXTree does not need it, so without this the
        // lazy path bailed on its first call and silently read the whole
        // tree (the bench numbers for the first lazy build were full-tree
        // numbers, not lazy ones).
        self.send("Accessibility.enable", json!({}), timeout)?;
        let root_backend_id = match &opts.scope {
            Some(target) => Some(self.backend_id(target, DEFAULT_ELEMENT_WAIT, timeout)?),
            None => None,
        };
        // The page's root, for the header line (and, unscoped, the seed).
        let main_root = self.send("Accessibility.getRootAXNode", json!({}), timeout)?;
        let main_root = match main_root.get("node") {
            Some(node) if node.is_object() => node.clone(),
            // An engine that answers without a root (Obscura 0.2.7: `{}`,
            // as it answers getChildAXNodes) would print an empty tree:
            // read the full tree instead.
            _ => bail!("Accessibility.getRootAXNode answered no node"),
        };
        let (seed, scoped_backend) = match root_backend_id {
            Some(backend) => {
                let res = self.send("Accessibility.getPartialAXTree", json!({ "backendNodeId": backend }), timeout)?;
                let nodes = res.get("nodes").and_then(Value::as_array).cloned().unwrap_or_default();
                if !nodes.iter().any(|n| n.get("backendDOMNodeId").and_then(Value::as_u64) == Some(backend)) {
                    bail!("partial AX tree has no node for the scope");
                }
                (nodes, Some(backend))
            }
            None => (vec![main_root.clone()], None),
        };
        let frames = self.frame_trees(timeout);
        let started = std::time::Instant::now();
        let clicks = self.clickables(timeout);
        crate::timing::record("ax_clickables", started);
        *parts = Some((frames.clone(), clicks.clone()));
        let title = ax_str(&main_root, "name").to_string();
        let url = main_root
            .get("properties")
            .and_then(Value::as_array)
            .and_then(|props| props.iter().find(|p| p.get("name").and_then(Value::as_str) == Some("url")))
            .and_then(|p| p.get("value").and_then(|v| v.get("value")).and_then(Value::as_str))
            .unwrap_or_default()
            .to_string();
        let (origin, page) = ax::origin_and_page(&url);
        let client = self.client.clone();
        let session = self.session_id.clone();
        let handle = self.handle.clone();
        let fetch: ax::AxFetch = Box::new(move |parents: &[String]| {
            let futs = parents.iter().map(|id| {
                // CDP names the parameter `id`, not `nodeId` (Chrome 156
                // rejects `nodeId` with -32602, which used to fail every
                // lazy fetch and fall back to the full tree).
                client.send("Accessibility.getChildAXNodes", json!({ "id": id }), Some(&session), timeout)
            });
            let results = handle.block_on(futures_util::future::join_all(futs));
            let mut nodes = Vec::new();
            let mut failed = false;
            for r in results {
                match r {
                    Ok(v) => {
                        if let Some(arr) = v.get("nodes").and_then(Value::as_array) {
                            nodes.extend(arr.iter().cloned());
                        }
                    }
                    Err(_) => failed = true,
                }
            }
            (nodes, failed)
        });
        let started = std::time::Instant::now();
        let (rendered, failed) = ax::render_lazy(
            &page_line(&title, &url),
            &seed,
            &frames,
            &ax::Options {
                full_text: opts.full_text,
                all_refs: opts.all_refs,
                limit: opts.limit,
                root_backend_id: scoped_backend,
                origin,
                page,
                clicks,
                lazy_budget: budget,
            },
            fetch,
        );
        crate::timing::record("ax_lazy_walk", started);
        if failed {
            bail!("lazy AX fetch failed");
        }
        self.remember_refs(&rendered.refs, &url, scoped_backend);
        Ok(Value::String(rendered.text))
    }

    fn ax_tree_full(
        &self,
        timeout: Duration,
        opts: &AxOptions,
        parts: Option<(Vec<ax::Frame>, ax::Clickables)>,
    ) -> Result<Value> {
        let mut params = json!({});
        if let Some(d) = opts.max_depth {
            params["depth"] = json!(d);
        }
        let started = std::time::Instant::now();
        let mut res = self.send("Accessibility.getFullAXTree", params, timeout)?;
        crate::timing::record("ax_full_call", started);
        // Taken, not cloned: the reply is megabytes on a large page.
        let mut nodes = match res.get_mut("nodes").map(Value::take) {
            Some(Value::Array(nodes)) => nodes,
            _ => Vec::new(),
        };
        if self.shared.is_single_target() {
            self.unmask_passwords(&mut nodes, timeout);
            self.live_checked(&mut nodes, timeout);
        }
        if opts.json {
            return Ok(flat_ax(&nodes, opts.all));
        }
        let (frames, clicks) = match parts {
            Some(parts) => parts,
            None => {
                let started = std::time::Instant::now();
                let frames = self.frame_trees(timeout);
                crate::timing::record("ax_frames", started);
                // Lightpanda has no DOMSnapshot; its tree is printed as it comes.
                let started = std::time::Instant::now();
                let clicks =
                    if self.shared.is_single_target() { ax::Clickables::default() } else { self.clickables(timeout) };
                crate::timing::record("ax_clickables", started);
                (frames, clicks)
            }
        };
        let root = nodes.iter().find(|n| n.get("parentId").is_none());
        let mut title = root.map(|n| ax_str(n, "name").to_string()).unwrap_or_default();
        let mut url = root
            .and_then(|n| n.get("properties").and_then(Value::as_array))
            .and_then(|props| props.iter().find(|p| p.get("name").and_then(Value::as_str) == Some("url")))
            .and_then(|p| p.get("value").and_then(|v| v.get("value")).and_then(Value::as_str))
            .unwrap_or_default()
            .to_string();
        if title.is_empty() && url.is_empty() {
            // A root node with neither (Obscura 0.2.7): the page's own, for
            // the header and for the links the tree prints against its URL.
            if let Ok(page) = self.evaluate_raw("[document.title, location.href]", timeout) {
                title = page[0].as_str().unwrap_or_default().to_string();
                url = page[1].as_str().unwrap_or_default().to_string();
            }
        }
        let (origin, page) = ax::origin_and_page(&url);
        let root_backend_id = match &opts.scope {
            Some(target) => Some(self.backend_id(target, DEFAULT_ELEMENT_WAIT, timeout)?),
            None => None,
        };
        let started = std::time::Instant::now();
        let rendered = ax::render(
            &page_line(&title, &url),
            &nodes,
            &frames,
            &ax::Options {
                full_text: opts.full_text,
                all_refs: opts.all_refs,
                limit: opts.limit,
                root_backend_id,
                origin,
                page,
                clicks,
                lazy_budget: None,
            },
        );
        crate::timing::record("ax_render", started);
        self.remember_refs(&rendered.refs, &url, root_backend_id);
        let mut text = rendered.text;
        // Lightpanda's tree stops at a shadow root: what is inside is read
        // from the page instead (see `page_side_ax`).
        if self.shared.is_single_target() {
            text = self.page_side_ax(text, opts, false, timeout);
        }
        Ok(Value::String(text))
    }

    /// `text` with what open shadow roots (and, with `frames`, same-origin
    /// frames' documents) hold appended, read from the page without refs
    /// (see SHADOW_AX): for an engine whose tree has no such nodes.
    fn page_side_ax(&self, mut text: String, opts: &AxOptions, frames: bool, timeout: Duration) -> String {
        let scope = match &opts.scope {
            None => Value::Null,
            Some(Target::Selector(sel)) => json!(sel),
            Some(_) => return text,
        };
        let started = std::time::Instant::now();
        if let Ok(Value::Array(found)) = self.evaluate_raw(&format!("({SHADOW_AX})({scope}, {frames})"), timeout) {
            let shadow = ax::render_shadow(&found);
            if !shadow.is_empty() && !ax::lists_all(&text, &found) {
                if !text.ends_with('\n') {
                    text.push('\n');
                }
                text.push_str(shadow.trim_end());
            }
        }
        crate::timing::record("ax_page_side", started);
        text
    }

    /// Close this tab the way a user (and Playwright) does: `Page.close` on
    /// the page's own session, which runs the page's unload path, so a tab
    /// that hands work to another tab from `beforeunload` gets to do it.
    /// `Target.closeTarget` skips `beforeunload`. It stays as the fallback
    /// when `Page.close` is refused or the tab is still there after a short
    /// wait (a `beforeunload` dialog can hold the page open). The target list
    /// decides whether the tab is gone, not the replies: the reply to
    /// `Page.close` can be lost with the session it was sent on, and a
    /// `closeTarget` that comes too late finds no target.
    /// Stop working in the tab and leave it open: a user's tab the session
    /// was handed. What the session set on it (emulation, scripts) ends
    /// with its DevTools session.
    pub fn detach(&self, timeout: Duration) {
        self.shared.unregister(&self.session_id);
        let _ = self.block_on(self.client.send(
            "Target.detachFromTarget",
            json!({ "sessionId": self.session_id }),
            None,
            timeout,
        ));
    }

    pub fn close_target(&self, timeout: Duration) -> Result<()> {
        self.shared.unregister(&self.session_id);
        self.block_on(async {
            let polite =
                self.client.send("Page.close", json!({}), Some(&self.session_id), timeout.min(CLOSE_WAIT)).await;
            let started = std::time::Instant::now();
            loop {
                if !self.target_alive(timeout).await {
                    return Ok(());
                }
                if polite.is_err() || started.elapsed() >= CLOSE_WAIT {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            let forced =
                self.client.send("Target.closeTarget", json!({ "targetId": self.target_id }), None, timeout).await;
            if forced.is_err() && !self.target_alive(timeout).await {
                return Ok(());
            }
            forced?;
            Ok(())
        })
    }

    /// Is this tab's target still listed by the browser? Unknown counts as yes.
    async fn target_alive(&self, timeout: Duration) -> bool {
        match self.client.send("Target.getTargets", json!({}), None, timeout.min(CLOSE_WAIT)).await {
            Ok(v) => v
                .get("targetInfos")
                .and_then(Value::as_array)
                .map(|l| l.iter().any(|t| t.get("targetId").and_then(Value::as_str) == Some(self.target_id.as_str())))
                .unwrap_or(true),
            Err(_) => true,
        }
    }
}

/// What one child fetch of the lazy `ax` walk costs, in DOM nodes of a
/// full read: about a quarter. Measured (Chrome 153, text tables): a fetch
/// about 0.33 ms, a full read 0.09-0.15 ms per node and more per node on
/// bigger pages. A walk that needs more fetches than a quarter of the page's
/// nodes to reach the limit gives up for the full read: a 1,000-row table
/// (9,008 nodes, 3,014 fetches; full 790 ms, lazy 969 ms) reads in full, a
/// 2,000-row one (18,008 nodes; full 1,849, lazy 1,318) lazily, and so does
/// one of 4,000 rows (full 5,233, lazy 1,969).
const LAZY_CALLS_PER_NODE: f64 = 0.25;

/// A page of more DOM nodes than this is read from the DOM snapshot
/// (see `domax`), not Chrome's accessibility tree, which costs about a
/// tenth of a millisecond per node read in full and three times that read
/// lazily: a 2,000-row table (18,000 nodes) took 2.1 s for the tree and
/// 0.19 s for the snapshot; a 1,500-element page 166-201 ms against 29-40.
/// The snapshot tree is the same text on 43 of the 45 fixture pages (not:
/// Chrome's JSON viewer, whose controls the snapshot doesn't hold, and a
/// canvas role since mapped). A page of this many nodes or fewer is read
/// from the snapshot too, unless the snapshot holds what it prints
/// otherwise (`Snap::reads_unlike_chrome`): then from Chrome's tree, as
/// before. The snapshot is the faster read there as well: a 400-node
/// article 6.0 ms an `ax` against 25.1 (Chrome's answer turned into JSON
/// values cost more than the snapshot's whole tree), a 6-element page 1.7
/// against 2.6.
const DOM_TREE_NODES: u64 = 800;

/// Past this many DOM nodes a tree read arms the change journal (see
/// [`JOURNAL_ARM`]): reading again costs tens of milliseconds there, and
/// keeping the journal a few. Below it, a read is about as cheap.
const JOURNAL_NODES: u64 = 2500;

/// What capturing a DOM node costs at most, for judging whether a read
/// ahead ends before the client's next command (see [`Page::pre_read`]):
/// a 10,000-row page's 80,000 nodes took 350-660 ms, Chrome 153, 4 cores.
const PRE_READ_NODE_US: u64 = 8;

/// How long `close_target` waits for the page to go after `Page.close`.
const CLOSE_WAIT: Duration = Duration::from_millis(1500);

/// AX roles an agent can act on; always kept by the flat JSON view.
const AX_INTERACTIVE: &[&str] = ax::INTERACTIVE;

/// AX roles that carry no information of their own in the flat view.
const AX_STRUCTURAL: &[&str] = &["generic", "none", "presentation", "InlineTextBox", "LineBreak"];

/// The older flat JSON snapshot (`ax --format json`).
fn flat_ax(nodes: &[Value], all: bool) -> Value {
    let live = nodes.iter().filter(|n| !n.get("ignored").and_then(Value::as_bool).unwrap_or(false));
    if all {
        return Value::Array(
            live.map(|n| {
                json!({
                    "id": n.get("nodeId").and_then(Value::as_str).unwrap_or(""),
                    "role": ax_str(n, "role"),
                    "name": ax_str(n, "name"),
                    "backendNodeId": n.get("backendDOMNodeId").and_then(Value::as_u64).unwrap_or(0),
                })
            })
            .collect(),
        );
    }
    let names: std::collections::HashMap<&str, &str> =
        nodes.iter().filter_map(|n| Some((n.get("nodeId")?.as_str()?, ax_str(n, "name")))).collect();
    Value::Array(
        live.filter_map(|n| {
            let role = ax_str(n, "role");
            let name = ax_str(n, "name");
            let node_ref = n.get("backendDOMNodeId").and_then(Value::as_u64)?;
            if !AX_INTERACTIVE.contains(&role) {
                if name.is_empty() || AX_STRUCTURAL.contains(&role) {
                    return None;
                }
                let parent_name =
                    n.get("parentId").and_then(Value::as_str).and_then(|p| names.get(p).copied()).unwrap_or("");
                if role == "StaticText" && name == parent_name {
                    return None;
                }
            }
            let mut out = json!({ "ref": node_ref, "role": role, "name": name });
            let value = ax_str(n, "value");
            if !value.is_empty() {
                out["value"] = json!(value);
            }
            if role == "link" {
                if let Some(Value::String(url)) = ax::prop(n, "url") {
                    if !url.is_empty() && !url.starts_with("javascript:") {
                        out["url"] = json!(url);
                    }
                }
            }
            Some(out)
        })
        .collect(),
    )
}

#[cfg(test)]
mod tests {
    /// Phase times of a read from a captured snapshot (`NAVIGERA_SNAP_FILE`,
    /// a `DOMSnapshot.captureSnapshot` answer saved as JSON).
    #[test]
    #[ignore]
    fn read_phases_of_a_saved_snapshot() {
        use super::*;
        let path = std::env::var("NAVIGERA_SNAP_FILE").expect("NAVIGERA_SNAP_FILE");
        let raw = std::fs::read_to_string(path).unwrap();
        let value: Value = serde_json::from_str(&raw).unwrap();
        let reps: usize = std::env::var("REPS").ok().and_then(|r| r.parse().ok()).unwrap_or(5);
        let time = |label: &str, f: &mut dyn FnMut()| {
            let mut ts: Vec<f64> = (0..reps)
                .map(|_| {
                    let t = std::time::Instant::now();
                    f();
                    t.elapsed().as_secs_f64() * 1000.0
                })
                .collect();
            ts.sort_by(f64::total_cmp);
            eprintln!("{label:14} median {:8.2} ms  min {:8.2}", ts[ts.len() / 2], ts[0]);
        };
        time("parse", &mut || drop(serde_json::from_str::<Value>(&raw).unwrap()));
        time("typed", &mut || drop(Snap::from_json(&raw).unwrap()));
        assert_eq!(
            format!("{:?}", Snap::from_json(&raw).unwrap()),
            format!("{:?}", Snap::from_value(&value).unwrap()),
            "typed read differs"
        );
        let snap = Snap::from_value(&value).unwrap();
        time("columns", &mut || drop(Snap::from_value(&value)));
        time("clickables", &mut || drop(clickables_from(&snap)));
        time("build", &mut || drop(domax::build(&snap)));
        let built = domax::build(&snap).unwrap();
        let opts = ax::Options { limit: 2000, ..Default::default() };
        time("render", &mut || drop(ax::render_nodes("page", &built.nodes, &built.frames, &opts)));
        let strings = domax::strings(&snap);
        time("lazy", &mut || {
            let source = domax::Lazy::new(&snap, &strings).unwrap();
            drop(ax::render_source("page", &source, &opts))
        });
        time("lazy index", &mut || drop(domax::Lazy::new(&snap, &strings)));
        let source = domax::Lazy::new(&snap, &strings).unwrap();
        time("lazy walk", &mut || drop(ax::render_source("page", &source, &opts)));
        for limit in [0, 10, 2000] {
            let opts = ax::Options { limit, ..opts.clone() };
            let whole = ax::render_nodes("page", &built.nodes, &built.frames, &opts).text;
            assert!(whole == ax::render_source("page", &source, &opts).text, "lazy differs at limit {limit}");
        }
        let d = &snap.docs[0];
        let text = (0..d.parent.len()).rev().find(|&i| d.ty[i] == 3).unwrap();
        let backend = d.backend[text];
        time("patch", &mut || {
            let node = NewNode {
                parent: usize::MAX,
                ty: 3,
                name: "#text".into(),
                value: Some("x".into()),
                backend,
                ..Default::default()
            };
            drop(snap.clone().patch(vec![Op::Replace { backend, nodes: vec![node] }]).unwrap())
        });
        time("clone", &mut || drop(snap.clone()));
        time("patch rows", &mut || {
            // A row added near the top: a table body's children, one new.
            let d = &snap.docs[0];
            let Some(body) = (0..d.parent.len()).find(|&i| snap.at(d.name[i]) == "TBODY") else { return };
            let mut children: Vec<Child> = (0..d.parent.len())
                .filter(|&k| d.parent[k] == body as i64)
                .map(|k| Child::Keep(d.backend[k]))
                .collect();
            children.insert(
                2.min(children.len()),
                Child::New(vec![NewNode {
                    parent: usize::MAX,
                    ty: 1,
                    name: "TR".into(),
                    backend: -5,
                    ..Default::default()
                }]),
            );
            drop(snap.clone().patch(vec![Op::Children { backend: d.backend[body], children }]).unwrap())
        });
    }

    /// The clickable elements of every snapshot in `NAVIGERA_SNAP_DIR`, one
    /// JSON line per file (sorted), to compare two builds by.
    #[test]
    #[ignore]
    fn clickables_of_saved_snapshots() {
        use super::*;
        let dir = std::env::var("NAVIGERA_SNAP_DIR").expect("NAVIGERA_SNAP_DIR");
        let mut files: Vec<_> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).collect();
        files.sort();
        for f in files {
            let value: Value = serde_json::from_str(&std::fs::read_to_string(&f).unwrap()).unwrap();
            let snap = Snap::from_value(&value).unwrap();
            let c = clickables_from(&snap);
            let mut nodes: Vec<_> = c.nodes.iter().copied().collect();
            nodes.sort();
            let hints: std::collections::BTreeMap<_, _> = c.hints.iter().collect();
            let texts: std::collections::BTreeMap<_, _> = c.texts.iter().collect();
            println!(
                "{} {}",
                f.file_name().unwrap().to_string_lossy(),
                json!({"nodes": nodes, "hints": hints, "texts": texts})
            );
        }
    }

    /// The tree made as it prints is the whole tree's text, on every
    /// snapshot in `NAVIGERA_SNAP_DIR`, at several limits, with and without
    /// full text and every ref.
    #[test]
    #[ignore]
    fn lazy_tree_of_saved_snapshots() {
        use super::*;
        let dir = std::env::var("NAVIGERA_SNAP_DIR").expect("NAVIGERA_SNAP_DIR");
        let mut files: Vec<_> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).collect();
        files.sort();
        let mut checked = 0;
        for f in files {
            let value: Value = serde_json::from_str(&std::fs::read_to_string(&f).unwrap()).unwrap();
            let snap = Snap::from_value(&value).unwrap();
            let built = domax::build(&snap).unwrap();
            let strings = domax::strings(&snap);
            let source = domax::Lazy::new(&snap, &strings).unwrap();
            let clicks = clickables_from(&snap);
            for limit in [0, 1, 7, 50, 2000] {
                for (full_text, all_refs) in [(false, false), (true, false), (false, true)] {
                    let opts = ax::Options { limit, full_text, all_refs, clicks: clicks.clone(), ..Default::default() };
                    let whole = ax::render_nodes("page", &built.nodes, &built.frames, &opts);
                    let lazy = ax::render_source("page", &source, &opts);
                    assert!(whole.text == lazy.text, "{}: lazy differs at limit {limit}", f.display());
                    assert_eq!(whole.refs, lazy.refs, "{}: refs differ at limit {limit}", f.display());
                    checked += 1;
                }
            }
        }
        eprintln!("{checked} renders equal");
    }

    #[test]
    fn http_origin_names_the_site_and_nothing_else() {
        assert_eq!(super::http_origin("https://Shop.Example:8443/a?b#c").as_deref(), Some("https://shop.example:8443"));
        assert_eq!(super::http_origin("http://user@127.0.0.1:8000").as_deref(), Some("http://127.0.0.1:8000"));
        assert_eq!(super::http_origin("about:srcdoc"), None);
        assert_eq!(super::http_origin("data:text/html,x"), None);
        assert_eq!(super::http_origin("file:///tmp/x.html"), None);
    }

    use super::*;

    #[test]
    fn a_navigation_error_says_what_it_means_and_keeps_its_code() {
        let e = net_error("net::ERR_NAME_NOT_RESOLVED", "Chrome");
        assert!(e.starts_with("the host name did not resolve;"), "{e}");
        assert!(e.ends_with("(net::ERR_NAME_NOT_RESOLVED)"), "{e}");
        assert!(net_error("net::ERR_CERT_DATE_INVALID", "Chrome").contains("certificate"));
        // Callers that look for the code still find it.
        assert!(net_error("net::ERR_ABORTED", "Chrome").contains("ERR_ABORTED"));
        assert_eq!(
            net_error("net::ERR_SOMETHING_NEW", "Chrome"),
            "the page could not be loaded (net::ERR_SOMETHING_NEW)"
        );
    }

    #[test]
    fn a_refused_navigation_names_the_engine_that_refused() {
        for engine in ["Lightpanda", "Chrome", "Edge", "the browser"] {
            for code in ["net::ERR_UNSAFE_PORT", "net::ERR_HTTP_RESPONSE_CODE_FAILURE", "net::ERR_INVALID_URL"] {
                let e = net_error(code, engine);
                assert!(e.contains(engine), "{code} on {engine}: {e}");
                assert!(e.ends_with(&format!("({code})")), "{e}");
                if engine != "Chrome" {
                    assert!(!e.contains("Chrome"), "{code} on {engine} names Chrome: {e}");
                }
            }
        }
        assert_eq!(
            net_error("net::ERR_UNSAFE_PORT", "Lightpanda"),
            "Lightpanda refuses to open that port, one on its list of unsafe ports (net::ERR_UNSAFE_PORT)"
        );
    }

    #[test]
    fn keys_and_chords_resolve() {
        assert_eq!(key_info("Enter").unwrap().3.as_deref(), Some("\r"));
        assert_eq!(key_info("esc").unwrap().0, "Escape");
        assert_eq!(key_info("a").unwrap(), ("a".into(), "KeyA".into(), 65, Some("a".into())));
        assert_eq!(key_info("F5").unwrap().2, 116);
        assert!(key_info("Bogus").is_none());
        assert_eq!(modifier_bit("Ctrl"), Some(2));
    }

    #[test]
    fn exception_messages_drop_stack_frames() {
        let details = json!({"text": "Uncaught", "exception": {"description": "Error: click: no element\n    at foo (x.js:1:1)\n    at bar"}});
        assert_eq!(exception_message(&details), "click: no element");
        // Other classes say something: they stay.
        let details = json!({"exception": {"description": "TypeError: x is undefined\n    at y"}});
        assert_eq!(exception_message(&details), "TypeError: x is undefined");
    }

    /// One node as Chrome serializes it deep.
    fn deep(name: &str, id: i64, shadow: Value) -> Value {
        json!({ "type": "node", "value": { "nodeType": 1, "localName": name, "backendNodeId": id, "shadowRoot": shadow } })
    }

    fn answer(nodes: Vec<Value>) -> Value {
        json!({ "result": { "type": "object", "deepSerializedValue": { "type": "array", "value": nodes } } })
    }

    fn ids(answer: &Value) -> std::result::Result<Vec<i64>, &'static str> {
        Ok(delta_given(answer)?.iter().map(|g| g.id).collect())
    }

    /// Nodes as the browser gives them, with these ids, for the facts read:
    /// each what its fact says, the ones past the facts (or a `Null` one, a
    /// parent whose children are listed) with the id alone.
    fn given(facts: &[Value], ids: &[i64]) -> Vec<Value> {
        let mut root = 0;
        let node = |(i, &id): (usize, &i64)| {
            let Some(f) = facts.get(i).filter(|f| !f.is_null()) else { return json!({ "backendNodeId": id }) };
            if f["p"] == -1 {
                root = i;
            }
            let kids = facts[i..].iter().skip(1).take_while(|k| !k.is_null() && k["p"] != -1);
            let kids = kids.filter(|k| k["p"] == (i - root) as i64).count();
            let mut node = json!({ "nodeType": f["t"], "childNodeCount": kids, "backendNodeId": id });
            if f["t"] == 1 {
                node["localName"] = json!(f["n"].as_str().map(str::to_lowercase));
                node["attributes"] = json!({});
            }
            node
        };
        ids.iter().enumerate().map(node).collect()
    }

    fn with_ids(nodes: &[Value]) -> Vec<Given<'_>> {
        nodes.iter().map(|node| Given { id: node["backendNodeId"].as_i64().unwrap(), node }).collect()
    }

    #[test]
    fn a_delta_reads_node_ids_come_in_its_order() {
        let text = json!({ "type": "node", "value": { "nodeType": 3, "nodeValue": "x", "backendNodeId": 7 } });
        let a = answer(vec![deep("p", 12, Value::Null), text, deep("b", 3, Value::Null)]);
        assert_eq!(ids(&a), Ok(vec![12, 7, 3]));
        assert_eq!(ids(&answer(vec![])), Ok(vec![]));
    }

    #[test]
    fn a_delta_read_with_a_node_it_cannot_name_fails() {
        let closed = || json!({ "type": "node", "value": { "nodeType": 11, "mode": "closed" } });
        // A closed root the page attached; the browser's own in a field is
        // listed closed too, and is no reason to stop.
        assert_eq!(ids(&answer(vec![deep("div", 1, closed())])), Err("a shadow root"));
        assert_eq!(ids(&answer(vec![deep("my-card", 1, closed())])), Err("a shadow root"));
        assert_eq!(ids(&answer(vec![deep("input", 1, closed()), deep("video", 2, closed())])), Ok(vec![1, 2]));
        // A second mention of a node, and a list that is no list.
        let again = json!({ "type": "node", "weakLocalObjectReference": 1 });
        assert_eq!(ids(&answer(vec![deep("p", 1, Value::Null), again])), Err("a node without an id"));
        assert_eq!(ids(&json!({ "result": { "type": "undefined" } })), Err("no node ids"));
    }

    const NO_BOX: [&str; 6] = ["", "", "", "", "", ""];

    #[test]
    fn facts_keep_their_parents_where_pseudo_elements_come_between() {
        let facts = [
            json!({ "t": 1, "n": "P", "p": -1, "l": true, "s": ["block", "", "", "", "", ""], "b": [1, 2, 3, 4],
                    "ps": [{ "pt": "before", "s": NO_BOX, "lt": "-> " }] }),
            json!({ "t": 1, "n": "B", "p": 0 }),
            json!({ "t": 3, "n": "#text", "p": 1, "v": "x", "l": true, "lt": "X", "s": NO_BOX }),
            json!({ "t": 1, "n": "INPUT", "p": 0, "iv": "v", "ck": 1, "c": true }),
        ];
        let shown: FxMap<i64, Value> = [(
            10,
            json!({ "pseudoElements": [{ "pseudoType": "before", "nodeName": "::before", "backendNodeId": 99 }] }),
        )]
        .into_iter()
        .collect();
        let mut nodes = given(&facts, &[10, 11, 12, 13]);
        nodes[0]["attributes"] = json!({ "id": "a", "class": "" });
        let ids = with_ids(&nodes);
        // Listened: the bold element, and a text node's id, which no
        // listener makes clickable.
        let out = read_facts(&facts, &ids, &shown, &|b| b == 11 || b == 12).unwrap();
        let seen: Vec<(i64, usize, &str)> = out.iter().map(|n| (n.backend, n.parent, n.name.as_str())).collect();
        assert_eq!(
            seen,
            [(10, usize::MAX, "P"), (99, 0, "::before"), (11, 0, "B"), (12, 2, "#text"), (13, 0, "INPUT")]
        );
        assert_eq!(out[0].attrs, [("class".to_string(), String::new()), ("id".to_string(), "a".to_string())]);
        assert_eq!(out[1].pseudo.as_deref(), Some("before"));
        assert_eq!(out[3].value.as_deref(), Some("x"));
        assert_eq!(out[3].layout.as_ref().unwrap().text.as_deref(), Some("X"));
        assert_eq!(out.iter().map(|n| n.clickable).collect::<Vec<_>>(), [false, false, true, false, true]);
        assert!(out[4].checked && out[4].input_value.as_deref() == Some("v"));
        // Pseudo-elements the page showed and the browser does not name.
        assert_eq!(read_facts(&facts, &ids, &FxMap::default(), &|_| false).unwrap_err(), "pseudo-elements");
        let one = json!({ "pseudoType": "before", "nodeName": "::before", "backendNodeId": 99 });
        let two: FxMap<i64, Value> = [(10, json!({ "pseudoElements": [one, one] }))].into_iter().collect();
        assert_eq!(read_facts(&facts, &ids, &two, &|_| false).unwrap_err(), "pseudo-elements");
        // A parent that comes later, or none where one is needed.
        for p in [1, 2, -1, -2] {
            let mut wrong = facts.to_vec();
            wrong[1]["p"] = json!(p);
            assert_eq!(read_facts(&wrong, &ids, &shown, &|_| false).unwrap_err(), "facts out of order", "{p}");
        }
    }

    #[test]
    fn facts_that_are_not_of_the_browsers_node_fail() {
        let facts = [json!({ "t": 1, "n": "FORM", "p": -1 }), json!({ "t": 1, "n": "svg:use", "p": 0 })];
        let nodes = given(&facts, &[1, 2]);
        let read =
            |nodes: &[Value]| read_facts(&facts, &with_ids(nodes), &FxMap::default(), &|_| false).map(|n| n.len());
        let with = |i: usize, key: &str, v: Value| {
            let mut nodes = nodes.clone();
            nodes[i][key] = v;
            read(&nodes)
        };
        assert_eq!(read(&nodes), Ok(2));
        // A prefix is not in the local name.
        assert_eq!(with(1, "localName", json!("use")), Ok(2));
        let moved = Err("the page moved under the read");
        assert_eq!(with(0, "nodeType", json!(3)), moved);
        // A page's own `childNodes` (a field of that name in a form) hides
        // one, or shows one too many.
        assert_eq!(with(0, "childNodeCount", json!(2)), moved);
        assert_eq!(with(1, "childNodeCount", json!(1)), moved);
        assert_eq!(with(0, "childNodeCount", Value::Null), moved);
        assert_eq!(with(0, "localName", json!("div")), moved);
        assert_eq!(with(0, "localName", json!("a-longer-name")), moved);
        assert_eq!(with(0, "attributes", json!({ "id": 1 })), Err("attributes"));
    }

    /// html 2 > body 3 > [div 4 > "x" 5, " " 6, p 7 > "y" 8, b 9].
    fn small() -> Snap {
        let snap = json!({
            "strings": ["#document", "HTML", "BODY", "DIV", "#text", "x", "P", "y", " ", "B"],
            "documents": [{
                "documentURL": -1, "baseURL": -1, "title": -1,
                "nodes": {
                    "parentIndex": [-1, 0, 1, 2, 3, 2, 2, 6, 2],
                    "nodeType": [9, 1, 1, 1, 3, 3, 1, 3, 1],
                    "nodeName": [0, 1, 2, 3, 4, 4, 6, 4, 9],
                    "nodeValue": [-1, -1, -1, -1, 5, 8, -1, 7, -1],
                    "backendNodeId": [1, 2, 3, 4, 5, 6, 7, 8, 9],
                    "attributes": [[], [], [], [], [], [], [], [], []]
                },
                "layout": { "nodeIndex": [], "styles": [], "text": [], "bounds": [] }
            }]
        });
        Snap::from_value(&snap).unwrap()
    }

    /// Ops as `r5[5]` (replaced, the nodes read) and `c3[4 +20,21 7]` (the
    /// children now: kept, and new with the nodes read).
    fn ops_text(js: Value, ids: &[i64]) -> std::result::Result<String, &'static str> {
        let snap = small();
        let js = js.as_array().unwrap();
        let mut facts = Vec::new();
        for op in js {
            let read = |v: &Value| v["f"].as_array().cloned().unwrap_or_default();
            facts.extend(read(op));
            if let Some(ch) = op["ch"].as_array() {
                facts.push(Value::Null);
                facts.extend(ch.iter().flat_map(read));
            }
        }
        let nodes = given(&facts, ids);
        let ops = delta_ops(js, &with_ids(&nodes), &FxMap::default(), &snap.docs[0], &|_| false)?;
        let read = |nodes: &[NewNode]| nodes.iter().map(|n| n.backend.to_string()).collect::<Vec<_>>().join(",");
        let ops: Vec<String> = ops
            .iter()
            .map(|op| match op {
                Op::Replace { backend, nodes } => format!("r{backend}[{}]", read(nodes)),
                Op::Children { backend, children } => {
                    let children: Vec<String> = children
                        .iter()
                        .map(|c| match c {
                            Child::Keep(b) => b.to_string(),
                            Child::New(nodes) => format!("+{}", read(nodes)),
                        })
                        .collect();
                    format!("c{backend}[{}]", children.join(" "))
                }
                Op::Clickable { backend, on } => format!("l{backend}{on}"),
            })
            .collect();
        Ok(ops.join(" "))
    }

    #[test]
    fn delta_ops_take_their_nodes_in_turn() {
        let text = |p: i64| json!({ "t": 3, "n": "#text", "p": p, "v": "z" });
        let el = json!({ "t": 1, "n": "I", "p": -1 });
        // Two nodes read again, then the body's children: the div kept, a
        // new element with its text, the whitespace read again in place,
        // the last two kept.
        let js = json!([
            { "k": "r", "f": [text(-1)] },
            { "k": "r", "f": [text(-1)] },
            { "k": "c", "ch": [1, { "f": [el, text(0)] }, { "f": [text(-1)], "own": 1 }, 2] },
        ]);
        assert_eq!(ops_text(js, &[5, 8, 3, 20, 21, 6]).unwrap(), "r5[5] r8[8] c3[4 +20,21 +6 7 9]");
        // The whitespace and the p taken away: the first named after the
        // ops' own nodes, the second (its place given) read elsewhere too.
        let js = json!([{ "k": "c", "ch": [2, { "f": [text(-1)] }], "gone": [2, 3] }]);
        assert_eq!(ops_text(js, &[3, 20, 6, 7]).unwrap(), "c3[4 9 +20]");
        // Every child taken away.
        let js = json!([{ "k": "c", "ch": [], "gone": [1, 2, 3, 4] }]);
        assert_eq!(ops_text(js, &[3, 4, 6, 7, 9]).unwrap(), "c3[]");
    }

    #[test]
    fn delta_ops_that_do_not_fit_the_snapshot_fail() {
        let text = json!({ "t": 3, "n": "#text", "p": -1, "v": "z" });
        let c = |ch: Value| json!([{ "k": "c", "ch": ch }]);
        // More kept than there are, fewer, and none where some are left.
        for ch in [json!([5]), json!([3]), json!([])] {
            assert_eq!(ops_text(c(ch.clone()), &[3]), Err("children moved"), "{ch}");
        }
        assert_eq!(ops_text(c(json!([4])), &[3]).unwrap(), "c3[4 6 7 9]");
        // Whitespace read again, but not where the read had it.
        let own = json!([1, { "f": [text], "own": 1 }, 2]);
        assert_eq!(ops_text(c(own.clone()), &[3, 6]).unwrap(), "c3[4 +6 7 9]");
        assert_eq!(ops_text(c(own), &[3, 7]), Err("children moved"));
        // Taken away by a place the list does not have.
        assert_eq!(ops_text(json!([{ "k": "c", "ch": [4], "gone": [9] }]), &[3]), Err("a node without an id"));
        // A parent the snapshot lacks; nodes the list ran out of.
        assert_eq!(ops_text(c(json!([1])), &[77]), Err("parent not in the snapshot"));
        assert_eq!(ops_text(c(json!([4])), &[]), Err("fewer nodes than facts"));
        assert_eq!(ops_text(json!([{ "k": "r", "f": [text, text] }]), &[5]), Err("fewer nodes than facts"));
        assert_eq!(ops_text(json!([{ "k": "r", "f": [] }]), &[5]), Err("facts"));
        assert_eq!(ops_text(json!([{ "k": "x" }]), &[5]), Err("op"));
    }

    #[test]
    fn a_wait_does_not_count_the_time_nothing_moved() {
        let started = Instant::now();
        let at = |ms| started + Duration::from_millis(ms);
        let still = StoodStill::default();
        let look = |from, to| still.looked(at(from), at(to));
        let since = |ms, least| still.since(at(ms), least).as_millis();
        for (from, to) in [(0, 5), (5, 16), (16, 36)] {
            look(from, to);
        }
        assert_eq!(since(0, StoodStill::LOOK), 0);
        // It stood still from 36 to 336, then each look took 50 ms.
        for (from, to) in [(36, 336), (336, 386), (386, 436)] {
            look(from, to);
        }
        assert_eq!(
            [0, 36, 56, 236, 336, 420, 436].map(|ms| since(ms, StoodStill::LOOK)),
            [340, 340, 340, 160, 60, 16, 0]
        );
        // A page that is busy for 50 ms at a time doesn't stand still.
        assert_eq!([0, 236, 336].map(|ms| since(ms, StoodStill::LONG)), [280, 100, 0]);
        // One that is never free doesn't hold a wait for good.
        (0..100).for_each(|i| look(1000 + i * 300, 1300 + i * 300));
        assert_eq!(since(0, StoodStill::LONG), 1000);
    }

    /// On a machine that stands still, one look after it is not the end: the
    /// page's timers that were due meanwhile get their turn.
    #[test]
    fn a_page_is_not_quiet_for_the_time_nobody_looked() {
        let pressed = Instant::now();
        let at = |ms| pressed + Duration::from_millis(ms);
        let looks = |from: u64, times: &[u64]| {
            let mut quiet = Quiet::since(pressed, at(from));
            times.iter().position(|ms| quiet.look(at(*ms)) >= WIRING_QUIET).map(|n| times[n])
        };
        let every = |from: u64| (1..40).map(|n| from + n * 27).collect::<Vec<_>>();
        assert_eq!(looks(265, &every(265)), Some(508));
        // It stood still from 292 to 700, or while the effect was looked for.
        assert_eq!(looks(265, &[&[292], &every(700)[..]].concat()), Some(835));
        assert_eq!(looks(700, &every(700)), Some(916));
    }
}
