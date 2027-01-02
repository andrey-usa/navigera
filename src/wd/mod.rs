//! WebDriver engines: Firefox over WebDriver BiDi, Safari over classic
//! WebDriver (`safaridriver`), and any W3C WebDriver server (`--webdriver`).
//!
//! Chrome keeps its own engine (CDP, [`crate::cdp`]). These engines drive
//! the page through what both WebDriver protocols share: run a function in
//! the page, send input actions, navigate, take a screenshot, cookies and
//! tabs. They read the page in page JavaScript: the snapshot comes back as
//! the columns of Chrome's DOM snapshot ([`SNAPSHOT`]), so the same tree
//! builder and printer make `ax`'s text on every engine. Locators, `fill`
//! and `select` run the same page functions Chrome's engine runs. An op
//! only CDP can do says which engine to use instead.

pub mod bidi;
pub mod classic;
pub mod screencast;

use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};

use crate::cdp::own_time::OWN;
use crate::cdp::{Route, Target};
use crate::protocol::{Command, Outcome, SessionConfig};

/// `--engine` names served here.
pub const ENGINES: &[&str] = &["firefox", "safari", "safari-preview", "webdriver"];

/// Whether `config` asks for one of these engines.
pub fn wanted(config: &SessionConfig) -> bool {
    config.webdriver.is_some() || ENGINES.contains(&config.engine.as_str())
}

/// The engine `config` names, as `status` and a session's engine check say it.
pub fn engine_name(config: &SessionConfig) -> &'static str {
    if config.webdriver.is_some() {
        return "webdriver";
    }
    match config.engine.as_str() {
        "firefox" => "firefox",
        "safari" | "safari-preview" => "safari",
        _ => "webdriver",
    }
}

/// How often an idle session reads what the browser sent meanwhile.
const IDLE_TICK: Duration = Duration::from_millis(250);

/// The page read as Chrome's DOM snapshot columns (see `snapshot.js`).
const SNAPSHOT: &str = include_str!("snapshot.js");

/// The most nodes one snapshot reads: a page past it is read in part, and
/// says so.
const SNAPSHOT_MAX_NODES: u64 = 400_000;

/// `function` kept in the page once it has run there, per document, and
/// called again from there: the text still comes with each call, but the
/// page does not make a new function of it, whose first run is a cold one.
/// The snapshot's walk in Firefox: 13 ms on a new function, 5 ms on the
/// kept one (3,040 nodes; Chrome 10.5 and 7.2). The key carries a hash of
/// the text, so a navigera with other text keeps its own. Only for text
/// that is the same on every call, or the page would keep one per call.
fn kept(function: &str) -> String {
    // FNV-1a: a name, not a guard (the page can reach the property anyway,
    // as it can every built-in a read uses).
    let hash = function.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3));
    format!(
        "(...a) => {{ const k = Symbol.for('navigera.kept.{hash:016x}'); let f = window[k]; \
         if (typeof f !== 'function') {{ f = ({function}); \
           try {{ Object.defineProperty(window, k, {{ value: f }}); }} catch (_) {{}} }} \
         return f(...a); }}"
    )
}

/// The console entries a session keeps between `console --clear`s.
const CONSOLE_KEPT: usize = 1000;

/// Records the elements a page gives click-like listeners, for the
/// snapshot's clickable column. A preload script where the protocol has
/// them (BiDi); classic WebDriver installs it after each navigation, so it
/// misses listeners a page added while it loaded.
pub const LISTEN: &str = r#"() => {
    const K = Symbol.for('navigera.listen');
    if (window[K]) return;
    const seen = new WeakSet();
    Object.defineProperty(window, K, { value: seen, enumerable: false });
    const kinds = new Set(['click', 'mousedown', 'mouseup', 'pointerdown', 'pointerup', 'touchstart', 'touchend']);
    const add = EventTarget.prototype.addEventListener;
    EventTarget.prototype.addEventListener = function (type, fn, opts) {
        if (kinds.has(type) && this && this.nodeType === 1) seen.add(this);
        return add.call(this, type, fn, opts);
    };
}"#;

/// Console entries a page logs, kept in the page for an engine with no log
/// events (classic WebDriver): the newest 500.
pub const CONSOLE_HOOK: &str = r#"() => {
    const K = Symbol.for('navigera.console');
    if (window[K]) return;
    const out = [];
    Object.defineProperty(window, K, { value: out, enumerable: false });
    const keep = (level, args) => {
        let text;
        try { text = args.map((a) => typeof a === 'string' ? a : JSON.stringify(a)).join(' '); } catch (_) { text = args.join(' '); }
        out.push({ level, text, url: location.href, ts: Date.now() });
        if (out.length > 500) out.shift();
    };
    for (const level of ['log', 'info', 'warn', 'error', 'debug']) {
        const orig = console[level];
        console[level] = function (...args) { keep(level === 'warn' ? 'warning' : level, args); return orig.apply(this, args); };
    }
    window.addEventListener('error', (e) => keep('error', [String(e.message || e)]));
    window.addEventListener('unhandledrejection', (e) => keep('error', ['Uncaught (in promise) ' + String(e.reason && e.reason.message || e.reason)]));
}"#;

/// Dialogs answered in the page, for an engine with no dialog events
/// (classic WebDriver): `alert`, `confirm` and `prompt` record what they
/// asked and answer by the session's policy, as BiDi's dialog handling does.
/// Called again, it only changes the policy.
pub const DIALOG_HOOK: &str = r#"(accept, promptText) => {
    const K = Symbol.for('navigera.dialogs');
    const state = window[K] || { seen: [] };
    state.accept = accept; state.promptText = promptText;
    if (window[K]) return;
    Object.defineProperty(window, K, { value: state, enumerable: false });
    const answer = (type, message, def) => {
        state.seen.push({ type, message: String(message === undefined ? '' : message), accepted: type === 'alert' || state.accept });
        if (state.seen.length > 100) state.seen.shift();
        if (type === 'alert') return undefined;
        if (!state.accept) return type === 'prompt' ? null : false;
        return type === 'prompt' ? (state.promptText != null ? state.promptText : (def === undefined ? '' : String(def))) : true;
    };
    window.alert = function (m) { return answer('alert', m); };
    window.confirm = function (m) { return answer('confirm', m); };
    window.prompt = function (m, d) { return answer('prompt', m, d); };
}"#;

/// The element a ref names: the node the snapshot gave that id, found by
/// walking what the snapshot walks (the page, open shadow roots,
/// same-origin frames), so only an op by ref pays for the lookup, not
/// every read. The last few found are kept (weakly) for the next op on
/// the same ref.
const REF_EL: &str = r#"function (id, what) {
    const T = window[Symbol.for('navigera.ids')];
    let el = null;
    if (T) {
        const hit = T.found && T.found.get(id);
        const kept = hit && hit.deref();
        if (kept && kept.isConnected && T.byNode.get(kept) === id) el = kept;
        const docs = [document];
        while (!el && docs.length) {
            const stack = [docs.pop()];
            while (stack.length) {
                const n = stack.pop();
                if (T.byNode.get(n) === id) { el = n; break; }
                if (n.nodeType === 1) {
                    const tag = n.tagName;
                    if (tag === 'IFRAME' || tag === 'FRAME') {
                        let cd = null;
                        try { cd = n.contentDocument; } catch (_) {}
                        if (cd) docs.push(cd);
                    }
                    if (n.shadowRoot) stack.push(n.shadowRoot);
                }
                for (let c = n.lastChild; c; c = c.previousSibling) stack.push(c);
            }
        }
        if (el && el !== kept) {
            if (!T.found || T.found.size >= 64) T.found = new Map();
            T.found.set(id, new WeakRef(el));
        }
    }
    if (!el) throw new Error(what + ': ref ' + id + ' is not on the page any more; run `ax` again for fresh refs');
    return el.nodeType === 1 ? el : el.parentElement;
}"#;

/// Where a click lands: the element scrolled into view, its middle in the
/// top window's viewport (frames' offsets added).
const POINT_EL: &str = r#"function (el, force) {
    const box = () => el.getBoundingClientRect();
    let r = box();
    const vw = window.innerWidth, vh = window.innerHeight;
    if (r.top < 0 || r.left < 0 || r.bottom > vh || r.right > vw || el.ownerDocument !== document) {
        el.scrollIntoView({ block: 'center', inline: 'center', behavior: 'instant' });
        r = box();
    }
    if (!force) {
        if (!(r.width > 0 && r.height > 0)) throw new Error('the element has no size on the page (hidden or not laid out); `ax` shows what is there');
        if (el.disabled) throw new Error('the element is disabled');
    }
    let x = r.left + r.width / 2, y = r.top + r.height / 2;
    for (let w = el.ownerDocument.defaultView; w && w.frameElement; w = w.parent) {
        const f = w.frameElement.getBoundingClientRect();
        x += f.left + w.frameElement.clientLeft;
        y += f.top + w.frameElement.clientTop;
    }
    return { x: Math.max(0, Math.round(x)), y: Math.max(0, Math.round(y)) };
}"#;

/// Before a click: watch what the page makes of it, so the click waits
/// for a navigation only when one was planned (as Chrome's engine does,
/// `armNav` there). A link's or a submit button's click loads a new
/// document unless the page cancels it (a router's link, a form a script
/// sends itself, a form that fails validation); anything else navigates
/// only by script, which the Navigation API reports as it happens.
const ARM_NAV: &str = crate::page_js!(concat!(
    r#"function (el, key) {
    const K = Symbol.for('navigera.nav');
    if (window[K]) window[K].off();
    if (key) {
        // Enter goes to the focused element, through shadow roots and
        // frames.
        el = document.activeElement;
        for (;;) {
            if (el && el.shadowRoot && el.shadowRoot.activeElement) { el = el.shadowRoot.activeElement; continue; }
            if (el && (el.localName === 'iframe' || el.localName === 'frame')) {
                let d = null; try { d = el.contentDocument; } catch (_) {}
                if (!d || !d.activeElement) return true;
                el = d.activeElement; continue;
            }
            break;
        }
        if (!el || el.nodeType !== 1) return false;
    }
    const w = el.ownerDocument.defaultView;
    // Only a navigation of the tab's own document is waited for.
    const here = (target) => {
        const t = (target || '').toLowerCase();
        if (t === '_top' || t === '_parent') return true;
        if (t && t !== '_self') return false;
        return w === w.top;
    };
    const a = el.closest('a[href], area[href]');
    // A press submits through a submit button; Enter, from any field of
    // the form.
    const c = a ? null : key ? (el.form ? el : null) : el.closest('button, input');
    const form = c && c.form && (key || c.type === 'submit' || c.type === 'image') ? c.form : null;
    // `may`: the click loads a document here; `opens`: in another tab,
    // which the browser takes a moment to list.
    let may = false, opens = false;
    if (a) {
        const h = a.getAttribute('href') || '';
        const loads = !(h.startsWith('#') || h.startsWith('javascript:') || a.hasAttribute('download'));
        may = loads && here(a.getAttribute('target'));
        opens = loads && !may;
    } else if (form) {
        may = here(c.getAttribute('formtarget') || form.getAttribute('target'));
        opens = !may;
    }
    const n = { click: null, submit: null, invalid: false, planned: false, opened: false, offs: [], bad: [], badN: 0 };
    const on = (v, t, f) => { v.addEventListener(t, f, true); n.offs.push(() => v.removeEventListener(t, f, true)); };
    on(w, 'click', (e) => { if (!n.click && e.isTrusted) n.click = e; });
    on(w, 'submit', (e) => { if (!n.submit) n.submit = e; });
"#,
    crate::cdp::page::invalid_listener_js!(),
    r#"
    // A link to a fragment of this document, or a handler that sets
    // `location.hash`: the URL changes with the action, and the page learns
    // of it from `hashchange`, a task of its own after it, where a
    // hash-routed page renders its view. The verdict waits for that
    // (`n.hashed`), as a click on Chrome does. Told by the Navigation API's
    // `hashChange`, or where there is none by a URL that changed in its
    // fragment only; a URL a script pushed gets no `hashchange`.
    const from = w.location.href;
    const hash = { want: false, seen: false, end: null };
    // Not a capturing listener: it runs after the page's own on the window.
    const onHash = () => { hash.seen = true; if (hash.end) hash.end(); };
    w.addEventListener('hashchange', onHash);
    n.offs.push(() => w.removeEventListener('hashchange', onHash));
    // A handler that navigates by script (`location`, `form.submit()`),
    // this window or the tab's.
    let told = 0;
    for (const v of w === window ? [w] : [w, window]) {
        const api = v.navigation;
        if (api && api.addEventListener) {
            told++;
            on(api, 'navigate', (e) => {
                if (!(e.destination && e.destination.sameDocument)) n.planned = true;
                else if (v === w && e.hashChange) hash.want = true;
            });
        }
    }
    const navApi = !!(w.navigation && w.navigation.addEventListener);
    n.hashed = (ms) => new Promise((res) => {
        try {
            if (!navApi) {
                const at = w.location.href;
                hash.want = at !== from && at.split('#')[0] === from.split('#')[0];
            }
        } catch (_) {}
        if (!hash.want || hash.seen) { res(true); return; }
        const t = setTimeout(() => res(false), ms);
        hash.end = () => { clearTimeout(t); res(true); };
    });
    const F = w.HTMLFormElement && w.HTMLFormElement.prototype, submit = F && F.submit;
    if (typeof submit === 'function') {
        // Put back only while ours is there: a method the page put in
        // meanwhile stays.
        const mine = function () { n.planned = true; return submit.apply(this, arguments); };
        F.submit = mine;
        n.offs.push(() => { if (F.submit === mine) F.submit = submit; });
    }
    const open = w.open;
    if (typeof open === 'function') {
        const mine = function () { n.opened = true; return open.apply(this, arguments); };
        w.open = mine;
        n.offs.push(() => { if (w.open === mine) w.open = open; });
    }
    n.off = () => { for (const off of n.offs.splice(0)) off(); };
    // Never left behind, whatever happens to the click.
    setTimeout(n.off, 10000);
    // true: a navigation is on its way; false: none is; null: can't be
    // told (a listener ahead of these hid the click, the browser has no
    // Navigation API to report a script's navigation, or the click opens
    // a tab).
    n.verdict = () => {
        n.off();
        if (n.planned) return true;
        if (key) {
            if (n.opened || opens) return null;
            if (n.submit) return !n.submit.defaultPrevented;
            if (n.invalid) return false;
            if (a && may) return n.click ? !n.click.defaultPrevented : null;
            return told ? false : null;
        }
        if (!n.click) return null;
        if (n.opened || (opens && !n.click.defaultPrevented)) return null;
        if (may) {
            if (n.click.defaultPrevented) return false;
            if (a) return true;
            if (n.submit) return !n.submit.defaultPrevented;
            return n.invalid ? false : null;
        }
        return told ? false : null;
    };
    Object.defineProperty(window, K, { value: n, configurable: true, enumerable: false, writable: true });
    // For Enter: whether it can load a document from here at all.
    return !!(el.form || el.closest('a[href], button, [role=button], [role=link]'));
}"#
));

/// After the click: the verdict of [`ARM_NAV`], and the page's URL and
/// title (the page's state when no navigation follows), read once the
/// `hashchange` of a fragment navigation has run, up to 250 ms (Chrome's
/// `HASH_WAIT`); then, when no navigation follows and fields failed their
/// checks, `{ fields, more }`.
const NAV_VERDICT: &str = "async () => { const K = Symbol.for('navigera.nav'); const n = window[K]; delete window[K]; \
    if (n && n.hashed) await n.hashed(250); const v = n ? n.verdict() : null; \
    return [v, location.href, document.title, \
        v === false && n.bad.length ? { fields: n.bad, more: n.badN - n.bad.length } : null]; }";

/// The page expression for the element an op kept for the protocol's own
/// element command (`upload`).
pub const PICKED: &str = "window[Symbol.for('navigera.picked')]";

/// Keep a file input for [`PICKED`], after checking it can take `count`
/// files.
const PICK_FILE_INPUT: &str = r#"function (el, count) {
    if (!(el instanceof el.ownerDocument.defaultView.HTMLInputElement) || el.type !== 'file') throw new Error('the element is not an <input type=file> (it is <' + el.localName + '>); if it only opens the file picker, name the field behind it: --selector "input[type=file]" --file <path>');
    if (count > 1 && !el.multiple) throw new Error('the file input takes one file (no `multiple`), got ' + count);
    window[Symbol.for('navigera.picked')] = el;
    return true;
}"#;

/// A point `mouse` aims at: the element scrolled into view, then (dx, dy)
/// from its top-left corner, or its middle, in the top window's viewport.
const MOUSE_POINT_EL: &str = r#"function (el, dx, dy) {
    let r = el.getBoundingClientRect();
    if (r.top < 0 || r.left < 0 || r.bottom > window.innerHeight || r.right > window.innerWidth || el.ownerDocument !== document) {
        el.scrollIntoView({ block: 'center', inline: 'center', behavior: 'instant' });
        r = el.getBoundingClientRect();
    }
    let x = r.left + (dx == null ? r.width / 2 : dx), y = r.top + (dy == null ? r.height / 2 : dy);
    for (let w = el.ownerDocument.defaultView; w && w.frameElement; w = w.parent) {
        const f = w.frameElement.getBoundingClientRect();
        x += f.left + w.frameElement.clientLeft;
        y += f.top + w.frameElement.clientTop;
    }
    return { x: Math.max(0, Math.round(x)), y: Math.max(0, Math.round(y)) };
}"#;

/// The viewport's size.
const VIEWPORT_SIZE: &str = "() => [window.innerWidth, window.innerHeight]";

/// Mouse moves from the press to the target of a `drag`, as on Chrome.
const DRAG_STEPS: i64 = 8;

/// The first moves of a held mouse: past any drag threshold.
const DRAG_START_STEPS: [i64; 5] = [3, 6, 10, 15, 20];

/// One pointer source's actions.
fn pointer(acts: Vec<Value>) -> Value {
    json!([{ "type": "pointer", "id": "mouse", "parameters": { "pointerType": "mouse" }, "actions": acts }])
}

fn move_to(x: i64, y: i64) -> Value {
    json!({ "type": "pointerMove", "x": x, "y": y, "origin": "viewport", "duration": 0 })
}

/// The page's location and title.
const URL_TITLE: &str = "() => [location.href, document.title]";

/// [`URL_TITLE`] and what the document is ([`crate::docstatus::DOC_JS`]).
fn url_title_doc() -> String {
    format!("() => [location.href, document.title, {}]", crate::docstatus::DOC_JS)
}

/// How long an action is watched for a navigation to start.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Watch {
    /// The page said none was planned: only one already seen is waited for.
    No,
    /// The page could not say: a moment.
    Brief,
    /// The page planned one, or its document is already going: as long as
    /// a browser may take to announce it (it can trail the input's answer
    /// by a task or two), ended as soon as it does.
    Planned,
}

/// The longest a planned navigation is waited for to start.
pub const NAV_PLANNED_WATCH: Duration = Duration::from_millis(150);

/// How long a navigation waits: until the document is parsed, until it
/// loaded (the default), or not at all.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Wait {
    None,
    Interactive,
    Complete,
}

/// What a WebDriver protocol does for the ops here.
pub trait Wire: Send {
    /// What `status` says about the browser (its name and version).
    fn describe(&self) -> Value;
    fn navigate(&mut self, url: &str, wait: Wait, timeout: Duration) -> Result<()>;
    /// Run `function` (an async function of `argsJson`, a JSON array as
    /// text) in the page; its answer is JSON text (see [`wrap`]).
    fn call(&mut self, function: &str, args_json: &str, timeout: Duration) -> Result<String>;
    /// [`Wire::call`], and the session's tabs as they are meanwhile: one
    /// round trip for the two where the wire takes commands together.
    fn call_and_tabs(&mut self, function: &str, args_json: &str, timeout: Duration) -> Result<(String, Vec<String>)> {
        let answer = self.call(function, args_json, timeout)?;
        Ok((answer, self.tabs()?))
    }
    /// `eval`: the value of a script, as JSON.
    fn evaluate(&mut self, source: &str, timeout: Duration) -> Result<Value>;
    /// W3C input actions (the same shape in both protocols).
    fn actions(&mut self, actions: Value) -> Result<()>;
    /// Input actions after which a button or a key stays held, for the
    /// calls that follow (`mouse down`, `keydown`).
    fn actions_keep(&mut self, actions: Value) -> Result<()> {
        self.actions(actions)
    }
    /// Give the file input the page keeps under [`PICKED`] these files
    /// (absolute paths on the browser's machine).
    fn set_files(&mut self, files: &[String], timeout: Duration) -> Result<()>;
    /// The viewport's size in CSS pixels and its pixel ratio; `None` is the
    /// browser's own again.
    fn set_viewport(&mut self, size: Option<(u32, u32)>, scale: Option<f64>) -> Result<()>;
    /// `set locale|timezone|media|offline|ua|geo` (and `device`'s user agent):
    /// one WebDriver BiDi
    /// `emulation.*` command (see [`crate::emulate::bidi_plan`]) for the
    /// session's tabs, now and later.
    fn emulate(&mut self, _method: &str, _params: Value) -> Result<()> {
        bail!(
            "classic WebDriver has no emulation; use --engine firefox or chrome (or --bidi with a server that has it)"
        )
    }
    /// `network`: the requests of this session's tabs, oldest first
    /// (`clear`: and forget them).
    fn requests(&mut self, _clear: bool) -> Result<Vec<crate::cdp::logs::Request>> {
        bail!("classic WebDriver does not report network requests; use --engine firefox or chrome (or --bidi with a server that has them)")
    }
    /// The newest logged response of a document at `url` (its status and
    /// headers), from a request log that is already on: never one started
    /// for it (WebDriver BiDi's costs the browser for every request).
    fn logged_document(&mut self, _url: &str) -> Option<(u64, Value)> {
        None
    }
    /// What the `requests` just before it should say with its list: that
    /// the log started then (WebDriver BiDi starts it at the first
    /// `network`), or what the page fetched and the list lacks.
    fn requests_note(&mut self) -> Option<String> {
        None
    }
    /// A logged request's response body: (body, base64-encoded?).
    fn response_body(&mut self, _request: &str) -> Result<(String, bool)> {
        bail!("classic WebDriver keeps no response bodies; use --engine firefox or chrome")
    }
    /// A logged request's body, where its events carried only its size.
    fn request_body(&mut self, _request: &str) -> Result<String> {
        bail!("classic WebDriver keeps no request bodies; use --engine firefox or chrome")
    }
    /// `downloads`: the files this session's pages downloaded, oldest
    /// first (`clear`: and forget them).
    fn downloads(&mut self, _clear: bool) -> Result<Vec<crate::cdp::downloads::Download>> {
        bail!("classic WebDriver does not report downloads; use --engine firefox or chrome (or --bidi with a server that has them)")
    }
    /// `downloads --dir`: where the session's downloads go from now on.
    fn set_downloads_dir(&mut self, _dir: &std::path::Path) -> Result<()> {
        bail!("classic WebDriver cannot choose where downloads go; use --engine firefox or chrome (or --bidi with a server that has it)")
    }
    /// `wait --download`: a finished download whose file name matches
    /// `glob` (empty: any) by `timeout`; a canceled one is an error.
    fn wait_download(&mut self, _glob: &str, _timeout: Duration) -> Result<crate::cdp::downloads::Download> {
        bail!("classic WebDriver does not report downloads; use --engine firefox or chrome (or --bidi with a server that has them)")
    }
    /// A script every new document runs before its own.
    fn add_init_script(&mut self, source: &str) -> Result<()>;
    /// Take the init scripts away again; how many there were.
    fn clear_init_scripts(&mut self) -> Result<usize>;
    /// `route`: answer the requests a rule's glob matches the rule's way,
    /// from now on (a rule with the same glob is replaced).
    fn add_route(&mut self, _route: Route) -> Result<()> {
        bail!("classic WebDriver cannot see a page's requests; use --engine firefox or chrome (or --bidi with a server that has it)")
    }
    /// Remove the rule for `pattern`, or every rule; how many went.
    fn remove_routes(&mut self, _pattern: Option<&str>) -> Result<usize> {
        Ok(0)
    }
    fn routes(&self) -> Vec<Route> {
        Vec::new()
    }
    /// Between commands: take what the browser sent meanwhile (a request
    /// waiting for its rule, a dialog).
    fn idle(&mut self) {}
    /// The session's tab to the front again, after its page opened
    /// another: a tab behind another gets no frames, and a driver waits
    /// seconds for one at every press there.
    fn front(&mut self) {}
    /// `screencast start`: record the tab the session acts on into `dir`
    /// ([`screencast`]); an error says why where it cannot.
    fn screencast_start(&mut self, _dir: &std::path::Path, _quality: Option<&str>, _size: Option<&str>) -> Result<()> {
        bail!(
            "screencast: classic WebDriver cannot look at the page while a command runs; add --bidi where the \
             WebDriver server serves BiDi (chromedriver), or run it with --engine firefox or chrome"
        )
    }
    /// `screencast stop`: what was recorded.
    fn screencast_stop(&mut self) -> Result<Value> {
        bail!("screencast: nothing is recording; `screencast start <dir>` first")
    }
    /// How soon the session should read the connection again between
    /// commands ([`Wire::idle`]), when sooner than its usual tick: a
    /// recording's next look.
    fn tick(&self) -> Option<Duration> {
        None
    }
    /// Wait `wait` (`wait <ms>`, a poll's pause).
    fn pause(&mut self, wait: Duration) {
        std::thread::sleep(wait);
    }
    /// Wait for a navigation an action started, if one did.
    fn settle(&mut self, _timeout: Duration, _watch: Watch) {}
    fn screenshot(&mut self, full_page: bool) -> Result<Vec<u8>>;
    /// The page printed to PDF, by the browser's own print.
    fn pdf(&mut self, landscape: bool, background: bool) -> Result<Vec<u8>>;
    fn history(&mut self, delta: i64) -> Result<()>;
    fn reload(&mut self, timeout: Duration) -> Result<()>;
    fn tabs(&mut self) -> Result<Vec<String>>;
    fn current_tab(&self) -> String;
    fn tab_new(&mut self) -> Result<String>;
    fn tab_select(&mut self, id: &str) -> Result<()>;
    fn tab_close(&mut self, id: &str) -> Result<()>;
    fn cookies(&mut self) -> Result<Vec<Value>>;
    fn set_cookie(&mut self, cookie: Value) -> Result<()>;
    fn clear_cookies(&mut self) -> Result<()>;
    /// Console entries since the last call.
    fn console(&mut self) -> Vec<Value>;
    /// Dialogs answered since the last call.
    fn dialogs(&mut self) -> Vec<Value>;
    fn set_dialog_policy(&mut self, accept: bool, prompt_text: Option<String>);
    /// Where the session runs (the driver's URL, with any key masked).
    fn endpoint(&self) -> String;
    fn close(&mut self);
}

/// `function` as the page runs it for [`Wire::call`]: its arguments from
/// one JSON text, its answer (or error) as one JSON text, so a large answer
/// crosses the protocol as one string and not as a tree of typed values.
pub fn wrap(function: &str) -> String {
    format!(
        "async (argsJson) => {{ try {{ const v = await ({function})(...JSON.parse(argsJson)); \
         return JSON.stringify({{ ok: v === undefined ? null : v }}); }} \
         catch (e) {{ return JSON.stringify({{ err: String(e && e.message || e) }}); }} }}"
    )
}

#[derive(serde::Deserialize)]
struct Reply<'a> {
    #[serde(borrow)]
    ok: Option<&'a serde_json::value::RawValue>,
    err: Option<String>,
}

/// The `ok` of a [`wrap`]ped answer, as JSON text; its `err` as the error.
/// A lone UTF-16 surrogate, which the page's `JSON.stringify` writes as
/// `\ud800` (half of an emoji pair) and JSON in UTF-8 cannot hold, is read
/// as U+FFFD.
fn ok_text(answer: &str) -> Result<std::borrow::Cow<'_, str>> {
    fn read(answer: &str) -> Result<&str> {
        let reply: Reply = serde_json::from_str(answer).map_err(|e| anyhow!("the page's answer is not JSON ({e})"))?;
        match (reply.ok, reply.err) {
            (_, Some(err)) => Err(anyhow!(err)),
            (Some(ok), None) => Ok(ok.get()),
            (None, None) => Ok("null"),
        }
    }
    match read(answer) {
        Ok(ok) => Ok(std::borrow::Cow::Borrowed(ok)),
        Err(e) => match crate::cdp::lone_surrogates_replaced(answer) {
            Some(fixed) => read(&fixed).map(|ok| std::borrow::Cow::Owned(ok.to_string())),
            None => Err(e),
        },
    }
}

/// JSON text a page wrote, read. A lone UTF-16 surrogate in it (the
/// page's `JSON.stringify` writes half of an emoji pair as `\ud800`, which
/// JSON in UTF-8 cannot hold) is read as U+FFFD.
fn page_value(text: &str) -> Result<Value> {
    let fixed = |e| crate::cdp::lone_surrogates_replaced(text).map_or(Err(e), |t| serde_json::from_str(&t));
    Ok(serde_json::from_str(text).or_else(fixed)?)
}

/// A WebDriver key value for a key name (`Enter`, `ArrowDown`, `a`).
fn key_value(name: &str) -> Result<String> {
    let code = match name {
        "Enter" | "Return" => '\u{E007}',
        "Tab" => '\u{E004}',
        "Escape" | "Esc" => '\u{E00C}',
        "Backspace" => '\u{E003}',
        "Delete" | "Del" => '\u{E017}',
        "Space" | " " => return Ok(" ".into()),
        "ArrowUp" | "Up" => '\u{E013}',
        "ArrowDown" | "Down" => '\u{E015}',
        "ArrowLeft" | "Left" => '\u{E012}',
        "ArrowRight" | "Right" => '\u{E014}',
        "Home" => '\u{E011}',
        "End" => '\u{E010}',
        "PageUp" => '\u{E00E}',
        "PageDown" => '\u{E00F}',
        "Insert" => '\u{E016}',
        "Shift" => '\u{E008}',
        "Control" | "Ctrl" => '\u{E009}',
        "Alt" | "Option" => '\u{E00A}',
        "Meta" | "Command" | "Cmd" => '\u{E03D}',
        "ControlOrMeta" => {
            if cfg!(target_os = "macos") {
                '\u{E03D}'
            } else {
                '\u{E009}'
            }
        }
        f if f.len() >= 2 && f.starts_with('F') && f[1..].parse::<u32>().is_ok_and(|n| (1..=12).contains(&n)) => {
            char::from_u32(0xE031 + f[1..].parse::<u32>().unwrap() - 1).unwrap()
        }
        other if other.chars().count() == 1 => return Ok(other.to_string()),
        other => bail!("press: unknown key {other:?} (keys: Enter, Tab, Escape, Backspace, Delete, Arrow*, Home, End, PageUp, PageDown, F1-F12, a character; with modifiers: Control+a)"),
    };
    Ok(code.to_string())
}

/// Key actions for `combo` (`Enter`, `Control+a`, `Shift+Tab`): the
/// modifiers held around the key.
fn press_actions(combo: &str) -> Result<Value> {
    let parts: Vec<&str> = if combo == "+" { vec!["+"] } else { combo.split('+').filter(|p| !p.is_empty()).collect() };
    let (key, mods) = parts.split_last().ok_or_else(|| anyhow!("press: no key"))?;
    let mut down = Vec::new();
    for m in mods {
        down.push(key_value(m)?);
    }
    let key = key_value(key)?;
    let mut acts = Vec::new();
    for m in &down {
        acts.push(json!({ "type": "keyDown", "value": m }));
    }
    acts.push(json!({ "type": "keyDown", "value": key }));
    acts.push(json!({ "type": "keyUp", "value": key }));
    for m in down.iter().rev() {
        acts.push(json!({ "type": "keyUp", "value": m }));
    }
    Ok(json!([{ "type": "key", "id": "keyboard", "actions": acts }]))
}

/// Key actions that type `text`, one character at a time.
fn type_actions(text: &str) -> Value {
    let mut acts = Vec::with_capacity(text.chars().count() * 2);
    for c in text.chars() {
        let v = if c == '\n' { "\u{E007}".to_string() } else { c.to_string() };
        acts.push(json!({ "type": "keyDown", "value": v }));
        acts.push(json!({ "type": "keyUp", "value": v }));
    }
    json!([{ "type": "key", "id": "keyboard", "actions": acts }])
}

/// A press of `button` at (x, y) in the viewport, `count` times.
fn click_actions(x: i64, y: i64, button: u8, count: u32) -> Value {
    let mut acts = vec![json!({ "type": "pointerMove", "x": x, "y": y, "origin": "viewport", "duration": 0 })];
    for _ in 0..count.max(1) {
        acts.push(json!({ "type": "pointerDown", "button": button }));
        acts.push(json!({ "type": "pointerUp", "button": button }));
    }
    json!([{ "type": "pointer", "id": "mouse", "parameters": { "pointerType": "mouse" }, "actions": acts }])
}

fn button_number(button: Option<&str>) -> Result<u8> {
    Ok(match button.unwrap_or("left") {
        "left" => 0,
        "middle" => 1,
        "right" => 2,
        other => bail!("click --button: left, middle or right, not {other:?}"),
    })
}

/// The `op` name of a command, for messages.
fn op_name(command: &Command) -> String {
    serde_json::to_value(command)
        .ok()
        .and_then(|v| v.get("op").and_then(Value::as_str).map(str::to_string))
        .unwrap_or_else(|| "this op".into())
}

pub struct Driver {
    wire: Box<dyn Wire>,
    engine: &'static str,
    timeout: Duration,
    /// Console entries read from the wire and not yet returned.
    console: Vec<Value>,
    /// Where `mouse` left the pointer, and the buttons it holds (bit 1
    /// left, 2 right, 4 middle).
    pointer: (i64, i64),
    buttons: u8,
    /// Keys `keydown` holds.
    keys: Vec<String>,
    init_scripts: Vec<String>,
    /// How many tabs the last look found.
    tabs_seen: usize,
    /// The user agent in force is a device's (see
    /// [`crate::emulate::device_ua_step`]).
    ua_by_device: bool,
    /// While `set viewport` or `set device` sizes the page: its own viewport,
    /// read before (`null` if that read failed), for `off` to wait for.
    viewport_own: Option<Value>,
    /// The document the last state read saw (its time origin, see
    /// [`crate::docstatus::DOC_JS`]), and what to add for one that is not
    /// the page asked for, until the op's outcome takes it.
    doc_seen: Option<f64>,
    doc_said: Option<(Value, String)>,
    /// The last whole-page read, for a read whose page answer is the same
    /// byte for byte: what it printed is a function of that answer and the
    /// view alone, so it is printed again without being parsed or printed.
    last_read: Option<LastRead>,
}

/// See [`Driver::last_read`].
struct LastRead {
    answer: String,
    view: AxView,
    printed: Value,
}

/// The largest page answer kept for [`Driver::last_read`] (page_a's is
/// 146 KB; a page past this is read and printed each time).
const LAST_READ_MAX: usize = 8 << 20;

impl Driver {
    pub fn launch(config: &SessionConfig) -> Result<Self> {
        let timeout = Duration::from_millis(config.timeout_ms.max(1.0) as u64);
        let caps = match &config.capabilities {
            Some(raw) => serde_json::from_str::<Value>(raw).map_err(|e| anyhow!("--capabilities: not JSON ({e})"))?,
            None => json!({}),
        };
        if !caps.is_object() {
            bail!("--capabilities must be a JSON object, like '{{\"platformName\":\"iOS\"}}'");
        }
        let engine = engine_name(config);
        // The list of hosts is held by Chrome's request interception. Here
        // nothing would hold it, and a session that looks restricted and
        // is not is worse than none.
        if config.allow_domains.is_some() {
            bail!("--allow-domains is not on the {engine} engine yet: nothing would keep its pages to the list. Run it with --engine chrome, or drop the list");
        }
        let wire: Box<dyn Wire> = match (&config.webdriver, config.engine.as_str()) {
            (Some(url), _) => classic::connect(url, caps, config.bidi, timeout)?,
            (None, "firefox") if config.attach.is_some() => Box::new(bidi::Bidi::attach_firefox(
                config.attach.as_deref().unwrap_or(crate::cdp::attach::AUTO),
                caps,
                timeout,
            )?),
            (None, "firefox") => {
                Box::new(bidi::Bidi::launch_firefox(config.chromium.as_deref(), !config.headed, caps, timeout)?)
            }
            (None, "safari" | "safari-preview") => classic::launch_safari(
                config.engine == "safari-preview",
                config.chromium.as_deref(),
                caps,
                config.bidi,
                timeout,
            )?,
            (None, other) => {
                bail!("--engine {other}: not a WebDriver engine (firefox, safari, safari-preview, webdriver)")
            }
        };
        Ok(Self {
            wire,
            engine,
            timeout,
            console: Vec::new(),
            pointer: (0, 0),
            buttons: 0,
            keys: Vec::new(),
            init_scripts: Vec::new(),
            tabs_seen: usize::MAX,
            ua_by_device: false,
            viewport_own: None,
            doc_seen: None,
            doc_said: None,
            last_read: None,
        })
    }

    pub fn engine(&self) -> &'static str {
        self.engine
    }

    pub fn endpoint(&self) -> String {
        self.wire.endpoint()
    }

    pub fn close(&mut self) {
        self.wire.close();
    }

    /// Between commands (the session's tick): requests waiting for a
    /// `route` rule and dialogs are answered.
    pub fn idle(&mut self) {
        self.wire.idle();
    }

    /// How long the session may wait for its next command before
    /// [`Self::idle`]: its usual tick, or sooner for a recording's look.
    pub fn tick(&self) -> Duration {
        self.wire.tick().map_or(IDLE_TICK, |t| t.clamp(Duration::from_millis(10), IDLE_TICK))
    }

    pub fn take_dialogs(&mut self) -> Vec<Value> {
        self.wire.dialogs()
    }

    pub fn url(&mut self) -> String {
        self.url_title().map(|(u, _)| u).unwrap_or_default()
    }

    pub fn run_op(&mut self, command: &Command) -> Result<Outcome> {
        command.check_times()?;
        let mut result = self.dispatch(command)?;
        let dialogs = self.wire.dialogs();
        let mut notes = Vec::new();
        // The document the answer shows is an error page or a bot
        // challenge: its status and what to do.
        if let Some((fields, note)) = self.doc_said.take() {
            if let (Some(map), Some(add)) =
                (result.as_object_mut().filter(|m| m.contains_key("url")), fields.as_object())
            {
                map.extend(add.clone());
            }
            notes.push(note);
        }
        Ok(Outcome { result, dialogs, new_tabs: Vec::new(), notes, recovered: None })
    }

    /// Run `function` in the page with `args`; its answer.
    fn call(&mut self, function: &str, args: Value) -> Result<Value> {
        let answer = self.wire.call(function, &args.to_string(), self.timeout)?;
        page_value(&ok_text(&answer)?)
    }

    /// [`Wire::set_viewport`] for `set viewport` and `set device`. The
    /// first size reads the page's own viewport; `off` (`None`) answers once
    /// the page shows it again, as the browser may take an override away
    /// after it answers ([`crate::emulate::viewport_back`]).
    fn size_page(&mut self, size: Option<(u32, u32)>, scale: Option<f64>) -> Result<()> {
        use crate::emulate::{viewport_back, VIEWPORT_BACK_MS, VIEWPORT_NOW};
        if size.is_none() {
            let Some(own) = self.viewport_own.take() else {
                return self.wire.set_viewport(None, scale);
            };
            // Its own size unknown (the read failed): what it shows now.
            let under =
                if own.is_null() { self.call(VIEWPORT_NOW, json!([])).unwrap_or(Value::Null) } else { Value::Null };
            self.wire.set_viewport(None, scale)?;
            if !own.is_null() || !under.is_null() {
                let _ = self.call(&viewport_back(), json!([under, own, VIEWPORT_BACK_MS]));
            }
            return Ok(());
        }
        let own = match self.viewport_own {
            None => Some(self.call(VIEWPORT_NOW, json!([])).unwrap_or(Value::Null)),
            Some(_) => None,
        };
        self.wire.set_viewport(size, scale)?;
        if own.is_some() {
            self.viewport_own = own;
        }
        Ok(())
    }

    /// [`Driver::call`] with the session's tabs, read as the call runs.
    fn call_tabs(&mut self, function: &str, args: Value) -> Result<(Value, Vec<String>)> {
        let (answer, tabs) = self.wire.call_and_tabs(function, &args.to_string(), self.timeout)?;
        Ok((page_value(&ok_text(&answer)?)?, tabs))
    }

    fn url_title(&mut self) -> Result<(String, String)> {
        let v = self.call(URL_TITLE, json!([]))?;
        let at = |i: usize| v.get(i).and_then(Value::as_str).unwrap_or("").to_string();
        Ok((at(0), at(1)))
    }

    fn state(&mut self) -> Result<Value> {
        let (v, tabs) = self.call_tabs(&url_title_doc(), json!([]))?;
        let at = |i: usize| v.get(i).and_then(Value::as_str).unwrap_or("").to_string();
        if let Some(doc) = v.get(2).and_then(crate::docstatus::Doc::parse) {
            if self.doc_seen.replace(doc.origin) != Some(doc.origin) {
                self.doc_said = self.doc_report(&doc, &at(0));
            }
        }
        Ok(self.state_of(at(0), at(1), tabs))
    }

    /// [`crate::browser::BrowserSession::doc_report`] here: the page's own
    /// read (Safari gives no status, only the challenge marker),
    /// then a request log that is already on (none is started for this).
    fn doc_report(&mut self, doc: &crate::docstatus::Doc, url: &str) -> Option<(Value, String)> {
        let (mut status, mut challenge) = (doc.status, doc.challenge);
        if doc.wants_more() && (url.starts_with("http://") || url.starts_with("https://")) {
            if let Some((code, headers)) = self.wire.logged_document(url) {
                if status == 0 {
                    status = u16::try_from(code).ok().filter(|c| *c < 1000).unwrap_or(0);
                }
                if u64::from(status) == code {
                    challenge = challenge.or(crate::docstatus::challenge_from_headers(code, &headers));
                }
            }
        }
        crate::docstatus::report(status, challenge)
    }

    fn state_of(&mut self, url: String, title: String, tabs: Vec<String>) -> Value {
        if tabs.len() > self.tabs_seen {
            self.wire.front();
        }
        self.tabs_seen = tabs.len();
        let current = self.wire.current_tab();
        let tab = tabs.iter().position(|t| *t == current).unwrap_or(0);
        json!({ "tab": tab, "tabs": tabs.len(), "url": url, "title": title })
    }

    /// The page expression that finds `target` (auto-waiting as Chrome's
    /// engine does), as an element.
    fn finder(&self, target: &Target, what: &str) -> String {
        match target {
            Target::Ref(id) => format!("({REF_EL})({id}, {})", json!(what)),
            other => crate::cdp::page::finder_js(other, crate::browser::element_wait().as_millis(), what),
        }
    }

    /// Find `target`, then run `then(el, ...args)` on it, in one call.
    fn on(&mut self, target: &Target, what: &str, then: &str, args: Value) -> Result<Value> {
        let finder = self.finder(target, what);
        let function =
            format!("async (...args) => {{ {OWN} const el = await ({finder}); return await ({then})(el, ...args); }}");
        self.call(&function, args).map_err(|e| e.context(what.to_string()))
    }

    /// [`Driver::on`] for an op that leaves the page where it is: what
    /// `then` gave, and the page's state read in the same round trip.
    fn on_here(&mut self, target: &Target, what: &str, then: &str, args: Value) -> Result<(Value, Value)> {
        let finder = self.finder(target, what);
        let function = format!(
            "async (...args) => {{ {OWN} const el = await ({finder}); return [await ({then})(el, ...args), location.href, document.title]; }}"
        );
        let (mut v, tabs) = self.call_tabs(&function, args).map_err(|e| e.context(what.to_string()))?;
        let text = |v: &Value, i: usize| v.get(i).and_then(Value::as_str).unwrap_or("").to_string();
        let (url, title) = (text(&v, 1), text(&v, 2));
        Ok((v.get_mut(0).map(Value::take).unwrap_or(Value::Null), self.state_of(url, title, tabs)))
    }

    fn point(&mut self, target: &Target, what: &str, force: bool) -> Result<(i64, i64)> {
        let p = self.on(target, what, POINT_EL, json!([force]))?;
        let at = |k: &str| p.get(k).and_then(Value::as_f64).unwrap_or(0.0) as i64;
        Ok((at("x"), at("y")))
    }

    fn act(&mut self, actions: Value) -> Result<()> {
        self.act_watched(actions, Watch::Brief)
    }

    /// Keys typed as text: only Enter can load a new document (a form's
    /// implicit submission, a link it follows), as on Chrome's engine.
    fn type_keys(&mut self, text: &str) -> Result<()> {
        let watch = if text.contains('\n') { Watch::Brief } else { Watch::No };
        self.act_watched(type_actions(text), watch)
    }

    fn act_watched(&mut self, actions: Value, watch: Watch) -> Result<()> {
        // While `mouse down` or `keydown` holds something, nothing lets go
        // of it but its own `up`.
        if self.buttons != 0 || !self.keys.is_empty() {
            self.wire.actions_keep(actions)?;
        } else {
            self.wire.actions(actions)?;
        }
        self.wire.settle(self.timeout, watch);
        Ok(())
    }

    /// A click on `target`, then the page's state. The page is asked what
    /// it made of the click: one that planned no navigation is not watched
    /// for one.
    fn press(&mut self, target: &Target, what: &str, force: bool, button: u8, count: u32) -> Result<Value> {
        let armed = format!("function (el, force) {{ const p = ({POINT_EL})(el, force); ({ARM_NAV})(el); return p; }}");
        let p = self.on(target, what, &armed, json!([force]))?;
        let at = |k: &str| p.get(k).and_then(Value::as_f64).unwrap_or(0.0) as i64;
        let actions = click_actions(at("x"), at("y"), button, count);
        if self.buttons != 0 || !self.keys.is_empty() {
            self.wire.actions_keep(actions)?;
        } else {
            self.wire.actions(actions)?;
        }
        self.after_armed(Watch::Brief)
    }

    /// After an action [`ARM_NAV`] watched: the page's state, once the
    /// navigation the page says is planned has loaded. `unknown`: how to
    /// watch when the page cannot say.
    fn after_armed(&mut self, unknown: Watch) -> Result<Value> {
        // A document already replaced answers without a verdict; one on
        // its way out may not answer at all.
        let read = self.call_tabs(NAV_VERDICT, json!([]));
        let gone = read.is_err();
        let (read, tabs) = read.unwrap_or_default();
        let text = |i: usize| read.get(i).and_then(Value::as_str).map(str::to_string);
        match (read.get(0).and_then(Value::as_bool), text(1), text(2)) {
            (Some(false), Some(url), Some(title)) => {
                self.wire.settle(self.timeout, Watch::No);
                let mut state = self.state_of(url, title, tabs);
                if let Some(bad) = read.get(3).filter(|v| v.is_object()) {
                    state["not_submitted"] = json!(crate::protocol::not_submitted(bad));
                }
                Ok(state)
            }
            (planned, ..) => {
                let watch = if gone || planned == Some(true) { Watch::Planned } else { unknown };
                self.wire.settle(self.timeout, watch);
                self.state()
            }
        }
    }

    fn not_here(&self, command: &Command) -> anyhow::Error {
        anyhow!(
            "{}: not on the {} engine yet; run it with --engine chrome (the WebDriver engines do goto, ax, click, fill, select, check, press, type, text, eval, wait, screenshot, pdf, tabs, cookies, console, upload, drag, mouse, keydown, keyup, storage, init-script, set viewport|device|geo|locale|timezone|media|offline|ua, route, unroute, downloads, wait --download; over BiDi also network and screencast)",
            op_name(command),
            self.engine
        )
    }

    fn snapshot(&mut self, opts: &AxView, scope: Option<&Target>) -> Result<Value> {
        let started = Instant::now();
        // Scoped: the element's id first (its subtree is built alone).
        let root = match scope {
            Some(t) => {
                let id = self.on(
                    t,
                    "ax --selector",
                    "(el) => { const T = window[Symbol.for('navigera.ids')]; return T ? T.byNode.get(el) : null; }",
                    json!([]),
                );
                match id? {
                    Value::Number(n) => n.as_u64(),
                    _ => None,
                }
            }
            None => None,
        };
        // Ids are made by the snapshot itself; a scope found before the first
        // snapshot is named again below.
        static KEPT_SNAPSHOT: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        let snapshot = KEPT_SNAPSHOT.get_or_init(|| kept(SNAPSHOT));
        let answer = self.wire.call(snapshot, &json!([SNAPSHOT_MAX_NODES]).to_string(), self.timeout)?;
        crate::timing::record("ax_wd_page", started);
        if let Some(last) = self.last_read.as_ref().filter(|l| scope.is_none() && l.view == *opts && l.answer == answer)
        {
            return Ok(last.printed.clone());
        }
        let text = ok_text(&answer).context("ax")?;
        // The page's own script made this: checked before it is indexed.
        let snap = crate::cdp::snap::Snap::from_page_json(&text)
            .or_else(|why| crate::cdp::lone_surrogates_replaced(&text).map_or(Err(why), |t| crate::cdp::snap::Snap::from_page_json(&t)))
            .map_err(|why| {
            anyhow!("ax: the page's snapshot {why}; the page may have changed the built-ins its reader uses: try `text`, or --engine chrome")
        })?;
        crate::timing::record("ax_wd_snapshot", started);
        let root = match (scope, root) {
            (Some(t), None) => {
                let v = self.on(
                    t,
                    "ax --selector",
                    "(el) => window[Symbol.for('navigera.ids')].byNode.get(el)",
                    json!([]),
                )?;
                v.as_u64()
            }
            (_, r) => r,
        };
        // Chrome's tree builder trusts Chrome's capture. This one is the
        // page's: whatever the check above let through that it cannot
        // print is an error here, not the end of the session.
        let printed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| print_snapshot(&snap, root, opts)))
            .map_err(|_| anyhow!(UNPRINTABLE))??;
        // Freeing a large snapshot takes milliseconds: not on the way to
        // the answer.
        std::thread::spawn(move || drop(snap));
        let printed = match printed {
            Ok(list) => list,
            Err(mut text) => {
                if text_says_truncated(&answer) {
                    text.push_str(&format!("\n(the page has more than {SNAPSHOT_MAX_NODES} nodes: read in part)"));
                }
                Value::String(text)
            }
        };
        self.last_read = (scope.is_none() && answer.len() <= LAST_READ_MAX).then(|| LastRead {
            answer,
            view: opts.clone(),
            printed: printed.clone(),
        });
        Ok(printed)
    }

    /// Open `url` in the tab the session is on. A login in it goes to the
    /// site first, and the page is then opened without: the browser keeps the
    /// login, and a page with one in its address can't send requests.
    fn open_url(&mut self, op: &str, url: &str, wait: Wait, timeout: Duration) -> Result<()> {
        let url = crate::protocol::normalize_url(url);
        let mut open = || {
            let (plain, login) = crate::signin::from_address(&url)?;
            if login.is_some() {
                self.wire.navigate(&url, Wait::Interactive, timeout)?;
            }
            self.wire.navigate(&plain, wait, timeout)
        };
        open().map_err(|e: anyhow::Error| e.context(format!("{op} {}", crate::signin::shown(&url))))
    }

    fn dispatch(&mut self, command: &Command) -> Result<Value> {
        match command {
            Command::Open { url: Some(url) } | Command::Goto { url, .. } if !url.is_empty() => {
                let (wait, timeout_ms) = match command {
                    Command::Goto { wait, timeout_ms, .. } => (wait.as_deref(), *timeout_ms),
                    _ => (None, None),
                };
                let wait = match wait {
                    None | Some("load") => Wait::Complete,
                    Some("domcontentloaded") | Some("interactive") => Wait::Interactive,
                    Some("none") | Some("commit") => Wait::None,
                    Some(other) => bail!("goto --wait: load, domcontentloaded or none, not {other:?}"),
                };
                let timeout = timeout_ms.map_or(self.timeout, |ms| Duration::from_millis(ms.max(1.0) as u64));
                self.open_url("goto", url, wait, timeout)?;
                self.state()
            }
            Command::Open { .. } => self.state(),
            Command::Back {} => {
                self.wire.history(-1).context("back")?;
                self.state()
            }
            Command::Forward {} => {
                self.wire.history(1).context("forward")?;
                self.state()
            }
            Command::Reload {} => {
                self.wire.reload(self.timeout).context("reload")?;
                self.state()
            }
            Command::Url {} => self.state(),
            Command::Title {} => Ok(json!(self.url_title()?.1)),
            Command::Status {} => {
                let mut state = self.state()?;
                state["engine"] = json!(self.engine);
                state["endpoint"] = json!(self.wire.endpoint());
                state["browser"] = self.wire.describe();
                state["version"] = json!(env!("CARGO_PKG_VERSION"));
                Ok(state)
            }
            Command::Ax { max_depth: _, all, format, limit, refs, scope, full_text, timeout_ms: _ } => {
                // Serve-protocol clients that predate the text tree get the
                // JSON list Chrome's engine gives them.
                let json_list = match format.as_deref() {
                    None | Some("json") => true,
                    Some("text") => false,
                    Some(other) => bail!("ax --format takes text|json, got {other:?}"),
                };
                if all.is_some() {
                    return Err(self.not_here(command));
                }
                let view = AxView {
                    full_text: *full_text,
                    all_refs: refs.as_deref() == Some("all"),
                    limit: limit.unwrap_or(crate::protocol::DEFAULT_AX_LIMIT),
                    json_list,
                };
                let scope = scope.optional("ax")?;
                self.snapshot(&view, scope.as_ref())
            }
            // As on Chrome: the whole tree as text, then its lines with the
            // words under their containers.
            Command::Grep { query, limit, timeout_ms: _, no_wait: _, scope } => {
                let view = AxView { full_text: true, all_refs: false, limit: 20_000, json_list: false };
                let scope = scope.optional("ax")?;
                let tree = match self.snapshot(&view, scope.as_ref())? {
                    Value::String(tree) => tree,
                    other => other.to_string(),
                };
                Ok(json!(crate::grep::grep_tree(&tree, query, limit.unwrap_or(crate::grep::DEFAULT_TREE_LINES))))
            }
            Command::Click { target, timeout_ms: _, button, force, until_gone } => {
                if until_gone.is_some() {
                    return Err(self.not_here(command));
                }
                let t = target.target("click")?;
                self.press(&t, "click", *force, button_number(button.as_deref())?, 1)
            }
            Command::Dblclick { target, timeout_ms: _ } => {
                let t = target.target("dblclick")?;
                self.press(&t, "dblclick", false, 0, 2)
            }
            Command::Hover { target, timeout_ms: _ } => {
                let t = target.target("hover")?;
                let (x, y) = self.point(&t, "hover", false)?;
                self.act(json!([{ "type": "pointer", "id": "mouse", "parameters": { "pointerType": "mouse" },
                    "actions": [{ "type": "pointerMove", "x": x, "y": y, "origin": "viewport", "duration": 0 }] }]))?;
                self.state()
            }
            Command::Fill { target, value, timeout_ms: _, keys, force: _ } => {
                let t = target.target("fill")?;
                if *keys {
                    self.on(&t, "fill", crate::cdp::page::FOCUS_SELECT_ALL, json!([]))?;
                    self.type_keys(value)?;
                    self.state()
                } else {
                    Ok(self.on_here(&t, "fill", crate::cdp::page::FILL_EL_JS, json!([value]))?.1)
                }
            }
            Command::InsertText { value, target, timeout_ms: _ } => {
                if let Some(t) = target.optional("insert-text")? {
                    self.on(&t, "insert-text", crate::cdp::page::FOCUS_EL, json!([]))?;
                }
                self.type_keys(value)?;
                self.state()
            }
            Command::Select { target, value, timeout_ms: _, add } => {
                let t = target.target("select")?;
                let (chosen, mut state) =
                    self.on_here(&t, "select", crate::cdp::page::SELECT_EL_JS, json!([value, add]))?;
                state["selected"] = chosen;
                Ok(state)
            }
            Command::SetChecked { checked, target, timeout_ms: _ } => {
                let t = target.target(if *checked { "check" } else { "uncheck" })?;
                let now = self.on(&t, "check", "(el) => !!el.checked", json!([]))?;
                if now.as_bool() != Some(*checked) {
                    self.press(&t, "check", false, 0, 1)?;
                    let after = self.on(&t, "check", "(el) => !!el.checked", json!([]))?;
                    if after.as_bool() != Some(*checked) {
                        bail!("check: the click did not change the element's state (still {after})");
                    }
                }
                self.state()
            }
            Command::Focus { target, timeout_ms: _ } => {
                let t = target.target("focus")?;
                self.on(&t, "focus", crate::cdp::page::FOCUS_EL, json!([]))?;
                self.state()
            }
            Command::Press { key, target, timeout_ms: _ } => {
                if let Some(t) = target.optional("press")? {
                    self.on(&t, "press", crate::cdp::page::FOCUS_EL, json!([]))?;
                }
                // Only Enter can load a new document (a form's implicit
                // submission, a link it follows), as on Chrome's engine;
                // the page says whether it did.
                if !matches!(key.to_ascii_lowercase().as_str(), "enter" | "return") {
                    self.act_watched(press_actions(key)?, Watch::No)?;
                    return self.state();
                }
                let armed = format!("() => {{ {OWN} return ({ARM_NAV})(null, true); }}");
                let may = self.call(&armed, json!([])).ok().and_then(|v| v.as_bool()).unwrap_or(true);
                self.act_watched(press_actions(key)?, Watch::No)?;
                self.after_armed(if may { Watch::Planned } else { Watch::Brief })
            }
            Command::Type { value, target, timeout_ms: _ } => {
                if let Some(t) = target.optional("type")? {
                    self.on(&t, "type", crate::cdp::page::FOCUS_EL, json!([]))?;
                }
                self.type_keys(value)?;
                self.state()
            }
            Command::Scroll { target, by, to, timeout_ms: _ } => {
                // Where the page is after, as Chrome's engine answers.
                const AT: &str = "[Math.round(scrollY), document.documentElement.scrollHeight, innerHeight]";
                let at = match target.optional("scroll")? {
                    Some(t) => self.on(
                        &t,
                        "scroll",
                        &format!(
                            "(el) => {{ el.scrollIntoView({{ block: 'center', behavior: 'instant' }}); return {AT}; }}"
                        ),
                        json!([]),
                    )?,
                    None => {
                        // 800 px unless given, as on Chrome.
                        let js = format!(
                            "(by, to) => {{ if (to === 'top') scrollTo(0, 0); else if (to === 'bottom') \
                             scrollTo(0, document.documentElement.scrollHeight); else scrollBy(0, by); return {AT}; }}"
                        );
                        self.call(&js, json!([by.unwrap_or(800.0), to]))?
                    }
                };
                let mut state = self.state()?;
                if let (Some(o), Some(a)) = (state.as_object_mut(), at.as_array()) {
                    for (i, key) in ["scrollY", "scrollHeight", "viewport"].into_iter().enumerate() {
                        o.insert(key.into(), a.get(i).cloned().unwrap_or(Value::Null));
                    }
                }
                Ok(state)
            }
            Command::Text { selector, grep, context, limit, timeout_ms: _ } => {
                let text = if selector.is_empty() {
                    self.call("() => document.body ? document.body.innerText : ''", json!([]))?
                } else {
                    self.on(&Target::Selector(selector.clone()), "text", "(el) => el.innerText", json!([]))?
                };
                match (grep, &text) {
                    (Some(query), Value::String(all)) => Ok(json!(crate::grep::grep(
                        all,
                        query,
                        context.unwrap_or(crate::grep::DEFAULT_CONTEXT),
                        limit.unwrap_or(crate::grep::DEFAULT_PASSAGES),
                    ))),
                    _ => Ok(text),
                }
            }
            Command::Get { what, name_of, target, timeout_ms: _ } => {
                let t = target.target("get")?;
                self.on(&t, "get", crate::cdp::page::GET_EL, json!([what, name_of]))
            }
            Command::Is { state, target, timeout_ms: _ } => {
                let t = target.target("is")?;
                self.on(&t, "is", crate::cdp::page::IS_EL, json!([state]))
            }
            Command::Locate { target, timeout_ms: _ } => {
                let t = target.target("locate")?;
                self.on(
                    &t,
                    "locate",
                    "(el) => { const r = el.getBoundingClientRect(); return { x: r.left, y: r.top, width: r.width, height: r.height, tag: el.tagName.toLowerCase() }; }",
                    json!([]),
                )
            }
            Command::Eval { expression, timeout_ms, main: _ } => {
                let timeout = timeout_ms.map_or(self.timeout, |ms| Duration::from_millis(ms.max(1.0) as u64));
                self.wire.evaluate(expression, timeout).map_err(|e| {
                    // chromedriver's own reader refuses a value holding a
                    // lone UTF-16 surrogate before navigera sees it.
                    let e = e.context("eval");
                    if format!("{e:#}").contains("cannot deserialize the result value") {
                        anyhow!(
                            "{e:#} (a string in the value may hold a lone UTF-16 surrogate, which the WebDriver \
                             server cannot read: return it with .toWellFormed())"
                        )
                    } else {
                        e
                    }
                })
            }
            Command::Wait { selector, text, url, gone, js, frame, ms, idle: _, timeout_ms, download } => {
                if let Some(glob) = download.as_deref().filter(|_| frame.is_none()) {
                    if selector.is_some() || text.is_some() || url.is_some() || gone.is_some() || js.is_some() {
                        bail!(
                            "wait --download: alone on the {} engine (wait for the page first, then the file)",
                            self.engine
                        );
                    }
                    let timeout = timeout_ms
                        .map_or_else(crate::browser::element_wait, |ms| Duration::from_millis(ms.max(1.0) as u64));
                    let d = self.wire.wait_download(glob, timeout).map_err(|e| e.context("wait"))?;
                    return Ok(json!({ "download": d.to_json() }));
                }
                if frame.is_some() {
                    return Err(self.not_here(command));
                }
                // As on Chrome: the element wait (5 s unless set), not the
                // navigation timeout, for what may never come.
                let timeout = timeout_ms
                    .map_or_else(crate::browser::element_wait, |ms| Duration::from_millis(ms.max(1.0) as u64));
                let started = Instant::now();
                if let Some(ms) = ms {
                    self.wire.pause(Duration::from_millis(ms.max(0.0) as u64));
                }
                let poll = |me: &mut Self, js: &str, args: Value, what: &str| -> Result<()> {
                    loop {
                        if me.call(js, args.clone())?.as_bool() == Some(true) {
                            return Ok(());
                        }
                        if started.elapsed() >= timeout {
                            bail!("wait: {what} within {} ms (wait longer with --timeout-ms)", timeout.as_millis());
                        }
                        me.wire.pause(Duration::from_millis(50));
                    }
                };
                if let Some(sel) = selector {
                    poll(self, "(s) => { const el = document.querySelector(s); return !!el && el.getClientRects().length > 0; }", json!([sel]), &format!("no visible element matches {sel:?}"))?;
                }
                if let Some(t) = text {
                    poll(
                        self,
                        "(t) => !!document.body && document.body.innerText.includes(t)",
                        json!([t]),
                        &format!("the page does not show {t:?}"),
                    )?;
                }
                if let Some(sel) = gone {
                    poll(self, "(s) => { const el = document.querySelector(s); return !el || el.getClientRects().length === 0; }", json!([sel]), &format!("{sel:?} is still on the page"))?;
                }
                if let Some(pattern) = url {
                    loop {
                        let (now, _) = self.url_title()?;
                        if crate::cdp::glob_match(pattern, &now) || now.contains(pattern.as_str()) {
                            break;
                        }
                        if started.elapsed() >= timeout {
                            bail!(
                                "wait: the URL is {now}, not {pattern:?}, within {} ms (wait longer with --timeout-ms)",
                                timeout.as_millis()
                            );
                        }
                        self.wire.pause(Duration::from_millis(50));
                    }
                }
                if let Some(src) = js {
                    let f = format!("async () => !!(await ({src}))");
                    poll(self, &f, json!([]), "the condition is still false")?;
                }
                Ok(json!({ "waited_ms": started.elapsed().as_millis() as u64 }))
            }
            Command::Screencast { action, dir, quality, size } => match (action.as_str(), dir) {
                ("start", Some(dir)) => {
                    let dir = std::path::Path::new(dir);
                    self.wire.screencast_start(dir, quality.as_deref(), size.as_deref())?;
                    Ok(json!({ "screencast": dir.display().to_string(), "recording": self.url() }))
                }
                ("stop", _) => self.wire.screencast_stop(),
                _ => bail!("screencast start <dir> | stop"),
            },
            Command::Pdf { path, landscape, background } => {
                let bytes = self.wire.pdf(*landscape, *background).context("pdf")?;
                let path = path.clone().unwrap_or_else(|| {
                    format!(
                        "page-{}.pdf",
                        std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_millis())
                            .unwrap_or(0)
                    )
                });
                crate::protocol::write_own(&path, &bytes)
                    .map_err(|e| anyhow::Error::from(e).context(format!("pdf: writing {path}")))?;
                let path = std::path::absolute(&path).map(|p| p.display().to_string()).unwrap_or(path);
                Ok(json!({ "path": path, "bytes": bytes.len() }))
            }
            Command::Screenshot { path, full_page, target, annotate, quality, timeout_ms: _ } => {
                if *annotate || quality.is_some() || target.optional("screenshot")?.is_some() {
                    return Err(self.not_here(command));
                }
                let bytes = self.wire.screenshot(full_page.unwrap_or(false)).context("screenshot")?;
                let path = path.clone().unwrap_or_else(|| {
                    format!(
                        "shot-{}.png",
                        std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_millis())
                            .unwrap_or(0)
                    )
                });
                crate::protocol::write_own(&path, &bytes)
                    .map_err(|e| anyhow::Error::from(e).context(format!("screenshot: writing {path}")))?;
                let path = std::path::absolute(&path).map(|p| p.display().to_string()).unwrap_or(path);
                Ok(json!({ "path": path, "bytes": bytes.len() }))
            }
            Command::TabList {} => {
                let tabs = self.wire.tabs()?;
                let current = self.wire.current_tab();
                let mut out = Vec::new();
                for (i, t) in tabs.iter().enumerate() {
                    out.push(json!({ "index": i, "id": t, "active": *t == current }));
                }
                Ok(json!(out))
            }
            Command::TabNew { url } => {
                let id = self.wire.tab_new()?;
                self.wire.tab_select(&id)?;
                if let Some(url) = url.as_deref().filter(|u| !u.is_empty()) {
                    self.open_url("tab-new", url, Wait::Complete, self.timeout)?;
                }
                self.state()
            }
            Command::TabSelect { index, target: _ } => {
                let tabs = self.wire.tabs()?;
                let id = tabs
                    .get(*index)
                    .ok_or_else(|| anyhow!("tab-select: no tab {index} ({} open)", tabs.len()))?
                    .clone();
                self.wire.tab_select(&id)?;
                self.state()
            }
            Command::TabClose { index } => {
                let tabs = self.wire.tabs()?;
                let current = self.wire.current_tab();
                let id = match index {
                    Some(i) => {
                        tabs.get(*i).ok_or_else(|| anyhow!("tab-close: no tab {i} ({} open)", tabs.len()))?.clone()
                    }
                    None => current.clone(),
                };
                if tabs.len() <= 1 {
                    bail!("tab-close: it is the only tab; `quit` ends the session");
                }
                self.wire.tab_close(&id)?;
                if id == current {
                    let left = self.wire.tabs()?;
                    if let Some(first) = left.first() {
                        self.wire.tab_select(&first.clone())?;
                    }
                }
                self.state()
            }
            Command::Cookies {
                values: _,
                action,
                name,
                value,
                url,
                domain,
                path,
                expires,
                http_only,
                secure,
                same_site,
                all: _,
                format: _,
            } => match action.as_deref().unwrap_or("list") {
                "list" | "get" => Ok(json!(self.wire.cookies()?)),
                "set" => {
                    let name = name.as_deref().ok_or_else(|| anyhow!("cookies set: --name is needed"))?;
                    let mut c = json!({ "name": name, "value": value.clone().unwrap_or_default() });
                    if let Some(d) = domain {
                        c["domain"] = json!(d);
                    } else if let Some(u) = url {
                        c["url"] = json!(u);
                    }
                    if let Some(p) = path {
                        c["path"] = json!(p);
                    }
                    if let Some(e) = expires {
                        c["expiry"] = json!(*e as i64);
                    }
                    c["httpOnly"] = json!(http_only);
                    c["secure"] = json!(secure);
                    if let Some(s) = same_site {
                        c["sameSite"] = json!(s);
                    }
                    self.wire.set_cookie(c)?;
                    Ok(json!({ "set": name }))
                }
                "clear" | "delete" => {
                    self.wire.clear_cookies()?;
                    Ok(json!({ "cleared": true }))
                }
                other => bail!("cookies: list, set or clear, not {other:?}"),
            },
            Command::Console { level, limit, clear, format: _ } => {
                self.gather_console();
                let keep = |e: &Value| match level.as_deref() {
                    None | Some("all") => true,
                    Some(l) => e.get("level").and_then(Value::as_str) == Some(l),
                };
                let mut out: Vec<Value> = self.console.iter().filter(|e| keep(e)).cloned().collect();
                if let Some(n) = limit {
                    let skip = out.len().saturating_sub(*n);
                    out.drain(..skip);
                }
                if *clear {
                    self.console.clear();
                }
                Ok(json!(out))
            }
            Command::Errors { limit, clear, format: _ } => {
                self.gather_console();
                let mut out: Vec<Value> = self
                    .console
                    .iter()
                    .filter(|e| e.get("level").and_then(Value::as_str) == Some("error"))
                    .cloned()
                    .collect();
                if let Some(n) = limit {
                    let skip = out.len().saturating_sub(*n);
                    out.drain(..skip);
                }
                if *clear {
                    self.console.retain(|e| e.get("level").and_then(Value::as_str) != Some("error"));
                }
                Ok(json!(out))
            }
            Command::Dialog { accept, prompt_text } => {
                self.wire.set_dialog_policy(accept.unwrap_or(true), prompt_text.clone());
                Ok(json!({ "dialogs": if accept.unwrap_or(true) { "accept" } else { "dismiss" } }))
            }
            Command::Upload { target, files, timeout_ms: _ } => {
                let t = target.target("upload")?;
                let files: Vec<String> = files
                    .iter()
                    .map(|f| {
                        std::fs::canonicalize(f)
                            .map(|p| p.display().to_string())
                            .map_err(|e| anyhow!("upload: {f}: {e}"))
                    })
                    .collect::<Result<_>>()?;
                self.on(&t, "upload", PICK_FILE_INPUT, json!([files.len()]))?;
                self.wire.set_files(&files, self.timeout).map_err(|e| e.context("upload"))?;
                Ok(json!({ "files": files.len() }))
            }
            Command::Drag { from, to, from_at, to_at, timeout_ms: _ } => {
                let (f, t) = (from.target("drag")?, to.target("drag")?);
                let what = format!("drag {} to {}", f.label(), t.label());
                let html5 = self
                    .on(&f, "drag", crate::cdp::page::DRAG_IS_HTML5, json!([]))
                    .map_err(|e| e.context(what.clone()))?;
                // A `draggable` source: the events a browser fires, dragstart
                // through dragend, in the page (no driver starts a real drag
                // from input actions on every browser). A page that cancels
                // dragstart follows the mouse itself.
                let began = html5 == Value::Bool(true)
                    && self
                        .on(&f, "drag", crate::cdp::page::DRAG_START, json!([]))
                        .map_err(|e| e.context(what.clone()))?
                        != Value::Bool(false);
                let r = if began {
                    let dropped = self
                        .on(&t, "drag", crate::cdp::page::DRAG_DROP, json!([]))
                        .map_err(|e| e.context(what.clone()))?;
                    json!({ "html5": true, "dropped": dropped, "path": "synthetic" })
                } else {
                    let at = |p: &Option<Box<[f64; 2]>>| match p.as_deref() {
                        Some([x, y]) => json!([x, y]),
                        None => json!([null, null]),
                    };
                    let a = self.on(&f, "drag", MOUSE_POINT_EL, at(from_at)).map_err(|e| e.context(what.clone()))?;
                    let (ax, ay) = (a["x"].as_i64().unwrap_or(0), a["y"].as_i64().unwrap_or(0));
                    let mut acts = vec![move_to(ax, ay), json!({ "type": "pointerDown", "button": 0 })];
                    acts.extend(DRAG_START_STEPS.iter().map(|d| move_to(ax + d, ay + d)));
                    self.wire.actions_keep(pointer(acts)).map_err(|e| e.context(what.clone()))?;
                    // The target is found with the mouse held: a drop zone
                    // may only be there once the drag began.
                    let b = self.on(&t, "drag", MOUSE_POINT_EL, at(to_at));
                    let (sx, sy) = (ax + 20, ay + 20);
                    let mut acts = Vec::new();
                    let end = match &b {
                        Ok(b) => {
                            let (bx, by) = (b["x"].as_i64().unwrap_or(0), b["y"].as_i64().unwrap_or(0));
                            acts.extend(
                                (1..=DRAG_STEPS)
                                    .map(|i| move_to(sx + (bx - sx) * i / DRAG_STEPS, sy + (by - sy) * i / DRAG_STEPS)),
                            );
                            (bx, by)
                        }
                        Err(_) => (sx, sy),
                    };
                    acts.push(json!({ "type": "pointerUp", "button": 0 }));
                    self.buttons &= !1;
                    self.pointer = end;
                    self.act(pointer(acts)).map_err(|e| e.context(what.clone()))?;
                    b.map_err(|e| e.context(what.clone()))?;
                    json!({ "from": { "x": ax, "y": ay }, "to": { "x": end.0, "y": end.1 }, "path": "mouse" })
                };
                let mut out = self.state()?;
                out["drag"] = r;
                Ok(out)
            }
            Command::Mouse { action, x, y, button, count, steps, target, timeout_ms: _ } => {
                let (number, bit) = match button.as_deref().unwrap_or("left") {
                    "left" | "" => (0u8, 1u8),
                    "middle" => (1, 4),
                    "right" => (2, 2),
                    other => bail!("mouse --button takes left, right or middle, not {other:?}"),
                };
                let offset = match (action.as_str(), x, y) {
                    ("move" | "click", Some(x), Some(y)) => Some((*x, *y)),
                    _ => None,
                };
                let at = match target.optional("mouse")? {
                    Some(t) => {
                        let args = match offset {
                            Some((dx, dy)) => json!([dx, dy]),
                            None => json!([null, null]),
                        };
                        let p = self.on(&t, &format!("mouse {action}"), MOUSE_POINT_EL, args)?;
                        Some((p["x"].as_i64().unwrap_or(0), p["y"].as_i64().unwrap_or(0)))
                    }
                    None => {
                        if let (Some((px, py)), "click") = (offset, action.as_str()) {
                            let v = self.call(VIEWPORT_SIZE, json!([]))?;
                            let (w, h) =
                                (v[0].as_f64().unwrap_or(f64::INFINITY), v[1].as_f64().unwrap_or(f64::INFINITY));
                            if px < 0.0 || py < 0.0 || px >= w || py >= h {
                                bail!("mouse click: ({px}, {py}) is outside the viewport ({w}x{h}): scroll first, or aim from an element (`mouse click <x> <y> --selector <css>` scrolls it into view)");
                            }
                        }
                        offset.map(|(x, y)| (x.round() as i64, y.round() as i64))
                    }
                };
                if matches!(action.as_str(), "move" | "click") && at.is_none() {
                    bail!("mouse {action} needs x and y");
                }
                let mut acts = Vec::new();
                if let Some((x, y)) = at {
                    let (px, py) = self.pointer;
                    let n = i64::from(steps.unwrap_or(1).clamp(1, 1000));
                    acts.extend((1..=n).map(|i| move_to(px + (x - px) * i / n, py + (y - py) * i / n)));
                    self.pointer = (x, y);
                }
                let mut wheel = None;
                match action.as_str() {
                    "move" => {}
                    "down" => {
                        acts.push(json!({ "type": "pointerDown", "button": number }));
                        self.buttons |= bit;
                    }
                    "up" => acts.push(json!({ "type": "pointerUp", "button": number })),
                    "click" => {
                        for _ in 0..count.unwrap_or(1).clamp(1, 10) {
                            acts.push(json!({ "type": "pointerDown", "button": number }));
                            acts.push(json!({ "type": "pointerUp", "button": number }));
                        }
                    }
                    "wheel" => {
                        let (dx, dy) = (x.unwrap_or(0.0).round() as i64, y.unwrap_or(0.0).round() as i64);
                        wheel = Some(json!({ "type": "wheel", "id": "wheel", "actions": [{ "type": "scroll",
                            "x": self.pointer.0, "y": self.pointer.1, "deltaX": dx, "deltaY": dy, "origin": "viewport", "duration": 0 }] }));
                    }
                    other => bail!("mouse takes move, down, up, click or wheel, not {other:?}"),
                }
                let mut sources = Vec::new();
                if !acts.is_empty() {
                    sources.push(pointer(acts)[0].clone());
                }
                sources.extend(wheel);
                // An `up` lets go after its own actions ran held.
                let sent = if sources.is_empty() { Ok(()) } else { self.act(Value::Array(sources)) };
                if action == "up" {
                    self.buttons &= !bit;
                    if self.buttons == 0 && self.keys.is_empty() {
                        // Nothing held any more: the driver's input state
                        // goes back to rest (the pointer stays put).
                        let _ = self.wire.actions(pointer(vec![move_to(self.pointer.0, self.pointer.1)]));
                    }
                }
                sent.map_err(|e| e.context(format!("mouse {action}")))?;
                let held: Vec<&str> = [(1u8, "left"), (2, "right"), (4, "middle")]
                    .iter()
                    .filter(|(b, _)| self.buttons & b != 0)
                    .map(|(_, n)| *n)
                    .collect();
                let mut state = self.state()?;
                state["mouse"] = json!({ "x": self.pointer.0, "y": self.pointer.1, "held": held });
                Ok(state)
            }
            Command::KeyDown { key } => {
                let value = key_value(key).map_err(|e| e.context("keydown"))?;
                if !self.keys.contains(&value) {
                    self.keys.push(value.clone());
                }
                self.act(
                    json!([{ "type": "key", "id": "keyboard", "actions": [{ "type": "keyDown", "value": value }] }]),
                )
                .map_err(|e| e.context("keydown"))?;
                Ok(json!({ "down": key }))
            }
            Command::KeyUp { key } => {
                let value = key_value(key).map_err(|e| e.context("keyup"))?;
                let sent = self.act(
                    json!([{ "type": "key", "id": "keyboard", "actions": [{ "type": "keyUp", "value": value }] }]),
                );
                self.keys.retain(|k| *k != value);
                if self.buttons == 0 && self.keys.is_empty() {
                    let _ = self.wire.actions(
                        json!([{ "type": "key", "id": "keyboard", "actions": [{ "type": "pause", "duration": 0 }] }]),
                    );
                }
                sent.map_err(|e| e.context("keyup"))?;
                Ok(json!({ "up": key }))
            }
            Command::Storage { area, action, key, value } => {
                let area = match area.as_deref().unwrap_or("local") {
                    "local" => "localStorage",
                    "session" => "sessionStorage",
                    other => bail!("storage takes local|session, got {other:?}"),
                };
                let js = match (action.as_deref().unwrap_or("get"), key, value) {
                    ("get", Some(_), _) => "(k) => A.getItem(k)",
                    ("get", None, _) => "() => Object.fromEntries(Object.entries(A))",
                    ("set", Some(_), Some(_)) => "(k, v) => (A.setItem(k, v), true)",
                    ("remove", Some(_), _) => "(k) => (A.removeItem(k), true)",
                    ("clear", _, _) => "() => (A.clear(), true)",
                    (other, ..) => bail!("storage: {other} needs a key (set: and a value)"),
                };
                self.call(&js.replace('A', area), json!([key, value])).map_err(|e| e.context("storage"))
            }
            Command::InitScript { source: Some(source), .. } => {
                self.wire.add_init_script(source).map_err(|e| e.context("init-script"))?;
                self.init_scripts.push(source.clone());
                Ok(json!({ "init_scripts": self.init_scripts.len() }))
            }
            Command::InitScript { source: None, clear: true } => {
                self.wire.clear_init_scripts().map_err(|e| e.context("init-script"))?;
                Ok(json!({ "removed": std::mem::take(&mut self.init_scripts).len() }))
            }
            Command::InitScript { source: None, clear: false } => {
                if self.init_scripts.is_empty() {
                    return Ok(json!("(no init scripts)"));
                }
                Ok(json!(self
                    .init_scripts
                    .iter()
                    .enumerate()
                    .map(|(i, src)| format!(
                        "{}: {}",
                        i + 1,
                        src.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(120).collect::<String>()
                    ))
                    .collect::<Vec<_>>()
                    .join("\n")))
            }
            Command::Set { what, values, scale, mobile, accuracy } if what == "viewport" => {
                if *mobile {
                    bail!("set viewport --mobile: not on the {} engine (a mobile viewport is Chrome's emulation); drop --mobile, or run it with --engine chrome", self.engine);
                }
                let plan = crate::emulate::plan("viewport", values, *scale, false, *accuracy, false)?;
                let size = match &plan.result["viewport"] {
                    Value::Array(wh) => {
                        Some((wh[0].as_f64().unwrap_or(0.0) as u32, wh[1].as_f64().unwrap_or(0.0) as u32))
                    }
                    _ => None,
                };
                self.size_page(size, *scale).map_err(|e| e.context("set viewport"))?;
                let v = self.call(VIEWPORT_SIZE, json!([]))?;
                Ok(match size {
                    Some(_) => json!({ "viewport": v, "scale": scale }),
                    None => json!({ "viewport": "default" }),
                })
            }
            Command::Network { n, filter, kind, failed, limit, clear, har, body_file, since } => {
                let all = self.wire.requests(*clear && n.is_none()).map_err(|e| e.context("network"))?;
                let started = self.wire.requests_note();
                let redirected = crate::cdp::logs::redirected(&all);
                if let Some(n) = n {
                    let r = all.iter().find(|r| r.n == *n).ok_or_else(|| match started {
                        Some(why) => anyhow!("network: no request #{n}: {why}"),
                        None => anyhow!("network: no request #{n} (older ones are dropped after 1000)"),
                    })?;
                    let mut r = r.clone();
                    let missing = self.post_data(&mut r).err();
                    let mut out = crate::cdp::logs::request_json(&r);
                    if let Some(e) = missing {
                        out["post_data"] = json!(format!("(unavailable: {e:#})"));
                    }
                    if let Some(next) = redirected.get(n) {
                        out["body"] = json!(crate::cdp::logs::redirect_body(*next));
                        return Ok(out);
                    }
                    match self.wire.response_body(&r.id) {
                        Ok((body, base64)) => {
                            crate::protocol::body_answer(&mut out, &body, base64, body_file.as_deref())?
                        }
                        Err(e) => out["body"] = json!(format!("(unavailable: {e:#})")),
                    }
                    return Ok(out);
                }
                let mut picked =
                    crate::cdp::logs::pick_requests(all, filter.as_deref(), kind.as_deref(), *failed, *since);
                if let Some(path) = har {
                    for r in &mut picked {
                        let _ = self.post_data(r);
                    }
                    let mut har = crate::cdp::logs::har(&picked, env!("CARGO_PKG_VERSION"));
                    // The bodies the browser still holds, as on Chrome (a
                    // redirect's none: the body under its id is its last hop's).
                    if let Some(entries) = har.pointer_mut("/log/entries").and_then(Value::as_array_mut) {
                        for (entry, r) in entries.iter_mut().zip(&picked) {
                            if r.status.is_none() || r.failed.is_some() || redirected.contains_key(&r.n) {
                                continue;
                            }
                            if let Ok((body, base64)) = self.wire.response_body(&r.id) {
                                let content = &mut entry["response"]["content"];
                                content["text"] = json!(body);
                                if base64 {
                                    content["encoding"] = json!("base64");
                                }
                            }
                        }
                    }
                    crate::protocol::write_private(path, &serde_json::to_vec_pretty(&har)?)
                        .with_context(|| format!("network --har {path}"))?;
                    let mut out = json!({ "har": path, "entries": picked.len() });
                    if let Some(why) = started {
                        out["note"] = json!(why);
                    }
                    return Ok(out);
                }
                let limit = limit.unwrap_or(100);
                if picked.len() > limit {
                    picked.drain(..picked.len() - limit);
                }
                if picked.is_empty() {
                    return Ok(json!(match started {
                        Some(why) => format!("(no requests yet: {why})"),
                        None => "(no requests)".into(),
                    }));
                }
                let url = self.url();
                let list = crate::cdp::logs::requests_text(&picked, &crate::protocol::origin_of(&url));
                Ok(json!(match started {
                    Some(why) => format!("{list}\n({why})"),
                    None => list,
                }))
            }
            Command::Downloads { dir: Some(dir), .. } => {
                let dir = std::path::Path::new(dir);
                std::fs::create_dir_all(dir).with_context(|| format!("downloads --dir {}", dir.display()))?;
                // Not `canonicalize`, as on Chrome (see `browser::download_dir`).
                let dir = std::path::absolute(dir).unwrap_or_else(|_| dir.to_path_buf());
                self.wire.set_downloads_dir(&dir).map_err(|e| e.context("downloads --dir"))?;
                Ok(json!({ "dir": dir.display().to_string() }))
            }
            Command::Downloads { clear, format, dir: None } => {
                let items = self.wire.downloads(*clear).map_err(|e| e.context("downloads"))?;
                Ok(crate::protocol::downloads_answer(&items, format.as_deref() == Some("json")))
            }
            Command::Set { what, values, accuracy, .. }
                if matches!(what.as_str(), "geo" | "geolocation" | "location") =>
            {
                let plan = crate::emulate::plan("geo", values, None, false, *accuracy, false)?;
                let coordinates = match &plan.result["geo"] {
                    Value::Array(at) => {
                        json!({ "latitude": at[0], "longitude": at[1], "accuracy": plan.result["accuracy"] })
                    }
                    _ => Value::Null,
                };
                let on = !coordinates.is_null();
                let params = json!({ "coordinates": coordinates });
                self.wire.emulate(bidi::GEO, params).map_err(|e| e.context(format!("set {what}")))?;
                let mut out = plan.result;
                if on && bidi::persons_browser(&self.wire.describe()) {
                    out["note"] = json!(bidi::GEO_ASKS);
                }
                Ok(out)
            }
            Command::Set { what, values, .. } if what == "device" => {
                // The viewport, its pixel ratio and the user agent: what
                // WebDriver BiDi emulates of a device. The user agent first:
                // classic WebDriver has none to set, and its refusal leaves
                // the viewport as it was; a device without one (a laptop)
                // and `off` touch it only to take back a device's.
                let d = crate::emulate::device_named(values)?;
                let ua = match crate::emulate::device_ua_step(d.map(|d| d.ua), self.ua_by_device) {
                    crate::emulate::UaStep::Set(ua) => Some(json!({ "userAgent": ua })),
                    crate::emulate::UaStep::Clear => Some(json!({ "userAgent": null })),
                    crate::emulate::UaStep::Keep => None,
                };
                if let Some(ua) = ua {
                    let set = !ua["userAgent"].is_null();
                    self.wire.emulate("emulation.setUserAgentOverride", ua).map_err(|e| e.context("set device"))?;
                    self.ua_by_device = set;
                }
                let Some(d) = d else {
                    self.size_page(None, None).map_err(|e| e.context("set device"))?;
                    return Ok(json!({ "device": "default" }));
                };
                self.size_page(Some((d.width, d.height)), Some(d.scale)).map_err(|e| e.context("set device"))?;
                let mut result = json!({ "device": d.name, "viewport": [d.width, d.height], "scale": d.scale });
                if d.mobile {
                    result["note"] = json!(format!(
                        "the {} engine sets the viewport, pixel ratio and user agent only: touch, \
                         <meta name=viewport> and a mobile layout are Chrome's emulation (--engine chrome)",
                        self.engine
                    ));
                }
                Ok(result)
            }
            Command::Set { what, values, .. } if crate::emulate::BIDI_SETTINGS.contains(&what.as_str()) => {
                let plan = crate::emulate::bidi_plan(what, values, self.engine)?;
                let ua = plan.method == "emulation.setUserAgentOverride";
                self.wire.emulate(plan.method, plan.params).map_err(|e| e.context(format!("set {what}")))?;
                if ua {
                    // `set ua`: the user's now, which no device takes back.
                    self.ua_by_device = false;
                }
                Ok(plan.result)
            }
            Command::Route { pattern: None, har: None, .. } => {
                let routes = self.wire.routes();
                if routes.is_empty() {
                    return Ok(json!("(no routes)"));
                }
                Ok(json!(routes
                    .iter()
                    .map(|r| format!("{} -> {} ({} hits)", r.pattern, r.action.describe(), r.hits))
                    .collect::<Vec<_>>()
                    .join("\n")))
            }
            Command::Route { .. } => {
                let route = crate::protocol::route_of(command)?;
                let (pattern, what) = (route.pattern.clone(), route.action.describe());
                self.wire.add_route(route).map_err(|e| e.context("route"))?;
                Ok(json!({ "route": pattern, "action": what }))
            }
            Command::Unroute { pattern } => {
                let removed = self.wire.remove_routes(pattern.as_deref()).map_err(|e| e.context("unroute"))?;
                Ok(json!({ "removed": removed }))
            }
            Command::Quit { .. } => {
                self.wire.close();
                Ok(json!({ "bye": true, "browser": "closed" }))
            }
            _ => Err(self.not_here(command)),
        }
    }
}

/// A page snapshot the printer could not print.
const UNPRINTABLE: &str = "ax: the page's snapshot could not be printed; the page may have changed the built-ins its reader uses: try `text`, or --engine chrome";

/// What `ax` prints, for the WebDriver engines.
#[derive(Clone, PartialEq)]
struct AxView {
    full_text: bool,
    all_refs: bool,
    limit: usize,
    /// The flat `[{ref, role, name, value?}]` list instead of the text.
    json_list: bool,
}

/// Roles the flat list leaves out: structure with nothing to act on or read.
const LIST_SKIP: &[&str] = &["generic", "none", "presentation", "InlineTextBox", "LineBreak", ""];

/// The flat list of a built tree's nodes (the serve protocol's original
/// `ax` answer).
/// What `ax` prints of a page's snapshot: the list (`Ok`), or the tree's
/// text (`Err`), from `root` down when given. As Chrome's read: the whole
/// tree is made only for the list or a scope, else the printer makes the
/// nodes it reaches; the clickable elements are read beside it, and the
/// tree is freed off the way to the answer.
fn print_snapshot(snap: &crate::cdp::snap::Snap, root: Option<u64>, opts: &AxView) -> Result<Result<Value, String>> {
    use crate::cdp::domax;
    let whole = opts.json_list || root.is_some() || !crate::cdp::page::lazy_build();
    let strings = domax::strings(snap);
    let (clicks, built, source) = std::thread::scope(|s| {
        let clicks = (!opts.json_list).then(|| s.spawn(|| crate::cdp::page::clickables_of(snap)));
        let (built, source) = match root {
            Some(r) => (domax::build_scoped(snap, r), None),
            None if whole => (domax::build(snap), None),
            None => (None, domax::Lazy::new(snap, &strings)),
        };
        (clicks.map(|c| c.join()), built, source)
    });
    if let Some(built) = built.as_ref().filter(|_| opts.json_list) {
        return Ok(Ok(flat_list(built, opts.limit)));
    }
    let clicks = match clicks {
        Some(Ok(clicks)) => clicks,
        // As a panic on this thread: the page's snapshot, not the session.
        _ => return Err(anyhow!(UNPRINTABLE)),
    };
    let (title, url) = match (&built, &source) {
        (Some(b), _) => (&b.title, &b.url),
        (None, Some(l)) => (&l.title, &l.url),
        (None, None) => return Err(anyhow!("ax: the snapshot has no document")),
    };
    let (origin, page) = crate::cdp::ax::origin_and_page(url);
    let header = format!("page {} {}", serde_json::to_string(title).unwrap_or_default(), crate::signin::bare(url));
    let render_opts = crate::cdp::ax::Options {
        full_text: opts.full_text,
        all_refs: opts.all_refs,
        limit: opts.limit,
        root_backend_id: root,
        origin,
        page,
        clicks,
        lazy_budget: None,
    };
    let rendered = match (&built, &source) {
        (Some(b), _) => crate::cdp::ax::render_nodes(&header, &b.nodes, &b.frames, &render_opts),
        (_, Some(l)) => crate::cdp::ax::render_source(&header, l, &render_opts),
        (None, None) => unreachable!(),
    };
    drop(source);
    std::thread::spawn(move || drop((built, render_opts)));
    Ok(Err(rendered.text))
}

fn flat_list(built: &crate::cdp::domax::Built, limit: usize) -> Value {
    let mut out = Vec::new();
    let nodes = built.nodes.iter().chain(built.frames.iter().flat_map(|f| f.nodes.iter()));
    for n in nodes.filter(|n| !n.ignored && !LIST_SKIP.contains(&&*n.role)) {
        let mut item = json!({ "ref": n.backend, "role": n.role, "name": n.name });
        if !n.value.is_empty() {
            item["value"] = json!(n.value);
        }
        out.push(item);
        if out.len() >= limit {
            break;
        }
    }
    Value::Array(out)
}

/// `text` within `max` bytes, cut at a character, with a mark when cut.
pub(crate) fn clip(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}… (+{} bytes)", &text[..end], text.len() - end)
}

/// Whether the snapshot's answer says it stopped at its node limit.
fn text_says_truncated(answer: &str) -> bool {
    answer.ends_with(",\"truncated\":true}}")
}

impl Driver {
    /// The entries logged since the last look, added to the kept ones:
    /// the newest [`CONSOLE_KEPT`], so a long session's log has a size.
    fn gather_console(&mut self) {
        let fresh = self.wire.console();
        self.console.extend(fresh);
        let over = self.console.len().saturating_sub(CONSOLE_KEPT);
        self.console.drain(..over);
    }

    /// A request's body from the browser, where its events said only that
    /// it had one (WebDriver BiDi), kept as the log keeps one: 16 KiB.
    fn post_data(&mut self, r: &mut crate::cdp::logs::Request) -> Result<()> {
        if r.post_data.is_none() && r.has_post_data {
            r.post_data = Some(crate::cdp::logs::kept_post_data(&self.wire.request_body(&r.id)?));
        }
        Ok(())
    }
}

impl Drop for Driver {
    fn drop(&mut self) {
        self.wire.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wrapped_answer_gives_its_value_or_its_error() {
        assert_eq!(ok_text(r#"{"ok":{"a":1}}"#).unwrap(), r#"{"a":1}"#);
        assert_eq!(ok_text(r#"{"ok":null}"#).unwrap(), "null");
        let e = ok_text(r##"{"err":"click: no element matches \"#x\""}"##).unwrap_err();
        assert!(format!("{e}").contains("no element"), "{e}");
        assert!(ok_text("not json").is_err());
    }

    #[test]
    fn a_lone_surrogate_in_a_page_answer_reads_as_the_replacement_character() {
        assert_eq!(page_value(&ok_text(r#"{"ok":"a\ud800b"}"#).unwrap()).unwrap(), "a\u{fffd}b");
        let e = ok_text(r#"{"err":"no \udc00 here"}"#).unwrap_err();
        assert!(format!("{e}").contains("no \u{fffd} here"), "{e}");
        assert_eq!(page_value(r#"["\ud83d\ude00"]"#).unwrap(), json!(["😀"]));
        assert!(page_value("[1,").is_err());
    }

    #[test]
    fn keys_map_to_webdriver_values_and_combos_hold_their_modifiers() {
        assert_eq!(key_value("Enter").unwrap(), "\u{E007}");
        assert_eq!(key_value("F5").unwrap(), "\u{E035}");
        assert_eq!(key_value("a").unwrap(), "a");
        assert!(key_value("Nope").is_err());
        let acts = press_actions("Control+a").unwrap();
        let list = acts[0]["actions"].as_array().unwrap();
        let kinds: Vec<&str> = list.iter().map(|a| a["type"].as_str().unwrap()).collect();
        assert_eq!(kinds, ["keyDown", "keyDown", "keyUp", "keyUp"]);
        assert_eq!(list[0]["value"], "\u{E009}");
        assert_eq!(list[3]["value"], "\u{E009}");
        assert_eq!(press_actions("+").unwrap()[0]["actions"][0]["value"], "+");
    }

    /// The page script's answer and the one before it (Chrome's style and
    /// bounds columns), read on one document, print the same `ax` in every
    /// view: `<name>.old.json` and `<name>.new.json` pairs in
    /// `NAVIGERA_WD_SNAP_PAIRS` (run with --ignored).
    #[test]
    #[ignore]
    fn the_page_scripts_formats_print_the_same() {
        let dir = std::env::var("NAVIGERA_WD_SNAP_PAIRS").expect("NAVIGERA_WD_SNAP_PAIRS");
        let mut olds: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.to_string_lossy().ends_with(".old.json"))
            .collect();
        olds.sort();
        assert!(!olds.is_empty(), "no pairs in {dir}");
        let views = [
            AxView { full_text: false, all_refs: false, limit: crate::protocol::DEFAULT_AX_LIMIT, json_list: false },
            AxView { full_text: true, all_refs: true, limit: 1_000_000, json_list: false },
            AxView { full_text: false, all_refs: false, limit: 1_000_000, json_list: true },
        ];
        for old in olds {
            let new = old.to_string_lossy().replace(".old.json", ".new.json");
            let read = |p: &str| crate::cdp::snap::Snap::from_page_json(&std::fs::read_to_string(p).unwrap()).unwrap();
            let (a, b) = (read(&old.to_string_lossy()), read(&new));
            for (k, v) in views.iter().enumerate() {
                let (x, y) = (print_snapshot(&a, None, v).unwrap(), print_snapshot(&b, None, v).unwrap());
                let size = match &x {
                    Ok(list) => list.to_string().len(),
                    Err(text) => text.len(),
                };
                if x != y {
                    let show = |v: &std::result::Result<Value, String>| match v {
                        Ok(list) => serde_json::to_string_pretty(list).unwrap_or_default(),
                        Err(text) => text.clone(),
                    };
                    let (sx, sy) = (show(&x), show(&y));
                    let at = sx.lines().zip(sy.lines()).position(|(p, q)| p != q).unwrap_or(0);
                    let near = |t: &str| t.lines().skip(at.saturating_sub(2)).take(6).collect::<Vec<_>>().join("\n");
                    panic!(
                        "{}: view {k} differs at line {}:\nold:\n{}\nnew:\n{}",
                        old.display(),
                        at + 1,
                        near(&sx),
                        near(&sy)
                    );
                }
                eprintln!("{}: view {k} same ({size} B)", old.display());
            }
        }
    }

    #[test]
    fn the_engines_are_named_from_the_config() {
        let mut c = SessionConfig { engine: "firefox".into(), ..SessionConfig::default() };
        assert!(wanted(&c));
        assert_eq!(engine_name(&c), "firefox");
        c.engine = "chrome".into();
        assert!(!wanted(&c));
        c.webdriver = Some("http://127.0.0.1:4444".into());
        assert!(wanted(&c));
        assert_eq!(engine_name(&c), "webdriver");
    }
}
