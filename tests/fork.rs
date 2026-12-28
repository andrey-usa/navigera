//! navigera as a library: several drivers on one browser (`Driver::fork`),
//! each in a browser context of its own, usable from its own thread; and one
//! limit for several commands.

use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};

use navigera::protocol::{parse_args, Driver, SessionConfig};
use serde_json::Value;

fn op(driver: &mut Driver, words: &[&str]) -> Value {
    let parsed = parse_args(std::iter::once("navigera").chain(words.iter().copied()).map(String::from)).unwrap();
    driver.run(&parsed.command.expect("a command")).unwrap_or_else(|e| panic!("{words:?}: {e:#}"))
}

/// The fixture site, stopped when the test ends, also by a failed assertion:
/// left running it keeps the test's output open, and a step that reads
/// that output to its end then waits until the job's time is up.
struct Site(std::process::Child);

impl Drop for Site {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The fixture site and its URL, or None without a browser to test with.
fn site() -> Option<(Site, String)> {
    if navigera::browser::resolve_executable_for(None, true).is_none() {
        assert!(std::env::var_os("NAVIGERA_REQUIRE_BROWSER").is_none(), "no Chrome/Chromium found");
        return None;
    }
    let python = if cfg!(windows) { "python" } else { "python3" };
    let mut site = Command::new(python)
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/interactions_site.py"))
        .stdout(Stdio::piped())
        .spawn()
        .expect("fixture site");
    let mut line = String::new();
    BufReader::new(site.stdout.take().unwrap()).read_line(&mut line).unwrap();
    let url = line.trim().strip_prefix("LISTENING ").unwrap().to_string();
    Some((Site(site), url))
}

/// A command ends with its caller's limit, whatever its own is. The next one
/// has its own again.
#[test]
fn a_command_is_over_when_its_callers_time_is() {
    let Some((_site, url)) = site() else { return };
    let mut driver = Driver::launch(&SessionConfig::default()).expect("launch");
    let page = format!("{url}/effects");
    op(&mut driver, &["goto", &page]);
    let hangs = format!("{url}/hold?ms=20000");
    for words in [
        &["wait", "--ms", "20000"][..],
        &["wait", "--text", "never there"],
        &["wait", "--idle", "--timeout-ms", "20000", "--js", "false"],
        &["wait", "--download", "*.zip"],
        &["click", "--text", "never there", "--timeout-ms", "20000"],
        &["eval", "new Promise(() => {})"],
        &["goto", &hangs],
        &["goto", &hangs, "--timeout-ms", "20000"],
    ] {
        let parsed = parse_args(std::iter::once("navigera").chain(words.iter().copied()).map(String::from)).unwrap();
        let started = std::time::Instant::now();
        let limit = started + std::time::Duration::from_millis(800);
        let said = driver.run_op_until(&parsed.command.expect("a command"), Some(limit)).map(|o| o.result);
        let took = started.elapsed().as_millis();
        assert!(said.is_err() && (780..4000).contains(&took), "{words:?}: {took} ms, {said:?}");
    }
    op(&mut driver, &["goto", &page]);
    op(&mut driver, &["wait", "--ms", "900"]);
}

#[test]
fn forks_share_a_browser_and_nothing_else() {
    let Some((_site, url)) = site() else { return };

    let owner = Driver::launch(&SessionConfig::default()).expect("launch");
    let workers: Vec<Driver> = (0..3).map(|_| owner.fork().expect("fork")).collect();
    let results: Vec<Value> = std::thread::scope(|s| {
        let handles: Vec<_> = workers
            .into_iter()
            .enumerate()
            .map(|(i, mut d)| {
                let url = url.clone();
                s.spawn(move || {
                    op(&mut d, &["goto", &format!("{url}/effects")]);
                    let me = format!("worker-{i}");
                    op(&mut d, &["eval", &format!("(localStorage.setItem('who', '{me}'), document.cookie = 'who={me}; path=/', 1)")]);
                    // Every worker sees only what it set itself.
                    std::thread::sleep(std::time::Duration::from_millis(100));
                    let seen = op(&mut d, &["eval", "[localStorage.getItem('who'), document.cookie]"]);
                    let cookies = op(&mut d, &["cookies", "--all", "--json"]);
                    // A tab it opens is in its own context too.
                    op(&mut d, &["tab-new", &format!("{url}/effects")]);
                    let in_new_tab = op(&mut d, &["eval", "document.cookie"]);
                    op(&mut d, &["tab-close"]);
                    op(&mut d, &["click", "--selector", "#agree"]);
                    let checked = op(&mut d, &["get", "checked", "--selector", "#agree"]);
                    d.session().close();
                    serde_json::json!({ "me": me, "seen": seen, "cookies": cookies.as_array().map(Vec::len), "checked": checked, "new_tab": in_new_tab })
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    for r in &results {
        let me = r["me"].as_str().unwrap();
        assert_eq!(r["seen"], serde_json::json!([me, format!("who={me}")]), "{r}");
        assert_eq!(r["cookies"], 1, "{r}");
        assert_eq!(r["checked"], true, "{r}");
        assert_eq!(r["new_tab"], format!("who={me}"), "{r}");
    }
    // The owner still works after its forks are gone, and closes the browser.
    let mut owner = owner;
    op(&mut owner, &["goto", &format!("{url}/effects")]);
    owner.session().close();
}

#[test]
fn routes_and_dialog_answers_are_each_sessions_own() {
    let Some((_site, url)) = site() else { return };
    let fetch = "fetch('/event/x').then((r) => r.text())";
    let owner = Driver::launch(&SessionConfig::default()).expect("launch");
    let (mut a, mut b) = (owner.fork().expect("fork"), owner.fork().expect("fork"));
    for d in [&mut a, &mut b] {
        op(d, &["goto", &format!("{url}/effects")]);
    }
    op(&mut a, &["route", "*/event/x", "--body", "mocked"]);
    op(&mut a, &["dialog", "--dismiss"]);
    // B has a route of its own: its tabs are intercepted too, by its rules.
    op(&mut b, &["route", "*/nothing-here", "--abort"]);
    assert_eq!(op(&mut a, &["eval", fetch]), "mocked");
    assert_eq!(op(&mut b, &["eval", fetch]), "ok");
    assert_eq!(op(&mut a, &["eval", "confirm('sure?')"]), false);
    assert_eq!(op(&mut b, &["eval", "confirm('sure?')"]), true);
    // A download is listed for the session whose tab started it.
    op(&mut a, &["eval", "(location.href = '/file.csv', 1)"]);
    op(&mut a, &["wait", "--download", "report.csv"]);
    assert_eq!(op(&mut a, &["downloads", "--json"]).as_array().map(Vec::len), Some(1));
    assert_eq!(op(&mut b, &["downloads", "--json"]).as_array().map(Vec::len), Some(0));
    // B's `unroute` takes only its own rules away.
    op(&mut b, &["unroute"]);
    assert_eq!(op(&mut a, &["eval", fetch]), "mocked");
    // `reset` keeps a session's routes and answer; `reset --all` doesn't.
    op(&mut a, &["reset"]);
    op(&mut a, &["goto", &format!("{url}/effects")]);
    assert_eq!(op(&mut a, &["eval", fetch]), "mocked");
    assert_eq!(op(&mut a, &["eval", "confirm('sure?')"]), false);
    op(&mut a, &["reset", "--all"]);
    op(&mut a, &["goto", &format!("{url}/effects")]);
    assert_eq!(op(&mut a, &["eval", fetch]), "ok");
    assert_eq!(op(&mut a, &["eval", "confirm('sure?')"]), true);
    assert_eq!(op(&mut a, &["route"]), "(no routes)");
    assert_eq!(op(&mut a, &["downloads", "--json"]).as_array().map(Vec::len), Some(0));
    a.session().close();
    b.session().close();
    owner.session().close();
}

/// The limit of one session's command is no other session's: neither one
/// given from outside, nor one of the command's own.
#[test]
fn a_limit_is_only_the_sessions_whose_command_it_is() {
    let Some((_site, url)) = site() else { return };
    let owner = Driver::launch(&SessionConfig::default()).expect("launch");
    let (mut a, mut b) = (owner.fork().expect("fork"), owner.fork().expect("fork"));
    for d in [&mut a, &mut b] {
        op(d, &["goto", &format!("{url}/effects")]);
    }
    std::thread::scope(|s| {
        let limited = s.spawn(|| {
            let words = ["navigera", "eval", "new Promise(() => {})"].map(String::from);
            let command = parse_args(words).unwrap().command.expect("a command");
            let limit = std::time::Instant::now() + std::time::Duration::from_millis(1500);
            a.run_op_until(&command, Some(limit)).map(|o| o.result)
        });
        std::thread::sleep(std::time::Duration::from_millis(300));
        // Longer than the other one's limit, and begun before it is over.
        let slow = "new Promise((r) => setTimeout(() => r(7), 2000))";
        assert_eq!(op(&mut b, &["eval", slow]), 7);
        assert!(limited.join().unwrap().is_err());
    });
    b.session().close();
    a.session().close();
    owner.session().close();
}

/// Two sessions of one browser record at the same time: each has its own
/// tab's pictures, from the first to the last.
#[test]
fn each_session_records_its_own_tab() {
    if site().is_none() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let owner = Driver::launch(&SessionConfig::default()).expect("launch");
    let mut forks = [owner.fork().expect("fork"), owner.fork().expect("fork")];
    let blue = |n: usize| format!("document.body.style.background = 'rgb({}, 0, 255)'", n * 60);
    for (i, d) in forks.iter_mut().enumerate() {
        op(d, &["goto", "data:text/html,<body>"]);
        op(d, &["eval", &blue(i)]);
        op(d, &["screencast", "start", dir.path().join(i.to_string()).to_str().unwrap()]);
    }
    for n in 2..5 {
        for (i, d) in forks.iter_mut().enumerate() {
            op(d, &["eval", &blue(n - i)]);
        }
    }
    let mut ends = Vec::new();
    for (i, d) in forks.iter_mut().enumerate() {
        let frames = op(d, &["screencast", "stop"])["frames"].as_u64().unwrap();
        let picture = |n: u64| std::fs::read(dir.path().join(format!("{i}/frame-{n:05}.jpg"))).unwrap();
        ends.push((picture(1), picture(frames)));
    }
    // The first tab went from colour 0 to 4, the second from 1 to 3.
    let all = [("0 begins", &ends[0].0), ("1 begins", &ends[1].0), ("1 ends", &ends[1].1), ("0 ends", &ends[0].1)];
    for two in all.windows(2) {
        assert!(two[0].1 != two[1].1, "{} and {} with the same picture", two[0].0, two[1].0);
    }
    owner.session().close();
}

#[test]
fn each_session_saves_downloads_where_it_was_told() {
    let Some((_site, url)) = site() else { return };
    let mut owner = Driver::launch(&SessionConfig::default()).expect("launch");
    let (mut a, mut b) = (owner.fork().expect("fork"), owner.fork().expect("fork"));
    let dirs: Vec<tempfile::TempDir> = (0..4).map(|_| tempfile::tempdir().unwrap()).collect();
    let fetch_file = |d: &mut Driver| -> std::path::PathBuf {
        op(d, &["goto", &format!("{url}/effects")]);
        op(d, &["downloads", "--clear"]);
        op(d, &["eval", "(location.href = '/file.csv', 1)"]);
        op(d, &["wait", "--download", "report.csv"]);
        let list = op(d, &["downloads", "--json"]);
        std::path::PathBuf::from(list[0]["path"].as_str().unwrap_or_else(|| panic!("no path: {list}")))
    };
    let at = |i: usize, name: &str| std::path::absolute(dirs[i].path().join(name)).unwrap();
    for (d, i) in [(&mut owner, 0), (&mut a, 1), (&mut b, 2)] {
        op(d, &["downloads", "--dir", dirs[i].path().to_str().unwrap()]);
    }
    // The same file name in each session's directory, none numbered.
    assert_eq!(fetch_file(&mut a), at(1, "report.csv"));
    assert_eq!(fetch_file(&mut b), at(2, "report.csv"));
    assert_eq!(fetch_file(&mut owner), at(0, "report.csv"));
    // `reset` keeps the directory: a second file there is numbered.
    op(&mut a, &["reset"]);
    assert_eq!(fetch_file(&mut a), at(1, "report (2).csv"));
    // A new directory starts the names over.
    op(&mut a, &["downloads", "--dir", dirs[3].path().to_str().unwrap()]);
    assert_eq!(fetch_file(&mut a), at(3, "report.csv"));
    // `reset --all` starts as a new session would: the process's directory.
    op(&mut a, &["reset", "--all"]);
    assert!(!fetch_file(&mut a).starts_with(dirs[3].path()));
    a.session().close();
    b.session().close();
    owner.session().close();
}

#[test]
fn another_session_attaches_to_one_tab_by_its_endpoint() {
    let Some((_site, url)) = site() else { return };
    let config = SessionConfig { transport: Some("ws".into()), ..SessionConfig::default() };
    let mut first = Driver::launch(&config).expect("launch");
    op(&mut first, &["goto", &format!("{url}/effects")]);
    op(&mut first, &["eval", "(document.title = 'left here', 1)"]);
    let tab = first.session().page_endpoint().expect("a page endpoint over ws");
    assert!(tab.contains("/devtools/page/"), "{tab}");
    // The second session works in that very tab, not a window of its own.
    let mut second = Driver::launch(&SessionConfig { attach: Some(tab), ..SessionConfig::default() }).expect("attach");
    let here = op(&mut second, &["url"]);
    assert_eq!(here["title"], "left here", "{here}");
    second.session().close();
    // Leaving changed nothing for the first.
    assert_eq!(op(&mut first, &["eval", "document.title"]), "left here");
    first.session().close();
}
