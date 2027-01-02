//! The time navigera's own scripts wait by, in a page that may have
//! replaced the browser's. A test clock in the page (`@sinonjs/fake-timers`,
//! or one like Playwright's) puts timers, frames and a date in place that
//! stand still until the test moves them. A script of navigera's that waited
//! by those waited for ever, and a click on such a page ended in the
//! command's time limit.

/// A function of no arguments that gives the window's timers (`st`, `ct`,
/// `si`, `ci`), frames (`raf`), and `D.now` and `P.now`, each the
/// browser's. One that the page has replaced doesn't read as the browser's
/// does: its code is in the text, and a bound function or a proxy has no
/// name there. In place of a replaced one comes what the test clocks leave.
/// For a timer, a signal that aborts by itself (`AbortSignal.timeout`), or
/// a task with a delay: some clocks take the one, some the other. For the
/// time, when a `PerformanceMark` is made, or the time stamp of an event
/// (some take that). For a frame, the first report of an
/// `IntersectionObserver`, which comes with the next one. Where none of the
/// browser's is left, it is the page's: so on Obscura, which makes all its
/// timers of the page's `setTimeout`. `si` and `ci` are the page's in any
/// case: navigera waits by neither.
macro_rules! real_time {
    () => {
        r#"() => {
    const w = window;
    // navigera's own `clock` keeps them.
    if (w.__nvClock) return w.__nvClock.T;
    const E = w.Event, M = w.PerformanceMark, D = w.Date, P = w.performance, dn = D.now, pn = P.now, text = Function.prototype.toString;
    const own = (f, name) => {
        try { return new RegExp('^function ' + name + '\\(\\) \\{\\s*\\[native code\\]').test(text.call(f)); } catch (_) { return false; }
    };
    const stamp = own(M, 'PerformanceMark') ? () => new M('').startTime : () => new E('').timeStamp;
    const { setTimeout: st, clearTimeout: ct, setInterval: si, clearInterval: ci, requestAnimationFrame: raf } = w;
    const t = { st: (...a) => st.apply(w, a), ct: (k) => ct.call(w, k), si: (...a) => si.apply(w, a), ci: (k) => ci.call(w, k),
        raf: (f) => raf.call(w, f), D: { now: own(dn, 'now') ? () => dn.call(D) : stamp }, P: { now: own(pn, 'now') ? () => pn.call(P) : stamp } };
    if (!own(st, 'setTimeout')) {
        const A = w.AbortSignal, s = w.scheduler, set = new Set();
        const after = A && own(A.timeout, 'timeout') ? A.timeout : null, post = s && own(s.postTask, 'postTask') ? s.postTask : null;
        if (after || post) {
            t.st = (f, ms, ...a) => {
                const k = { go: () => { if (set.delete(k)) f.apply(w, a); } };
                ms = Math.min(Math.max(0, Number(ms) || 0), 2147483647);
                set.add(k);
                if (after) { k.s = after.call(A, ms); k.s.onabort = k.go; } else post.call(s, k.go, { delay: ms });
                return k;
            };
            t.ct = (k) => { if (!set.delete(k)) ct.call(w, k); };
        }
    }
    const I = w.IntersectionObserver, root = document.documentElement;
    if (root && !own(raf, 'requestAnimationFrame') && own(I, 'IntersectionObserver'))
        t.raf = (f) => { const o = new I(() => { o.disconnect(); f(stamp()); }); o.observe(root); };
    return t;
}"#
    };
}

/// `__nvT`: what [`real_time!`] gives, as the document's first action kept
/// it (`__nvMut.T`, see `SETTLE_ARM`), else as it is now.
macro_rules! own_time {
    () => {
        concat!(
            "const __nvReal = ",
            $crate::cdp::own_time::real_time!(),
            ", __nvT = (window.__nvMut && window.__nvMut.T) || __nvReal();\n"
        )
    };
}

pub(crate) use real_time;

/// First in a function that also runs a person's own code: `__nvT` only, so
/// that this code sees the page's time.
pub const KEPT: &str = crate::page_js!(own_time!());

/// `DEEP`, whose `wake` goes by [`KEPT`]'s time, for a script that starts
/// with it.
pub fn deep() -> String {
    format!("(({{ st: setTimeout, ct: clearTimeout, P: performance }}) => {})(__nvT)", super::page::DEEP)
}

/// First in a function of navigera's own that waits: the browser's
/// `setTimeout`, `clearTimeout` and `requestAnimationFrame`, and a `Date`
/// and a `performance` that have `now` only.
pub const OWN: &str = crate::page_js!(concat!(
    own_time!(),
    "const { st: setTimeout, ct: clearTimeout, raf: requestAnimationFrame, D: Date, P: performance } = __nvT;
"
));
