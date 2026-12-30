//! `vitals`: the current document's web vitals as the browser measured
//! them. Nothing is injected beforehand: every number comes from the
//! performance entries Chrome buffers for each document, read in one
//! evaluation.
//!
//! INP comes from the browser's buffer of event timings, which keeps every
//! interaction of 104 ms or more (the Event Timing spec's buffering
//! threshold). An INP of 104 ms or more is therefore exact; when the
//! page's interactions were all quicker, it is reported as under 104 ms
//! (`inp: null`, `inp_under_ms: 104`) rather than guessed.

use std::time::{Duration, Instant};

use serde_json::{json, Value};

/// Google's thresholds (good up to the first, poor from the second).
const THRESHOLDS: &[(&str, f64, f64)] = &[
    ("ttfb", 800.0, 1800.0),
    ("fcp", 1800.0, 3000.0),
    ("lcp", 2500.0, 4000.0),
    ("cls", 0.1, 0.25),
    ("inp", 200.0, 500.0),
];

/// The browser buffers event timings of this many ms or more.
pub const INP_BUFFERED_MS: f64 = 104.0;

/// What the page is about to draw, which the browser has no numbers for yet.
/// A page is loaded a frame or two before the browser has painted it, and an
/// entry for the largest thing comes only then: right after `goto`, a page
/// whose picture took 1.5 s had an `lcp` of 20 ms, that of the line above it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Coming {
    /// Its first paint.
    Paint,
    /// A picture in view that is still loading.
    Picture,
    /// A font: until it is there, the browser may leave its text out.
    Font,
    /// A picture in view that is there and larger than what `lcp` names.
    Drawing,
    /// Something it loaded a moment ago.
    Frame,
}

impl Coming {
    fn of(v: &Value) -> Option<Coming> {
        match v["coming"].as_str()? {
            "paint" => Some(Coming::Paint),
            "picture" => Some(Coming::Picture),
            "font" => Some(Coming::Font),
            "drawing" => Some(Coming::Drawing),
            _ => Some(Coming::Frame),
        }
    }

    /// How long it is waited for, at most, as [`LOOK_COUNTS`] counts. The
    /// first paint came after 13 ms at the median and 42 ms on a busy
    /// machine; a page that stays empty costs this much. The browser leaves
    /// some pictures out (one that fills the whole view, one of a single
    /// colour), so a drawn one is not waited for long.
    fn at_most(self) -> Duration {
        match self {
            Coming::Paint => Duration::from_secs(1),
            Coming::Picture | Coming::Font => MOST,
            Coming::Drawing => Duration::from_millis(500),
            Coming::Frame => Duration::from_millis(100),
        }
    }
}

/// How long `vitals` waits in all, as a read does for the page's data. A page
/// can start on the next picture as soon as one is there (a camera's), so no
/// single wait may start over for good.
const MOST: Duration = Duration::from_secs(3);

/// How a note ends that names what the page still waits for.
const AGAIN: &str = "`lcp` and `cls` can still grow: `vitals` again";
/// The same after a click or a key, when the browser has closed its list of
/// the largest things.
const AGAIN_CLS: &str = "`cls` can still grow: `vitals` again";

/// Between two looks at a page that is about to paint: one frame.
const LOOK: Duration = Duration::from_millis(16);

/// What one look adds to a wait, at most, however long it took. A browser on
/// a machine that is slow or stands still draws late too, and by the clock
/// the wait would be over before it had drawn anything.
const LOOK_COUNTS: Duration = Duration::from_millis(32);

/// The vitals, read ([`JS`]) until nothing that the page is about to draw can
/// change them any more. Looked at from here, not by a timer in the page: a
/// page can have a clock of its own (`clock`, a test's fake one). `pictures`
/// are the addresses that the page is loading a picture from: a page knows
/// the state of its `<img>`s only, not that of a background.
pub fn read<E>(evaluate: impl FnMut(&str) -> Result<Value, E>, pictures: impl Fn() -> Vec<String>) -> Result<Value, E> {
    let asked = Instant::now();
    read_by(evaluate, pictures, || asked.elapsed(), std::thread::sleep)
}

/// [`read`] with a clock, the time since it was asked, and a way to `pause`.
fn read_by<E>(
    mut evaluate: impl FnMut(&str) -> Result<Value, E>,
    pictures: impl Fn() -> Vec<String>,
    clock: impl Fn() -> Duration,
    pause: impl Fn(Duration),
) -> Result<Value, E> {
    let (mut waited, mut looked, mut was) = (Duration::ZERO, Duration::ZERO, None);
    // A picture that only [`SHOWN`] sees, until it is the largest.
    let mut other: Option<String> = None;
    // The `lcp` while a font was on its way, until its text is drawn.
    let mut unlettered: Option<Value> = None;
    loop {
        let mut v = evaluate(JS)?;
        let mut coming = Coming::of(&v);
        if coming == Some(Coming::Font) {
            unlettered = Some(v["lcp"].clone());
        }
        if coming.is_none_or(|c| c == Coming::Frame) {
            let urls = pictures();
            let shown = if urls.is_empty() {
                Value::Null
            } else {
                evaluate(&format!("({SHOWN})({}, {}, {})", json!(urls), v["largest"][0], v["largest"][1]))?
            };
            if let Some(url) = shown.as_str() {
                (coming, other) = (Some(Coming::Picture), Some(url.to_string()));
                v["picture"] = shown;
            } else if v["settled"] != true
                && (other.as_deref().is_some_and(|url| v["largest"][1] != url)
                    || unlettered.as_ref().is_some_and(|lcp| *lcp == v["lcp"]))
            {
                coming = Some(Coming::Drawing);
            }
        }
        let now = clock();
        waited = if coming == was { waited + (now - looked).min(LOOK_COUNTS) } else { Duration::ZERO };
        (looked, was) = (now, coming);
        if coming.is_none_or(|c| waited >= c.at_most()) || now >= MOST {
            return Ok(finish(v));
        }
        pause(LOOK);
    }
}

/// Which of the pictures `urls` an element in view is about to show, on more
/// than `size` pixels: the first, or null. What [`JS`] doesn't look at, which
/// are a style's pictures, a video's poster, an SVG's `<image>`, and all of
/// it and the `<img>`s in shadow roots. One that fills the view doesn't
/// count, nor does the next one of a camera, in the place of the one that is
/// the largest now (`largest`, its address).
const SHOWN: &str = crate::page_js!(
    r#"(urls, size, largest) => {
  const path = (u) => u.split(/[?#]/)[0];
  const visible = (el) => !el.checkVisibility || el.checkVisibility({ opacityProperty: true, visibilityProperty: true });
  const find = (root) => {
    for (const el of root.querySelectorAll(root === document ? 'body, body *' : '*')) {
      const inner = el.shadowRoot && find(el.shadowRoot);
      if (inner) return inner;
      const r = el.getBoundingClientRect();
      const wide = Math.min(r.right, innerWidth) - Math.max(r.left, 0), high = Math.min(r.bottom, innerHeight) - Math.max(r.top, 0);
      if (wide >= innerWidth && high >= innerHeight) continue;
      if (root !== document && el.localName === 'img' && !el.complete) {
        // Its size may not be known before it is there.
        const url = urls.find((u) => u === (el.currentSrc || el.src));
        if (!url || !el.getClientRects().length || wide < 0 || high < 0) continue;
        const box = r.width > 9 && r.height > 9;
        if (box && (wide * high <= size || (size > 9999 && path(largest) === path(url)))) continue;
        return url;
      }
      if (wide <= 0 || high <= 0 || wide * high <= size) continue;
      let drawn = '';
      for (const part of ['', '::before', '::after']) {
        const s = getComputedStyle(el, part);
        if (!part || s.content !== 'none') drawn += s.backgroundImage + s.content;
      }
      const image = el.localName === 'image' && el.href && el.href.baseVal ? new URL(el.href.baseVal, document.baseURI).href : '';
      const url = urls.find((u) => el.poster === u || image === u || drawn.includes('"' + u + '"'));
      if (url && visible(el)) return url;
    }
    return null;
  };
  return find(document);
}"#
);

/// Reads the vitals in one evaluation; [`read`] looks until they stand and rates them.
pub const JS: &str = crate::page_js!(
    r#"(() => {
  const take = (type, extra) => {
    try {
      const o = new PerformanceObserver(() => {});
      o.observe(Object.assign({ type, buffered: true }, extra || {}));
      const got = o.takeRecords();
      o.disconnect();
      return got;
    } catch (_) { return []; }
  };
  const ms = (n) => (n == null ? null : Math.round(n * 10) / 10);
  // A short CSS selector that finds the element, for --selector.
  const sel = (el) => {
    if (el && el.nodeType === 3) el = el.parentElement;
    if (!el || el.nodeType !== 1) return null;
    const one = (e) => {
      if (e.id && /^[A-Za-z][\w-]*$/.test(e.id)) return '#' + e.id;
      let s = e.localName;
      const cls = [...e.classList].filter((c) => /^[A-Za-z_][\w-]*$/.test(c)).slice(0, 2);
      if (cls.length) s += '.' + cls.join('.');
      const p = e.parentElement;
      if (p) {
        const same = [...p.children].filter((c) => c.localName === e.localName);
        if (same.length > 1) s += ':nth-of-type(' + (same.indexOf(e) + 1) + ')';
      }
      return s;
    };
    let path = one(el);
    for (let e = el.parentElement, i = 0; e && i < 4; e = e.parentElement, i++) {
      try { if (document.querySelectorAll(path).length === 1) break; } catch (_) { break; }
      if (e === document.body || e === document.documentElement) break;
      path = one(e) + ' > ' + path;
    }
    return path;
  };
  const nav = performance.getEntriesByType('navigation')[0];
  const out = { url: location.href };
  out.ttfb = nav ? ms(nav.responseStart) : null;
  const fcp = performance.getEntriesByName('first-contentful-paint')[0];
  out.fcp = fcp ? ms(fcp.startTime) : null;
  const lcps = take('largest-contentful-paint');
  const lcp = lcps[lcps.length - 1];
  out.lcp = lcp ? ms(lcp.startTime) : null;
  out.largest = lcp ? [lcp.size, lcp.url] : [0, ''];
  if (lcp) out.lcp_element = sel(lcp.element) || lcp.url || null;
  // After a click or a key the browser adds no `lcp`.
  out.settled = performance.interactionCount > 0;
  // What is still to be drawn, see `Coming`. A tab in the background never
  // paints.
  const has = (type) => (PerformanceObserver.supportedEntryTypes || []).includes(type);
  const coming = () => {
    if (document.visibilityState !== 'visible' || !has('paint')) return null;
    const now = performance.now(), lists = has('largest-contentful-paint');
    if (!fcp || (!lcp && lists && now - fcp.startTime < 100)) return 'paint';
    const loaded = nav ? nav.loadEventEnd : 0, ended = new Map();
    let there = loaded;
    for (const f of performance.getEntriesByType('resource')) {
      ended.set(f.name, f.responseEnd);
      if (f.initiatorType !== 'beacon') there = Math.max(there, f.responseEnd);
    }
    let drawing = false;
    for (const img of document.images) {
      if (!img.currentSrc && !img.src) continue;
      const r = img.getBoundingClientRect();
      if (!img.getClientRects().length || r.bottom < 0 || r.right < 0 || r.top > innerHeight || r.left > innerWidth) continue;
      const wide = Math.min(r.right, innerWidth) - Math.max(r.left, 0), high = Math.min(r.bottom, innerHeight) - Math.max(r.top, 0);
      const full = wide >= innerWidth && high >= innerHeight;
      const counted = Math.max(0, ...lcps.map((e) => (e.element === img ? e.size : 0)));
      if (!img.complete) {
        // The next picture in the place of one that is counted (a camera's),
        // unless that one was a small stand-in, changes nothing. Nor does
        // one that is no larger than what is counted, such as an icon or a
        // pixel that counts a visit, once its size is known: from its style,
        // or from the picture that stays there meanwhile.
        const map = img.computedStyleMap && img.computedStyleMap();
        const set = (side) => map ? String(map.get(side)) !== 'auto' : img.hasAttribute(side) || img.style[side];
        const known = (set('width') && set('height')) || (r.width > 9 && r.height > 9);
        if (counted > 9999) continue;
        if (known && (full || Math.floor(wide) * Math.floor(high) <= (lcp ? lcp.size : 4))) continue;
        out.picture = img.currentSrc || img.src;
        return 'picture';
      }
      // Is it to be the largest? The browser doesn't count one that fills
      // the view, nor one that is transparent.
      if (full || counted || !lists || now - Math.max(loaded, ended.get(img.currentSrc) || 0) > 500) continue;
      if (Math.min(wide * high, img.naturalWidth * img.naturalHeight) <= (lcp ? lcp.size : 0)) continue;
      if (img.checkVisibility && !img.checkVisibility({ opacityProperty: true, visibilityProperty: true })) continue;
      drawing = true;
    }
    const font = document.fonts && document.fonts.status === 'loading' && [...document.fonts].find((f) => f.status === 'loading');
    if (font) {
      out.font = font.family;
      return 'font';
    }
    if (drawing && !out.settled) return 'drawing';
    return now - there < 50 && !(lcp && lcp.startTime >= there) ? 'frame' : null;
  };
  out.coming = coming();
  out.load = nav && nav.loadEventEnd > 0 ? ms(nav.loadEventEnd) : null;
  // CLS: the largest session window (gaps under 1 s, at most 5 s long) of
  // shifts that no input caused.
  let best = 0, bestWindow = [], sum = 0, first = 0, last = 0, win = [];
  for (const e of take('layout-shift').filter((e) => !e.hadRecentInput)) {
    if (sum && (e.startTime - last > 1000 || e.startTime - first > 5000)) { sum = 0; win = []; }
    if (!sum) first = e.startTime;
    sum += e.value; last = e.startTime; win.push(e);
    if (sum > best) { best = sum; bestWindow = win.slice(); }
  }
  out.cls = Math.round(best * 10000) / 10000;
  if (best > 0) {
    const moved = [];
    for (const e of bestWindow.slice().sort((a, b) => b.value - a.value)) {
      for (const s of e.sources || []) {
        const p = sel(s.node);
        if (p && !moved.includes(p)) moved.push(p);
      }
    }
    out.cls_elements = moved.slice(0, 3);
  }
  // INP: the slowest interaction, one in 50 left out (the 98th percentile).
  // An interaction's time is its longest event's; it is named by the event
  // whose handlers ran longest, where the time went.
  const slowest = new Map();
  const busy = (e) => e.processingEnd - e.processingStart;
  for (const e of take('event', { durationThreshold: 16 })) {
    if (!e.interactionId) continue;
    const had = slowest.get(e.interactionId);
    if (!had) slowest.set(e.interactionId, { duration: e.duration, by: e });
    else {
      had.duration = Math.max(had.duration, e.duration);
      if (busy(e) > busy(had.by)) had.by = e;
    }
  }
  const kept = [...slowest.values()].sort((a, b) => b.duration - a.duration);
  const count = typeof performance.interactionCount === 'number' ? Math.max(performance.interactionCount, kept.length) : kept.length;
  out.interactions = count;
  const at = Math.floor(count / 50);
  if (at < kept.length) {
    const e = kept[at];
    out.inp = e.duration;
    out.inp_event = e.by.name;
    out.inp_element = sel(e.by.target);
  } else {
    out.inp = null;
  }
  return out;
})()"#
);

/// Takes what [`read`] gave up on out of `v`: how a note ends that names what
/// the page still waits for, and one that names it, if it is a picture or a
/// font.
pub fn late(v: &mut Value) -> (&'static str, Option<String>) {
    let Some(v) = v.as_object_mut() else { return (AGAIN, None) };
    let again = if v.remove("settled") == Some(Value::Bool(true)) { AGAIN_CLS } else { AGAIN };
    let (picture, font) = (v.remove("picture"), v.remove("font"));
    let named = |what: &str, name: &Value| {
        let name: String = name.as_str()?.chars().take(80).collect();
        Some(format!("{what}: {name}; {again}"))
    };
    let picture = picture.and_then(|url| named("still loading", &url));
    (again, picture.or_else(|| font.and_then(|family| named("a font is still loading", &family))))
}

/// Adds what the page can't say: how each number rates, and that an INP
/// the browser didn't keep is under its buffering threshold.
fn finish(mut v: Value) -> Value {
    if let Some(v) = v.as_object_mut() {
        v.remove("coming");
        v.remove("largest");
    }
    let interactions = v["interactions"].as_u64().unwrap_or(0);
    if v["inp"].is_null() && interactions > 0 {
        v["inp_under_ms"] = json!(INP_BUFFERED_MS);
    }
    let mut rating = serde_json::Map::new();
    for (name, good, poor) in THRESHOLDS {
        let r = match v[*name].as_f64() {
            Some(n) => rate(n, *good, *poor),
            // Every interaction was quicker than 104 ms: good.
            None if *name == "inp" && interactions > 0 => "good",
            None => continue,
        };
        rating.insert(name.to_string(), json!(r));
    }
    v["rating"] = Value::Object(rating);
    v
}

fn rate(n: f64, good: f64, poor: f64) -> &'static str {
    if n <= good {
        "good"
    } else if n <= poor {
        "needs-improvement"
    } else {
        "poor"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rates_by_googles_thresholds() {
        let v = finish(
            json!({"ttfb": 120.0, "fcp": 1900.0, "lcp": 4200.0, "cls": 0.1, "inp": 230.0, "interactions": 3, "load": 900.0}),
        );
        assert_eq!(
            v["rating"],
            json!({"ttfb": "good", "fcp": "needs-improvement", "lcp": "poor", "cls": "good", "inp": "needs-improvement"})
        );
        assert!(v.get("inp_under_ms").is_none());
    }

    /// Reads vitals from `looks`, the last one again and again.
    fn read_looks(looks: &[Value], pictures: &[&[&str]]) -> (Value, usize) {
        read_slow_looks(looks, pictures, |_| 0)
    }

    /// The same, where the look number n takes `slow(n)` ms, on a clock of
    /// its own: the machine that runs the test can be slow too.
    fn read_slow_looks(looks: &[Value], pictures: &[&[&str]], slow: impl Fn(usize) -> u64) -> (Value, usize) {
        let (at, asked) = (std::cell::Cell::new(0), std::cell::Cell::new(0));
        let clock = std::cell::Cell::new(Duration::ZERO);
        let look = |js: &str| {
            if js != JS {
                let shown = js.contains("http://x.test/pic").then_some("http://x.test/pic");
                return Ok::<_, ()>(json!(shown));
            }
            at.set(at.get() + 1);
            clock.set(clock.get() + Duration::from_millis(slow(at.get())));
            Ok(looks[(at.get() - 1).min(looks.len() - 1)].clone())
        };
        let urls = || {
            asked.set(asked.get() + 1);
            pictures
                .get(asked.get() - 1)
                .map(|urls| urls.iter().map(|url| url.to_string()).collect())
                .unwrap_or_default()
        };
        let read = read_by(look, urls, || clock.get(), |pause| clock.set(clock.get() + pause));
        (read.unwrap(), at.get())
    }

    #[test]
    fn a_background_is_waited_for_until_it_is_drawn() {
        let was = json!({"lcp": 20.0, "coming": null, "largest": [900, ""]});
        let drawn = json!({"lcp": 700.0, "coming": null, "largest": [9000, "http://x.test/pic"]});
        // On its way twice, there but not drawn yet, drawn.
        let looks = [was.clone(), was.clone(), was.clone(), drawn];
        let loading: &[&[&str]] = &[&["http://x.test/pic"], &["http://x.test/pic"]];
        assert_eq!(read_looks(&looks, loading), (json!({"lcp": 700.0, "rating": {"lcp": "good"}}), 4));
        // Nothing in view shows this one.
        assert_eq!(read_looks(&looks, &[&["http://x.test/dot"]]).1, 1);
    }

    /// On a slow machine the text comes many frames after its font.
    #[test]
    fn a_text_is_waited_for_until_it_is_drawn_in_its_font() {
        let loading = json!({"lcp": 36.0, "coming": "font", "font": "Late"});
        let there = json!({"lcp": 36.0, "coming": null});
        let drawn = json!({"lcp": 780.0, "coming": null});
        let mut looks = vec![loading];
        looks.extend(std::iter::repeat_n(there, 12));
        looks.push(drawn);
        let all = (json!({"lcp": 780.0, "rating": {"lcp": "good"}}), 14);
        assert_eq!(read_looks(&looks, &[]), all);
        // Each look takes three frames there, or it stood still for a while.
        assert_eq!(read_slow_looks(&looks, &[], |_| 50), all);
        assert_eq!(read_slow_looks(&looks, &[], |n| if n == 3 { 700 } else { 0 }), all);
    }

    /// Something new to wait for at every look, as long as one looks.
    #[test]
    fn the_wait_ends_on_a_page_that_never_stands_still() {
        let looks: Vec<Value> =
            (0..1000).map(|n| json!({"lcp": 20.0, "coming": (["picture", "frame"][n % 2]), "picture": "a"})).collect();
        // Three seconds of looks, 16 ms apart.
        assert_eq!(read_looks(&looks, &[]).1, 189);
    }

    #[test]
    fn an_inp_the_browser_did_not_keep_is_under_its_threshold() {
        let v = finish(json!({"lcp": null, "cls": 0.0, "inp": null, "interactions": 2}));
        assert_eq!(v["inp_under_ms"], 104.0);
        assert_eq!(v["rating"], json!({"cls": "good", "inp": "good"}));
        // No interaction yet: nothing to say about INP.
        let v = finish(json!({"cls": 0.0, "inp": null, "interactions": 0}));
        assert!(v.get("inp_under_ms").is_none() && v["rating"].get("inp").is_none());
    }
}
