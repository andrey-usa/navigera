//! A tab that a page opens (`target=_blank`, `window.open`) has the
//! session's settings from its first request, and no session waits for
//! another's tab (`tests/fixtures/newtab_site.py`).

use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

use serde_json::{json, Value};

fn chrome() -> bool {
    let found = navigera::browser::resolve_executable_for(None, true).is_some();
    assert!(
        found || std::env::var_os("NAVIGERA_REQUIRE_BROWSER").is_none(),
        "NAVIGERA_REQUIRE_BROWSER is set but no Chrome/Chromium was found"
    );
    found
}

/// Moli's binary: `$MOLI_BIN`, else `moli` on PATH.
fn moli() -> bool {
    let named = std::env::var_os("MOLI_BIN").map(PathBuf::from).is_some_and(|p| p.is_file());
    let found = named
        || std::env::var_os("PATH").is_some_and(|path| std::env::split_paths(&path).any(|d| d.join("moli").is_file()));
    assert!(
        found || std::env::var_os("NAVIGERA_REQUIRE_MOLI").is_none(),
        "NAVIGERA_REQUIRE_MOLI is set but no moli binary was found"
    );
    found
}

struct Site {
    child: Child,
    base: String,
}

impl Drop for Site {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Site {
    fn start() -> Option<Site> {
        let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/newtab_site.py");
        let python = if cfg!(windows) { "python" } else { "python3" };
        let mut child = Command::new(python).arg(script).stdout(Stdio::piped()).spawn().ok()?;
        let mut line = String::new();
        BufReader::new(child.stdout.take()?).read_line(&mut line).ok()?;
        Some(Site { child, base: line.trim().strip_prefix("LISTENING ")?.to_string() })
    }

    /// The same server under its other name: another site.
    fn other(&self) -> String {
        self.base.replace("127.0.0.1", "localhost")
    }

    /// The page requests since the last look.
    fn seen(&self) -> Vec<String> {
        let body = ureq::get(format!("{}/log", self.base)).call().unwrap().body_mut().read_to_string().unwrap();
        serde_json::from_str(&body).unwrap()
    }
}

struct Session {
    dir: tempfile::TempDir,
    /// Its commands to the browser are kept.
    traced: bool,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.run(&["quit"]);
    }
}

impl Session {
    fn start(args: &[&str]) -> Session {
        Session::with(args, false)
    }

    fn with(args: &[&str], traced: bool) -> Session {
        let s = Session { dir: tempfile::tempdir().unwrap(), traced };
        s.ok(&[&["start"], args].concat());
        s
    }

    /// How often it asked for new tabs to be held.
    fn holds(&self) -> usize {
        let sent = std::fs::read_to_string(self.dir.path().join("sent.jsonl")).unwrap();
        sent.lines()
            .filter(|line| line.contains("Navigera.holdNewTabs") || line.contains("Target.setAutoAttach"))
            .count()
    }

    fn run(&self, args: &[&str]) -> (bool, Value) {
        let mut command = Command::new(env!("CARGO_BIN_EXE_navigera"));
        command.arg("--session").arg(self.dir.path().join("s.sock")).args(args);
        command.env("NAVIGERA_OUTPUT", "json").stdin(Stdio::null());
        if self.traced {
            command.env("NAVIGERA_CDP_TRACE", self.dir.path().join("sent.jsonl"));
        }
        let out = command.output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        let said = || panic!("{args:?}: {text}{}", String::from_utf8_lossy(&out.stderr));
        (out.status.success(), serde_json::from_str(text.trim()).unwrap_or_else(|_| said()))
    }

    fn ok(&self, args: &[&str]) -> Value {
        let (success, r) = self.run(args);
        assert!(success, "{args:?} failed: {r}");
        r["result"].clone()
    }

    /// A file for `state load`: something in the other site's localStorage.
    fn stored(&self, site: &Site) -> String {
        let file = self.dir.path().join("state.json");
        let items = json!([{ "name": "stored", "value": "yes" }]);
        let origins = json!([{ "origin": site.other(), "localStorage": items }]);
        std::fs::write(&file, json!({ "cookies": [], "origins": origins }).to_string()).unwrap();
        file.display().to_string()
    }

    /// Settings of every kind that a page can see.
    fn set_all(&self, site: &Site) {
        let stored = self.stored(site);
        for setting in [
            &["set", "headers", r#"{"X-Mine": "1"}"#][..],
            &["set", "ua", "Mine/1.0"],
            &["set", "locale", "de-DE"],
            &["set", "timezone", "Asia/Tokyo"],
            &["set", "media", "dark"],
            &["set", "viewport", "700", "500"],
            &["init-script", "window.mine = (window.mine ?? 0) + 1; document.mine = 'document'"],
            &["clock", "install", "--time", "2001-02-03T04:05:06Z"],
            &["state", "load", &stored],
        ] {
            self.ok(setting);
        }
    }

    /// What the page in the tab a click opens had when its script ran.
    fn opened(&self, by: &str) -> Value {
        self.ok(&["click", "--text", by]);
        self.ok(&["wait", "--text", "Page"]);
        self.first()
    }

    fn first(&self) -> Value {
        serde_json::from_str(self.ok(&["eval", "first.textContent"]).as_str().unwrap()).unwrap()
    }
}

/// `set locale de-DE`: number formats, the page's languages, the header.
const GERMAN: &str = "de-DE de-DE,de de-DE,de;q=0.9";

/// What the page of [`Session::set_all`] sees, with `stored` in its
/// localStorage.
fn all(stored: Value) -> Value {
    json!({
        "header": "1", "script": true, "zone": "Asia/Tokyo", "locale": GERMAN, "clock": true, "dark": true, "width": 700,
        "agent": "Mine/1.0", "stored": stored,
    })
}

fn every_setting_is_there(site: &Site, start: &[&str]) {
    let s = Session::start(start);
    s.set_all(site);
    for by in ["link", "open", "other", "noopener", "from the frame"] {
        s.ok(&["goto", &site.base]);
        let stored = if by == "other" { json!("yes") } else { Value::Null };
        assert_eq!(s.opened(by), all(stored), "{start:?}, {by}");
        // Chrome keeps the blank page's window for a page of the opener's
        // site: the script runs in that page's document too.
        let runs = if by == "open" && !start.contains(&"moli") { 2 } else { 1 };
        assert_eq!(s.ok(&["eval", "[window.mine, document.mine]"]), json!([runs, "document"]), "{start:?}, {by}");
        let name = if by == "from the frame" { "frame" } else { by };
        assert_eq!(site.seen(), [format!("/page?{name} 1 Mine/1.0 nobody")], "{start:?}, {by}");
        // The tab goes on as any other: its next page has them once too.
        s.ok(&["goto", &format!("{}/page?next", site.base)]);
        assert_eq!(s.ok(&["eval", "window.mine"]), 1, "{start:?}, {by}");
        site.seen();
        s.ok(&["tab-close"]);
    }
}

#[test]
fn the_first_page_of_a_new_tab_has_every_setting() {
    let Some(site) = chrome().then(Site::start).flatten() else { return };
    every_setting_is_there(&site, &[]);
    every_setting_is_there(&site, &["--own-browser"]);
}

#[test]
fn the_first_page_of_a_new_tab_has_every_setting_on_moli() {
    let Some(site) = moli().then(Site::start).flatten() else { return };
    every_setting_is_there(&site, &["--engine", "moli"]);
}

/// Each setting reaches a new tab alone. Turned off, it is gone: from that
/// tab, and from the next.
#[test]
fn each_setting_comes_and_goes_alone() {
    let Some(site) = chrome().then(Site::start).flatten() else { return };
    let s = Session::start(&[]);
    let stored = s.stored(&site);
    s.ok(&["goto", &site.base]);
    let plain = s.opened("other");
    for (field, value, on, off) in [
        // First, so that nothing else has asked for tabs to be held. A page
        // may take out what was stored: it isn't put back again.
        ("stored", json!("yes"), &["state", "load", &stored][..], &["eval", "localStorage.clear()"][..]),
        ("header", json!("1"), &["set", "headers", "X-Mine: 1"], &["set", "headers", "off"]),
        ("agent", json!("Mine/1.0"), &["set", "ua", "Mine/1.0"], &["set", "ua", "off"]),
        ("locale", json!(GERMAN), &["set", "locale", "de-DE"], &["set", "locale", "off"]),
        ("zone", json!("Asia/Tokyo"), &["set", "timezone", "Asia/Tokyo"], &["set", "timezone", "off"]),
        ("dark", json!(true), &["set", "media", "dark"], &["set", "media", "off"]),
        ("width", json!(700), &["set", "viewport", "700", "500"], &["set", "viewport", "off"]),
        ("script", json!(true), &["init-script", "window.mine = 1"], &["init-script", "--clear"]),
        ("clock", json!(true), &["clock", "install", "--time", "2001-02-03T04:05:06Z"], &["clock", "uninstall"]),
    ] {
        s.ok(&["reset", "--all"]);
        s.ok(on);
        s.ok(&["goto", &site.base]);
        let mut with = plain.clone();
        with[field] = value;
        assert_eq!(s.opened("other"), with, "{on:?}");
        s.ok(off);
        s.ok(&["reload"]);
        assert_eq!(s.first(), plain, "{on:?}, then {off:?}");
        s.ok(&["tab-close"]);
        assert_eq!(s.opened("other"), plain, "{on:?}, then {off:?} and a new tab");
    }
}

/// A route's own answer, a login and a list count for the first request too.
fn requests_are_the_sessions(site: &Site, start: &[&str]) {
    let s = Session::start(start);
    s.ok(&["route", "*/page?link", "--body", "<title>routed</title><h1>Page</h1>"]);
    s.ok(&["set", "credentials", "ada", "love"]);
    s.ok(&["goto", &site.base]);
    s.ok(&["click", "--text", "link"]);
    assert_eq!(s.ok(&["title"]), "routed", "{start:?}");
    assert_eq!(site.seen(), [""; 0], "{start:?}: the route was too late");
    s.ok(&["tab-close"]);
    s.ok(&["click", "--text", "private"]);
    s.ok(&["wait", "--text", "Page"]);
    let seen = site.seen();
    assert!(seen.last().is_some_and(|last| last.ends_with(" ada")), "{start:?}: {seen:?}");
    // One that can't be reached any more.
    s.ok(&["tab-close"]);
    s.ok(&["unroute"]);
    s.ok(&["set", "offline", "on"]);
    s.run(&["click", "--text", "link"]);
    assert_eq!(site.seen(), [""; 0], "{start:?}: offline came too late");
}

#[test]
fn the_first_request_of_a_new_tab_is_routed_and_signed_in() {
    let Some(site) = chrome().then(Site::start).flatten() else { return };
    requests_are_the_sessions(&site, &[]);
}

#[test]
fn the_first_request_of_a_new_tab_is_routed_and_signed_in_on_moli() {
    let Some(site) = moli().then(Site::start).flatten() else { return };
    requests_are_the_sessions(&site, &["--engine", "moli"]);
}

/// A recording goes on in the tab that a click opens, and in the first one
/// again when that tab closes itself.
#[test]
fn a_recording_goes_where_the_session_goes() {
    let Some(site) = chrome().then(Site::start).flatten() else { return };
    let s = Session::start(&[]);
    // The pictures of a recording while `during` runs.
    let record = |name: &str, during: &[&[&str]]| -> Vec<Vec<u8>> {
        let dir = s.dir.path().join(name);
        s.ok(&["screencast", "start", dir.to_str().unwrap()]);
        during.iter().for_each(|args| drop(s.run(args)));
        let frames = s.ok(&["screencast", "stop"])["frames"].as_u64().unwrap();
        (1..=frames).map(|n| std::fs::read(dir.join(format!("frame-{n:05}.jpg"))).unwrap()).collect()
    };
    s.ok(&["goto", &site.base]);
    let there = record("there", &[&["click", "--text", "open"]]);
    assert_eq!(s.ok(&["title"]), "page");
    let page = record("page", &[]);
    assert_eq!(page.len(), 1, "a still page is one picture");
    assert!(
        there.first() != page.last() && there.last() == page.last(),
        "{} pictures, the last is the page's",
        there.len()
    );
    let back = record("back", &[&["eval", "close()"], &["title"]]);
    assert_eq!(s.ok(&["title"]), "start");
    let start = record("start", &[]);
    assert!(
        back.first() == page.last() && back.last() == start.last(),
        "{} pictures, the last is the start's",
        back.len()
    );
}

/// What an init script does to the document holds in a page that keeps the
/// blank page's window, and in one that stays blank.
#[test]
fn an_init_script_runs_in_a_tab_that_stays_blank() {
    let Some(site) = chrome().then(Site::start).flatten() else { return };
    let s = Session::start(&[]);
    s.ok(&["init-script", "window.mine = (window.mine ?? 0) + 1; document.mine = 'document'"]);
    s.ok(&["goto", &site.base]);
    s.ok(&["click", "--text", "blank"]);
    assert_eq!(s.ok(&["eval", "[location.href, window.mine, document.mine]"]), json!(["about:blank", 2, "document"]));
}

/// A tab whose page the opener writes, one that is a file, and one that
/// closes at once: as without a setting.
fn a_tab_with_no_page_of_its_own(start: &[&str], written: &str) {
    let Some(site) = Site::start() else { return };
    let s = Session::start(start);
    s.ok(&["set", "headers", "X-Mine: 1"]);
    s.ok(&["init-script", "window.mine = (window.mine ?? 0) + 1"]);
    s.ok(&["goto", &site.base]);
    let tabs = || s.ok(&["tab-list"])["tabs"].as_array().unwrap().len();
    let clicked = s.ok(&["click", "--text", "written"]);
    assert_eq!(s.ok(&["title"]), written, "{start:?}");
    if written == "start" {
        assert_eq!(clicked["tabs"], 1, "{start:?}: {clicked}");
    } else {
        s.ok(&["wait", "--js", "frames[0].mine"]);
        assert_eq!(s.ok(&["eval", "[window.mine > 0, frames[0].mine]"]), json!([true, 1]));
        s.ok(&["tab-close"]);
    }
    s.ok(&["click", "--text", "brief"]);
    assert_eq!((s.ok(&["title"]), tabs()), ("start".into(), 1), "{start:?}");
    s.ok(&["click", "--text", "file"]);
    assert!(s.ok(&["wait", "--download"]).to_string().contains("file.txt"), "{start:?}");
}

#[test]
fn a_tab_that_has_no_page_of_its_own_opens_as_ever() {
    if chrome() {
        a_tab_with_no_page_of_its_own(&[], "written");
        a_tab_with_no_page_of_its_own(&["--own-browser"], "written");
    }
    // It has no tab for a page that a script writes.
    if moli() {
        a_tab_with_no_page_of_its_own(&["--engine", "moli"], "start");
    }
}

/// A setting that changes while a tab opens: the tab gets the new ones, and
/// nothing of the old twice.
#[test]
fn a_tab_that_opens_while_a_setting_changes_gets_the_new_ones() {
    let Some(site) = chrome().then(Site::start).flatten() else { return };
    let s = Session::start(&[]);
    s.ok(&["init-script", "window.mine = (window.mine ?? 0) + 1"]);
    s.ok(&["goto", &site.base]);
    // It opens a tab as it is set: that one has the first script only.
    s.ok(&["init-script", "window.late = (window.late ?? 0) + 1; if (location.pathname === '/') open('/page?opened')"]);
    s.ok(&["wait", "--text", "Page"]);
    assert_eq!(s.ok(&["eval", "[location.search, window.late]"]), json!(["?opened", 1]));
    s.ok(&["reload"]);
    assert_eq!(s.ok(&["eval", "[window.mine, window.late]"]), json!([1, 1]));
}

/// A browser that nobody sees holds new tabs from the start: a login window
/// may open over one with its first requests. It is asked for that once,
/// whatever the session sets later.
#[test]
fn new_tabs_are_held_from_the_start() {
    let Some(site) = chrome().then(Site::start).flatten() else { return };
    for start in [&[][..], &["--own-browser"]] {
        let s = Session::with(start, true);
        s.ok(&["goto", &site.base]);
        s.ok(&["click", "--text", "link"]);
        s.ok(&["reset"]);
        assert_eq!(s.holds(), 1, "{start:?}");
        s.ok(&["set", "headers", "X-Mine: 1"]);
        s.ok(&["set", "ua", "Mine/1.0"]);
        assert_eq!(s.holds(), 1, "{start:?}");
    }
}
