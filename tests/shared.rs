//! Named sessions share one browser, each in a browser context of its own:
//! one browser process for several sessions, nothing of one session in
//! another, contexts gone with their session (killed or not), the browser
//! gone after the grace period, and a clear error when it dies.
//!
//! Each test gets a browser of its own: a marker flag in
//! `NAVIGERA_EXTRA_FLAGS` makes its launch key differ from every other
//! test's, and lets the test find its browser among the processes.

use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::Value;

mod elsewhere;
use elsewhere::Elsewhere;

fn tool_exe() -> String {
    env!("CARGO_BIN_EXE_navigera").to_string()
}

fn chrome() -> bool {
    let found = navigera::browser::resolve_executable_for(None, true);
    assert!(
        found.is_some() || std::env::var_os("NAVIGERA_REQUIRE_BROWSER").is_none(),
        "NAVIGERA_REQUIRE_BROWSER is set but no Chrome/Chromium was found"
    );
    found.is_some()
}

struct Site {
    child: std::process::Child,
    url: String,
}

impl Drop for Site {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn site() -> Option<Site> {
    site_of("interactions_site.py")
}

fn site_of(script: &str) -> Option<Site> {
    let python = if cfg!(windows) { "python" } else { "python3" };
    let mut child = Command::new(python)
        .arg(format!("{}/tests/fixtures/{script}", env!("CARGO_MANIFEST_DIR")))
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .ok()?;
    let mut line = String::new();
    BufReader::new(child.stdout.take()?).read_line(&mut line).ok()?;
    let url = line.trim().strip_prefix("LISTENING ")?.to_string();
    Some(Site { child, url })
}

/// One test's shared browser: its marker and its grace period.
struct Browser {
    marker: String,
    grace_s: u64,
    /// The browsers that the last [`Self::wait_browsers`] found.
    found: Mutex<Vec<(u32, u32, String)>>,
    /// The command lines of those that the test killed. Each is another one's:
    /// every browser has a profile of its own.
    killed: Mutex<Vec<String>>,
}

impl Browser {
    fn new(test: &str, grace_s: u64) -> Browser {
        let marker = format!("--nv-shared-test={test}-{}", std::process::id());
        Browser { marker, grace_s, found: Mutex::default(), killed: Mutex::default() }
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new(tool_exe());
        cmd.env("NAVIGERA_EXTRA_FLAGS", &self.marker)
            .env("NAVIGERA_SHARED_GRACE_S", self.grace_s.to_string())
            .env_remove("NAVIGERA_SHARED_BROWSER")
            .env_remove("NAVIGERA_SESSION");
        cmd
    }

    fn start(&self, name: &str, extra: &[&str]) -> Session {
        let s = self.session(name);
        let r = s.run_with(self.command(), &[&["start", "--download-dir", &s.downloads_str()], extra].concat());
        assert!(r.0 && r.1["ok"] == true, "start {name}: {}", r.1);
        s
    }

    fn session(&self, name: &str) -> Session {
        let sock = std::env::temp_dir()
            .join(format!("nv-shared-{}-{name}-{}.sock", self.marker.rsplit('=').next().unwrap(), std::process::id()))
            .display()
            .to_string();
        Session { sock, downloads: tempfile::tempdir().unwrap() }
    }

    /// This test's browser processes (Chrome's main process: no `--type=`).
    fn listed(&self) -> Vec<(u32, u32, String)> {
        processes().into_iter().filter(|(_, _, cmd)| self.is_browser(cmd)).collect()
    }

    /// Their pids.
    fn browsers(&self) -> Vec<u32> {
        self.listed().into_iter().map(|(pid, ..)| pid).collect()
    }

    /// [`Self::wait_browsers`] for one, and what came and went until then: a
    /// second browser can be gone by the time anyone asks what it was. Its
    /// parent is its host, one of those on `socket`. Each process is told once,
    /// so that the whole of it fits in what `chrome-bisect` keeps of a failure.
    fn wait_one_browser(&self, socket: &str, within: Duration) -> (usize, String) {
        let (started, mut there, mut seen) = (Instant::now(), Vec::new(), String::new());
        loop {
            let at = started.elapsed();
            let mut all = processes();
            all.retain(|(_, _, cmd)| self.is_marked(cmd) || (cmd.contains("browser-host") && cmd.contains(socket)));
            there.retain(|pid| {
                let stays = all.iter().any(|(p, ..)| p == pid);
                if !stays {
                    seen.push_str(&format!("{at:.1?}: {pid} is gone\n"));
                }
                stays
            });
            for (pid, parent, cmd) in &all {
                if !there.contains(pid) {
                    seen.push_str(&format!("{at:.1?}: {pid}, started by {parent}: {cmd}\n"));
                    there.push(*pid);
                }
            }
            let left = all.iter().filter(|(_, _, cmd)| self.is_browser(cmd)).count();
            if left == 1 || started.elapsed() > within {
                return (left, seen);
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    fn is_marked(&self, cmd: &str) -> bool {
        cmd.contains(&self.marker) && !cmd.contains("--type=")
    }

    /// One that the test killed is none any more. Windows lists it until it has
    /// ended, which took over five seconds on a busy machine: counted, it was a
    /// second browser, and the next one to be killed.
    fn is_browser(&self, cmd: &str) -> bool {
        self.is_marked(cmd) && !self.killed.lock().unwrap().iter().any(|killed| killed == cmd)
    }

    /// Kill one that [`Self::wait_browsers`] found.
    fn kill(&self, pid: u32) {
        let found = self.found.lock().unwrap();
        let (.., cmd) = found.iter().find(|(found, ..)| *found == pid).expect("a browser that was found");
        self.killed.lock().unwrap().push(cmd.clone());
        kill(pid);
    }

    /// Wait until `browsers()` has `n` entries, and return their pids. A test
    /// that fails shows which there were.
    fn wait_browsers(&self, n: usize, within: Duration) -> Vec<u32> {
        let started = Instant::now();
        loop {
            let found = self.listed();
            if found.len() == n || started.elapsed() > within {
                println!("{} browser(s) after {:.1?}, {n} expected", found.len(), started.elapsed());
                for (pid, parent, cmd) in &found {
                    println!("  {pid}, started by {parent}{}", if found.len() == n { "" } else { cmd });
                }
                let pids = found.iter().map(|(pid, ..)| *pid).collect();
                *self.found.lock().unwrap() = found;
                return pids;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
}

/// A test that fails shows what is still there, after its sessions' logs.
impl Drop for Browser {
    fn drop(&mut self) {
        if std::thread::panicking() {
            println!("still there: {:#?}", self.listed());
        }
    }
}

/// (pid, parent's pid, command line) of every process.
fn processes() -> Vec<(u32, u32, String)> {
    let out = if cfg!(windows) {
        Command::new("powershell")
            .args([
                "-NoProfile",
                "-Command",
                "Get-CimInstance Win32_Process | ForEach-Object { \"$($_.ProcessId) $($_.ParentProcessId) $($_.CommandLine)\" }",
            ])
            .output()
    } else {
        Command::new("ps").args(["-axww", "-o", "pid=,ppid=,command="]).output()
    };
    let text = out.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
    text.lines()
        .filter_map(|l| {
            let (pid, l) = l.trim_start().split_once(' ')?;
            let (parent, cmd) = l.trim_start().split_once(' ')?;
            Some((pid.parse().ok()?, parent.parse().ok()?, cmd.to_string()))
        })
        .collect()
}

/// A crash this soon after a relaunch ends the session (`CRASH_LOOP` in
/// src/protocol.rs).
const CRASH_LOOP: Duration = Duration::from_secs(10);

/// A test that fails shows what the system said to it, and how long it took:
/// a process that is slow to end is one more browser, or one not seen to go.
fn kill(pid: u32) {
    let (started, pid) = (Instant::now(), pid.to_string());
    let said = if cfg!(windows) {
        Command::new("taskkill").args(["/F", "/PID", &pid]).output()
    } else {
        Command::new("kill").args(["-9", &pid]).output()
    };
    let said = match said {
        Ok(o) => format!("{} {}", o.status, String::from_utf8_lossy(&[o.stdout, o.stderr].concat()).trim()),
        Err(e) => e.to_string(),
    };
    println!("killed {pid} in {:.1?}: {said}", started.elapsed());
}

struct Session {
    sock: String,
    downloads: tempfile::TempDir,
}

impl Session {
    fn downloads_str(&self) -> String {
        self.downloads.path().display().to_string()
    }

    fn run_with(&self, mut cmd: Command, args: &[&str]) -> (bool, Value) {
        let out = cmd.arg("--session").arg(&self.sock).args(args).output().expect("run navigera");
        let stdout = String::from_utf8_lossy(&out.stdout);
        let value = serde_json::from_str(stdout.trim())
            .unwrap_or_else(|_| panic!("{args:?}: not JSON: {stdout} / {}", String::from_utf8_lossy(&out.stderr)));
        (out.status.success(), value)
    }

    /// The last `n` lines of the session's own log (beside its socket), so a
    /// failure CI cannot reproduce says why.
    fn log_tail(&self, n: usize) -> String {
        let log = std::fs::read_to_string(std::path::Path::new(&self.sock).with_extension("log")).unwrap_or_default();
        let lines: Vec<&str> = log.lines().collect();
        format!("session log, last lines:\n{}", lines[lines.len().saturating_sub(n)..].join("\n"))
    }

    /// The socket of the shared browser's host, which the session's log names.
    fn host_socket(&self) -> String {
        let log = self.log_tail(usize::MAX);
        log.split("(shared browser ").nth(1).and_then(|rest| rest.split(')').next()).unwrap_or_default().to_string()
    }

    /// The end of that host's log.
    fn host_log_tail(&self, n: usize) -> String {
        let log = std::path::Path::new(&self.host_socket()).with_extension("log");
        let log = std::fs::read_to_string(log).unwrap_or_default();
        let lines: Vec<&str> = log.lines().collect();
        format!("log, last lines:\n{}", lines[lines.len().saturating_sub(n)..].join("\n"))
    }

    fn run(&self, args: &[&str]) -> (bool, Value) {
        self.run_with(Command::new(tool_exe()), args)
    }

    fn ok(&self, args: &[&str]) -> Value {
        let (success, r) = self.run(args);
        assert!(success && r["ok"] == true, "{args:?} failed: {r}");
        r["result"].clone()
    }

    fn fails(&self, args: &[&str]) -> String {
        let (success, r) = self.run(args);
        assert!(!success && r["ok"] == false, "{args:?} should fail: {r}");
        r["error"].as_str().unwrap_or_default().to_string()
    }

    fn text(&self, args: &[&str]) -> String {
        let r = self.ok(args);
        r.as_str().map(str::to_string).unwrap_or_else(|| r.to_string())
    }

    fn sessions_on_browser(&self) -> String {
        self.ok(&["status"])["browser"].as_str().unwrap_or_default().to_string()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if std::thread::panicking() {
            println!("{}: {}\nits host's {}", self.sock, self.log_tail(40), self.host_log_tail(20));
        }
        let _ = Command::new(tool_exe()).arg("--session").arg(&self.sock).arg("quit").output();
    }
}

/// The first command after the browser was killed. One that reaches the
/// session before it has seen the browser go counts as in flight and fails
/// unretried (documented; a CI runner is often that slow to see it); the
/// next one is then the first after the crash.
fn after_crash(s: &Session, args: &[&str]) -> (bool, Value) {
    let (success, r) = s.run(args);
    if !success && r.to_string().contains("was not retried") {
        return s.run(args);
    }
    (success, r)
}

/// The session's status, if its last storage snapshot was taken after `done`.
/// The time since is read before the call: read after it, a slow `status`
/// (a loaded Windows runner) let a snapshot from before `done` count.
fn snapshot_since(done: Instant, s: &Session) -> Option<Value> {
    let since = done.elapsed().as_millis();
    let status = s.ok(&["status"]);
    let age = status["storage_snapshot_ms"].as_u64()?;
    (u128::from(age) < since).then_some(status)
}

/// Wait for a storage snapshot taken after `done` that missed `missed` tabs. On
/// a loaded machine a tab can be slower than a snapshot waits for it, and after
/// a few such misses the session tries no more until its next command: give it
/// one now and then.
fn snapshot_missing(missed: u64, done: Instant, s: &Session) {
    let mut asked = Instant::now();
    eventually(&format!("a storage snapshot that missed {missed} tab(s)"), Duration::from_secs(20), || {
        if asked.elapsed() > Duration::from_secs(4) {
            s.ok(&["eval", "1"]);
            asked = Instant::now();
        }
        snapshot_since(done, s).is_some_and(|status| status["storage_snapshot_missed_tabs"] == missed)
    });
}

/// Wait until `f` holds, or fail with `what`.
fn eventually(what: &str, within: Duration, mut f: impl FnMut() -> bool) {
    let deadline = Instant::now() + within;
    while !f() {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Two sessions: one browser process, two contexts; cookies, storage and
/// downloads of one are not the other's; `quit` of one leaves the other
/// working; the browser exits after the grace once both are gone.
#[test]
fn two_sessions_share_one_browser_and_nothing_else() {
    let (true, Some(site)) = (chrome(), site()) else { return };
    let browser = Browser::new("two", 3);
    let a = browser.start("a", &[]);
    let b = browser.start("b", &[]);
    assert_eq!(browser.wait_browsers(1, Duration::from_secs(5)).len(), 1, "one browser for both");
    assert_eq!(a.sessions_on_browser(), "shared (2 sessions)");

    let page = format!("{}/download", site.url);
    a.ok(&["goto", &page]);
    b.ok(&["goto", &page]);
    a.ok(&["eval", "localStorage.setItem('who', 'a'); document.cookie = 'who=a; path=/'; 1"]);
    assert_eq!(a.text(&["eval", "localStorage.getItem('who') + ' ' + document.cookie"]), "a who=a");
    b.ok(&["goto", &page]);
    assert_eq!(b.text(&["eval", "String(localStorage.getItem('who')) + ' [' + document.cookie + ']'"]), "null []");
    assert_eq!(a.ok(&["cookies", "--all", "--json"]).as_array().map(Vec::len), Some(1));
    assert_eq!(b.ok(&["cookies", "--all", "--json"]).as_array().map(Vec::len), Some(0), "B sees no cookie of A's");

    // A download lands in the session's own directory only.
    a.ok(&["click", "--selector", "#dl"]);
    let r = a.ok(&["wait", "--download", "*.csv"]);
    let path = r["download"]["path"].as_str().expect("a path").to_string();
    assert!(path.starts_with(&a.downloads_str()), "{path} not in A's {}", a.downloads_str());
    assert_eq!(std::fs::read_dir(b.downloads.path()).unwrap().count(), 0, "nothing in B's directory");
    assert_eq!(b.ok(&["downloads", "--json"]).as_array().map(Vec::len), Some(0));

    // A tab A opens is not B's.
    a.ok(&["tab-new"]);
    assert_eq!(b.ok(&["tab-list"])["tabs"].as_array().map(Vec::len), Some(1));

    // `quit --close-browser` closes A's context, not the browser B uses.
    let bye = a.ok(&["quit", "--close-browser"]);
    assert!(bye["browser"].as_str().unwrap_or("").starts_with("left open: 1 other session"), "{bye}");
    assert_eq!(b.sessions_on_browser(), "shared (1 session)");
    assert_eq!(b.text(&["eval", "document.title"]), "download");
    assert_eq!(browser.browsers().len(), 1);

    b.ok(&["quit"]);
    // Kept warm for the grace, then gone: still there a few of the host's
    // 250 ms checks later (A's --close-browser, with B still on it, must
    // not close it the moment B leaves).
    std::thread::sleep(Duration::from_millis(800));
    assert_eq!(browser.browsers().len(), 1, "kept for the grace period");
    assert!(browser.wait_browsers(0, Duration::from_secs(15)).is_empty(), "the browser exits after the grace");
}

/// Sessions starting at the same moment end up on one browser.
#[test]
fn simultaneous_starts_make_one_browser() {
    if !chrome() {
        return;
    }
    let browser = Browser::new("simul", 2);
    let sessions: Vec<Session> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..3)
            .map(|i| {
                scope.spawn({
                    let browser = &browser;
                    move || browser.start(&format!("s{i}"), &[])
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    assert_eq!(browser.wait_browsers(1, Duration::from_secs(5)).len(), 1, "one browser for three starts");
    assert_eq!(sessions[0].sessions_on_browser(), "shared (3 sessions)");
}

/// A session server killed outright takes its context with it.
#[test]
fn a_killed_session_leaves_no_context_behind() {
    if !chrome() {
        return;
    }
    let browser = Browser::new("killed", 2);
    let a = browser.session("a");
    let (_, started) = a.run_with(browser.command(), &["start"]);
    let pid = started["result"]["pid"].as_u64().expect("start says its server's pid") as u32;
    let b = browser.start("b", &[]);
    assert_eq!(b.sessions_on_browser(), "shared (2 sessions)");
    kill(pid);
    eventually("A's context is disposed", Duration::from_secs(10), || b.sessions_on_browser() == "shared (1 session)");
    assert_eq!(b.text(&["eval", "1 + 1"]), "2");
}

/// A session has the proxy, the time zone and the language of its own
/// environment, whatever browser is there already. So it is with a network
/// of its own, where the test may make one.
#[test]
#[cfg(target_os = "linux")]
fn a_session_has_the_surroundings_it_was_started_in() {
    let (true, Some(site)) = (chrome(), site()) else { return };
    let browser = Browser::new("around", 2);
    let start = |name: &str, program: &[&str], around: &[(&str, &str)]| {
        let (s, exe) = (browser.session(name), tool_exe());
        let mut words = program.iter().copied().chain([exe.as_str()]);
        let mut cmd = Command::new(words.next().unwrap());
        cmd.args(words);
        for (name, value) in browser.command().get_envs() {
            match value {
                Some(value) => cmd.env(name, value),
                None => cmd.env_remove(name),
            };
        }
        for name in ["TZ", "LANGUAGE", "all_proxy", "ALL_PROXY", "http_proxy", "HTTP_PROXY", "XDG_CURRENT_DESKTOP"] {
            cmd.env_remove(name);
        }
        cmd.envs(around.iter().copied());
        let r = s.run_with(cmd, &["start"]);
        assert!(r.0 && r.1["ok"] == true, "start {name}: {}", r.1);
        s
    };
    let of = |s: &Session| {
        s.ok(&["goto", &format!("{}/download", site.url)]);
        let page = "Intl.DateTimeFormat().resolvedOptions().timeZone + ' ' + navigator.language";
        (s.text(&["eval", page]), s.fails(&["goto", "http://shop.test/"]))
    };
    let usual = [("TZ", "UTC"), ("LANGUAGE", "en")];
    let plain = start("plain", &[], &usual);
    let (page, error) = of(&plain);
    assert!(page == "UTC en-US" && error.contains("ERR_NAME_NOT_RESOLVED"), "{page}, {error}");
    // Nobody is at that proxy.
    let around = [("TZ", "Asia/Tokyo"), ("LANGUAGE", "de"), ("http_proxy", "http://127.0.0.1:9")];
    let own = start("own", &[], &around);
    let (page, error) = of(&own);
    assert!(page.starts_with("Asia/Tokyo de") && error.contains("ERR_PROXY_CONNECTION_FAILED"), "{page}, {error}");
    let _same = start("same", &[], &around);
    assert_eq!(own.sessions_on_browser(), "shared (2 sessions)");
    let apart = ["unshare", "--net"];
    if Command::new(apart[0]).args([apart[1], "true"]).output().is_ok_and(|out| out.status.success()) {
        let cut_off = start("cut-off", &apart, &usual);
        assert_eq!(cut_off.sessions_on_browser(), "shared (1 session)", "in a network of its own");
    }
    assert_eq!(plain.sessions_on_browser(), "shared (1 session)");
}

/// `--own-browser`: a browser per session, as before.
#[test]
fn own_browser_keeps_a_browser_per_session() {
    if !chrome() {
        return;
    }
    let browser = Browser::new("own", 2);
    let a = browser.start("a", &["--own-browser"]);
    let _b = browser.start("b", &["--own-browser"]);
    assert_eq!(browser.wait_browsers(2, Duration::from_secs(5)).len(), 2, "two browsers");
    assert_eq!(a.ok(&["status"])["browser"], "own");
}

/// Two sessions with a cookie, localStorage and two tabs each (the second
/// tab last loaded by a form POST, in `a`), the browser killed: each
/// session's next command relaunches or joins one browser, reopens its tabs,
/// restores its storage, and says what was lost, as a note and as the
/// `recovered` field.
#[test]
fn a_killed_shared_browser_is_relaunched_and_sessions_carry_on() {
    let (true, Some(site)) = (chrome(), site()) else { return };
    let browser = Browser::new("dead", 5);
    let a = browser.start("a", &[]);
    let b = browser.start("b", &[]);
    let page = format!("{}/download", site.url);
    for (s, who) in [(&a, "a"), (&b, "b")] {
        s.ok(&["goto", &page]);
        s.ok(&["eval", &format!("localStorage.setItem('who', '{who}'); document.cookie = 'who={who}; path=/'; 1")]);
        s.ok(&["tab-new", &format!("{}/download?tab={who}", site.url)]);
    }
    // A tab whose last document load was a form POST.
    a.ok(&[
        "eval",
        "document.body.insertAdjacentHTML('beforeend', '<form id=pf method=post action=/posted></form>'); \
         setTimeout(() => document.getElementById('pf').submit(), 0); 1",
    ]);
    // Asked while the POST commits, Chrome may answer that the page navigated
    // away under the eval: ask again, as for any page that is still loading.
    eventually("the POST loaded", Duration::from_secs(20), || {
        let (_, r) = a.run(&["eval", "location.pathname"]);
        r["ok"] == true && r["result"] == "/posted"
    });
    let a_done = Instant::now();
    b.ok(&["tab-select", "0"]);
    let b_done = Instant::now();
    // The storage snapshot is taken once a session has been idle for 1 s
    // (a slow runner takes longer; `status` does not count as a command):
    // wait for one of every tab, newer than each session's last command.
    for (s, done) in [(&a, a_done), (&b, b_done)] {
        snapshot_missing(0, done, s);
    }
    let pids = browser.wait_browsers(1, Duration::from_secs(5));
    assert_eq!(pids.len(), 1);
    browser.kill(pids[0]);
    // The sessions see the connection end (a command racing it is in flight).
    std::thread::sleep(Duration::from_millis(300));

    // Both at once: one relaunch, the other joins it.
    let started = Instant::now();
    let probe = ["eval", "[localStorage.getItem('who'), document.cookie, location.pathname]"];
    // Each session's time to its answer, and the first answer when it was
    // a refusal asked again, so a slow recovery says where its time went.
    let timed = |s: &Session| {
        let (success, first) = s.run(&probe);
        let first_at = started.elapsed();
        if !success && first.to_string().contains("was not retried") {
            let (success, r) = s.run(&probe);
            (success, r, format!("answered at {:?}, first at {first_at:?}: {first}", started.elapsed()))
        } else {
            (success, first, format!("answered at {first_at:?}"))
        }
    };
    let ((sa, ra, ta), (sb, rb, tb)) = std::thread::scope(|scope| {
        let ha = scope.spawn(|| timed(&a));
        let hb = scope.spawn(|| timed(&b));
        (ha.join().unwrap(), hb.join().unwrap())
    });
    let (ra, rb) = ((sa, ra), (sb, rb));
    let took = started.elapsed();
    let relaunch = |r: &Value| r["recovered"]["ms"].clone();
    assert!(
        took < Duration::from_secs(15),
        "recovery took {took:?}: a {ta}, its recovery {} ms; b {tb}, its recovery {} ms\na: {}\nb: {}\na's {}\nb's {}",
        relaunch(&ra.1),
        relaunch(&rb.1),
        ra.1,
        rb.1,
        a.log_tail(20),
        b.log_tail(20)
    );
    for (name, (success, r)) in [("a", ra), ("b", rb)] {
        assert!(success && r["ok"] == true, "{name}: {r}");
        assert_eq!(r["recovered"]["browser"], "relaunched", "{name}: {r}");
        assert_eq!(r["recovered"]["tabs"], 2, "{name}: {r}");
        assert_eq!(r["recovered"]["reopened"], 2, "{name}: {r}");
        assert!(r["recovered"]["lost"].as_array().is_some_and(|l| !l.is_empty()), "{name}: {r}");
        let note = r["notes"][0].as_str().unwrap_or_default();
        assert!(note.contains("relaunched") && note.contains("lost:"), "{name}: {note}");
        // Storage and cookie came back.
        assert_eq!(r["result"][0], name, "{name}: {r}");
        assert_eq!(r["result"][1], format!("who={name}"), "{name}: {r}");
        // `a`'s active tab was last loaded by the form POST; `b` had none.
        let as_get = if name == "a" { serde_json::json!([1]) } else { serde_json::json!([]) };
        assert_eq!(r["recovered"]["reopened_as_get"], as_get, "{name}: {r}");
    }
    let tabs = a.ok(&["tab-list"]);
    assert_eq!(tabs["tabs"].as_array().map(Vec::len), Some(2), "{tabs}");
    // One browser for both.
    let (left, seen) = browser.wait_one_browser(&a.host_socket(), Duration::from_secs(5));
    assert_eq!(
        left,
        1,
        "one relaunch, one browser: {} was killed, then there were\n{seen}a's {}\nb's {}\nthe host's {}",
        pids[0],
        a.log_tail(20),
        b.log_tail(20),
        a.host_log_tail(20)
    );
    assert_eq!(a.sessions_on_browser(), "shared (2 sessions)");
    // `b` had tab 0 active when it died; it still is.
    let tabs = b.ok(&["tab-list"]);
    assert_eq!(tabs["active"], 0, "{tabs}");
    assert_eq!(tabs["tabs"].as_array().map(Vec::len), Some(2), "{tabs}");
}

/// A storage snapshot that cannot read a tab (busy past the snapshot's wait)
/// keeps that tab's origin's localStorage from the snapshot before, so a
/// crash right then still restores it. The busy tab is on another site
/// (`localhost`), in a renderer of its own, so the active tab answers.
#[test]
fn a_tab_the_storage_snapshot_cannot_read_keeps_its_last_localstorage() {
    let (true, Some(site)) = (chrome(), site()) else { return };
    let browser = Browser::new("unread", 5);
    let a = browser.start("a", &[]);
    let other = site.url.replace("127.0.0.1", "localhost");
    a.ok(&["goto", &format!("{other}/download")]);
    a.ok(&["eval", "localStorage.setItem('who', 'a'); 1"]);
    a.ok(&["tab-new", &format!("{}/download", site.url)]);
    // What is kept later comes from a snapshot that read both tabs.
    snapshot_missing(0, Instant::now(), &a);
    // Tab 0 runs a script for longer than every try of the next snapshot
    // waits on it, starting once tab 1 is active again.
    a.ok(&["tab-select", "0"]);
    a.ok(&["eval", "setTimeout(() => { const t = Date.now(); while (Date.now() - t < 15000); }, 500); 1"]);
    a.ok(&["tab-select", "1"]);
    snapshot_missing(1, Instant::now(), &a);
    let pids = browser.wait_browsers(1, Duration::from_secs(5));
    browser.kill(pids[0]);
    std::thread::sleep(Duration::from_millis(300));
    let (success, r) = after_crash(&a, &["eval", "location.hostname"]);
    assert!(
        success && r["ok"] == true,
        "{r}\nstill there:\n{}a's {}\nthe host's {}",
        browser.wait_one_browser(&a.host_socket(), Duration::ZERO).1,
        a.log_tail(20),
        a.host_log_tail(20)
    );
    assert_eq!(r["recovered"]["reopened"], 2, "{r}");
    assert_eq!(r["recovered"]["storage_origins"], 1, "{r}");
    a.ok(&["tab-select", "0"]);
    assert_eq!(a.ok(&["eval", "localStorage.getItem('who')"]), "a");
}

/// A snapshot that read every tab keeps no origin from the one before: a
/// page that cleared its localStorage and left for another site (a log-out
/// that sends you to a sign-in page elsewhere) has nothing given back after
/// a crash.
#[test]
fn a_cleared_origin_no_tab_shows_is_not_restored() {
    let (true, Some(site)) = (chrome(), site()) else { return };
    let browser = Browser::new("cleared", 5);
    let a = browser.start("a", &[]);
    let other = site.url.replace("127.0.0.1", "localhost");
    a.ok(&["goto", &format!("{}/download", site.url)]);
    a.ok(&["eval", "localStorage.setItem('token', 't'); 1"]);
    snapshot_missing(0, Instant::now(), &a);
    // Cleared and gone in one go: no snapshot between the two.
    a.ok(&["eval", "localStorage.clear(); 1"]);
    a.ok(&["goto", &format!("{other}/download")]);
    snapshot_missing(0, Instant::now(), &a);
    let pids = browser.wait_browsers(1, Duration::from_secs(5));
    browser.kill(pids[0]);
    std::thread::sleep(Duration::from_millis(300));
    let (success, r) = after_crash(&a, &["eval", "location.hostname"]);
    assert!(success && r["ok"] == true, "{r}");
    assert_eq!(r["recovered"]["storage_origins"], 0, "{r}");
    a.ok(&["goto", &format!("{}/download", site.url)]);
    assert!(a.ok(&["eval", "localStorage.getItem('token')"]).is_null());
}

/// A snapshot that missed a busy tab is tried again while the session is
/// idle, and reads what the tab wrote once it answers; an origin read with
/// nothing stored is not given back what an earlier snapshot held.
#[test]
fn a_storage_snapshot_that_missed_a_tab_is_tried_again() {
    let (true, Some(site)) = (chrome(), site()) else { return };
    let browser = Browser::new("retry", 5);
    let a = browser.start("a", &[]);
    let other = site.url.replace("127.0.0.1", "localhost");
    a.ok(&["goto", &format!("{other}/download")]);
    a.ok(&["eval", "localStorage.setItem('who', 'a'); 1"]);
    a.ok(&["tab-new", &format!("{}/download", site.url)]);
    a.ok(&["eval", "localStorage.setItem('gone', 'yes'); 1"]);
    snapshot_missing(0, Instant::now(), &a);
    // Tab 1's origin now holds nothing; tab 0 writes a new value and is
    // busy for 1.5 s from 0.5 s on: the first try (1 s after the last
    // command) misses it, a later one reads it.
    a.ok(&["eval", "localStorage.clear(); 1"]);
    a.ok(&["tab-select", "0"]);
    a.ok(&[
        "eval",
        "localStorage.setItem('who', 'b'); \
         setTimeout(() => { const t = Date.now(); while (Date.now() - t < 1500); }, 500); 1",
    ]);
    let done = Instant::now();
    a.ok(&["tab-select", "1"]);
    // A snapshot taken while tab 0 was busy says it missed a tab; wait for
    // one that read every tab (a try that came after the script ended). With
    // no command meanwhile, which would start the tries anew.
    eventually("a storage snapshot of every tab after that", Duration::from_secs(20), || {
        snapshot_since(done, &a).is_some_and(|status| status["storage_snapshot_missed_tabs"] == 0)
    });
    let pids = browser.wait_browsers(1, Duration::from_secs(5));
    browser.kill(pids[0]);
    std::thread::sleep(Duration::from_millis(300));
    let (success, r) = after_crash(&a, &["eval", "localStorage.getItem('gone')"]);
    assert!(success && r["ok"] == true, "{r}");
    assert_eq!(r["recovered"]["storage_origins"], 1, "{r}");
    assert_eq!(r["result"], Value::Null, "{r}");
    a.ok(&["tab-select", "0"]);
    assert_eq!(a.ok(&["eval", "localStorage.getItem('who')"]), "b");
}

/// The tab a form POST loaded is reopened with GET, and the note says so.
#[test]
fn a_tab_loaded_by_a_post_is_reopened_with_get_and_named() {
    let (true, Some(site)) = (chrome(), site()) else { return };
    let browser = Browser::new("post", 5);
    let a = browser.start("a", &[]);
    a.ok(&["goto", &format!("{}/download", site.url)]);
    a.ok(&[
        "eval",
        "document.body.insertAdjacentHTML('beforeend', '<form id=pf method=post action=/posted></form>'); \
         setTimeout(() => document.getElementById('pf').submit(), 0); 1",
    ]);
    // Asked while the POST commits, Chrome may answer that the page navigated
    // away under the eval: ask again, as for any page that is still loading.
    eventually("the POST loaded", Duration::from_secs(20), || {
        let (_, r) = a.run(&["eval", "location.pathname"]);
        r["ok"] == true && r["result"] == "/posted"
    });

    let pids = browser.wait_browsers(1, Duration::from_secs(5));
    browser.kill(pids[0]);
    std::thread::sleep(Duration::from_millis(300));
    let (success, r) = after_crash(&a, &["eval", "location.pathname"]);
    assert!(success && r["ok"] == true, "{r}");
    assert_eq!(r["result"], "/posted", "{r}");
    assert_eq!(r["recovered"]["reopened_as_get"], serde_json::json!([0]), "{r}");
    assert!(r["notes"][0].as_str().unwrap_or_default().contains("form POST"), "{r}");
}

/// A command running when the browser dies fails and is not retried (it may
/// have had a side effect); the next command recovers.
#[test]
fn a_command_running_when_the_browser_dies_is_not_retried() {
    let (true, Some(site)) = (chrome(), site()) else { return };
    let browser = Browser::new("inflight", 5);
    let a = browser.start("a", &[]);
    a.ok(&["goto", &format!("{}/download", site.url)]);
    let pids = browser.wait_browsers(1, Duration::from_secs(5));
    let err = std::thread::scope(|scope| {
        let h = scope.spawn(|| a.fails(&["eval", "new Promise(r => setTimeout(r, 6000))"]));
        std::thread::sleep(Duration::from_millis(700));
        browser.kill(pids[0]);
        h.join().unwrap()
    });
    assert!(err.contains("was not retried") && err.contains("next command relaunches"), "{err}");
    let (success, r) = a.run(&["eval", "1 + 1"]);
    assert!(success && r["ok"] == true && r["result"] == 2, "{r}");
    assert_eq!(r["recovered"]["browser"], "relaunched", "{r}");
}

/// A command that never reached the crashed browser runs after the
/// relaunch - exactly once: recovery is not a replay. The effect is a
/// POST to the test site, OUTSIDE the browser: no relaunch, storage
/// snapshot or reopen can mask an extra run.
#[test]
fn a_never_reached_command_runs_once_after_the_relaunch() {
    let (true, Some(site)) = (chrome(), site()) else { return };
    let browser = Browser::new("once", 5);
    let a = browser.start("a", &[]);
    a.ok(&["goto", &format!("{}/download", site.url)]);
    let pids = browser.wait_browsers(1, Duration::from_secs(5));
    browser.kill(pids[0]);
    std::thread::sleep(Duration::from_millis(300));
    let bump = &["eval", "fetch('/bump', {method: 'POST'}).then(r => r.text())"];
    let bumps = &["eval", "fetch('/bumps').then(r => r.text())"];
    let read_bumps = |a: &Session| -> u64 {
        let (success, n) = a.run(bumps);
        assert!(success, "{n}");
        n["result"].as_str().unwrap_or_default().parse().unwrap_or(u64::MAX)
    };
    let (success, r) = a.run(bump);
    if !success {
        // Answered in flight: CLOSED is unknown - the request may have
        // run before its answer was lost, so 0 and 1 are both
        // legitimate. What must never happen is an automatic replay of
        // the uncertain op (that could make it 2).
        assert!(r.to_string().contains("was not retried"), "{r}");
        let b = read_bumps(&a);
        assert!(b <= 1, "an uncertain failure is never replayed automatically: {b}");
        let (success, r2) = a.run(bump);
        assert!(success && r2["ok"] == true, "{r2}");
        let after = read_bumps(&a);
        assert_eq!(after, b + 1, "one explicit run adds exactly one effect: {b} -> {after}");
    } else {
        // Recovered through the typed never-reached retry (or pre-op
        // recovery): the first attempt ran nothing and the op ran once -
        // a replayed first attempt would read 2.
        assert_eq!(read_bumps(&a), 1, "ran exactly once, never replayed");
    }
}

/// A browser that dies again right after a recovery ends the session, with
/// a plain error: no crash loop. `start` makes a new one.
#[test]
fn a_second_crash_right_after_a_recovery_ends_the_session() {
    second_crash_ends_the_session("loop", Duration::from_millis(300));
}

/// The same, with the next command sent before the host has dropped its
/// connections (it refuses requests to a dead browser at once but closes
/// connections at its next tick): the session ends from the host's
/// refusal alone, its socket gone before the answer.
#[test]
fn a_second_crash_the_host_reports_first_ends_the_session() {
    second_crash_ends_the_session("loop-early", Duration::from_millis(30));
}

fn second_crash_ends_the_session(name: &str, pause: Duration) {
    let (true, Some(site)) = (chrome(), site()) else { return };
    let browser = Browser::new(name, 5);
    let a = browser.start("a", &[]);
    a.ok(&["goto", &format!("{}/download", site.url)]);
    browser.kill(browser.wait_browsers(1, Duration::from_secs(5))[0]);
    std::thread::sleep(Duration::from_millis(300));
    let mut asked = Instant::now();
    let (success, r) = after_crash(&a, &["eval", "1"]);
    let mut answered = Instant::now();
    assert!(success && r["recovered"]["browser"] == "relaunched", "{r}");
    // A crash is a second one only within CRASH_LOOP of the relaunch, and
    // finding the relaunched browser's process can take longer than that
    // (a process listing takes seconds on a busy Windows runner): a crash
    // after it is recovered from again, as it should be, and proves nothing
    // about the loop. Crash again until one lands inside it.
    let mut late = Vec::new();
    let r = loop {
        browser.kill(browser.wait_browsers(1, Duration::from_secs(5))[0]);
        std::thread::sleep(pause);
        let sent = Instant::now();
        let (_, r) = after_crash(&a, &["eval", "1"]);
        // Bounds of the session's time from its relaunch to this crash.
        let (least, most) = (sent - answered, asked.elapsed());
        if r["error"].as_str().is_some_and(|e| e.contains("crashed again")) {
            assert!(least < CRASH_LOOP, "a crash {least:?} after the relaunch is not a second one: {r}");
            break r;
        }
        late.push(most);
        assert!(
            most >= CRASH_LOOP && r["recovered"]["browser"] == "relaunched" && late.len() < 3,
            "the crashes {late:?} after a relaunch did not end the session: {r}\n{}",
            a.log_tail(15)
        );
        (asked, answered) = (sent, Instant::now());
    };
    let err = r["error"].as_str().unwrap_or_default();
    assert!(err.contains("start"), "{r}\n{}", a.log_tail(15));
    // Gone before that answer: the `start` below makes a new session instead
    // of finding this one on its way out (which said "already running").
    assert!(!std::path::Path::new(&a.sock).exists(), "the ended session's socket is still there");
    let a = browser.start("a", &[]);
    assert_eq!(a.text(&["eval", "1 + 1"]), "2");
}

/// A host whose directory was removed (a test's temp dir, a temp cleaner)
/// can never be reached again: once its sessions are gone it closes its
/// browser, without waiting out the grace period, and the files of a host
/// started at the same paths after the directory was made again stay.
#[cfg(unix)]
#[test]
fn a_host_nobody_can_reach_closes_and_leaves_the_next_hosts_files() {
    if !chrome() {
        return;
    }
    let runtime = tempfile::Builder::new().prefix("nv-gone").tempdir_in("/tmp").unwrap();
    let dir = runtime.path().join("navigera");
    let browser = Browser::new("gone", 60);
    let start = |name: &str| {
        let s = browser.session(name);
        let mut cmd = browser.command();
        cmd.env("XDG_RUNTIME_DIR", runtime.path());
        let r = s.run_with(cmd, &["start", "--download-dir", &s.downloads_str()]);
        assert!(r.0 && r.1["ok"] == true, "start {name}: {}", r.1);
        s
    };
    let a = start("a");
    let first = browser.wait_browsers(1, Duration::from_secs(5));
    assert_eq!(first.len(), 1, "one browser");

    // Kept while a session is on it.
    std::fs::remove_dir_all(&dir).unwrap();
    std::thread::sleep(Duration::from_millis(800));
    assert_eq!(a.text(&["eval", "1 + 1"]), "2", "a connected session carries on");
    assert_eq!(browser.browsers(), first);

    // The next session makes the directory again, and a host at the same paths.
    let b = start("b");
    assert_eq!(b.sessions_on_browser(), "shared (1 session)");
    a.ok(&["quit"]);
    eventually("the host nobody can reach closes its browser, well inside its grace", Duration::from_secs(10), || {
        let now = browser.browsers();
        now.len() == 1 && !now.contains(&first[0])
    });

    // The new host's socket and pid file are still there: the next session joins it.
    let pids: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "pid"))
        .collect();
    assert_eq!(pids.len(), 1, "the new host's pid file: {pids:?}");
    let c = start("c");
    assert_eq!(c.sessions_on_browser(), "shared (2 sessions)");
    assert_eq!(browser.browsers().len(), 1, "one browser for b and c");
}

/// What a session had set is still set after a crash: its routes, or a test
/// with a mocked API would go on against the live one, its credentials and
/// its answer to dialogs. Stored state comes back as the page last had it,
/// not as `state load` first gave it: newer, or cleared by a sign-out, also
/// on a site that no tab is on any more. A site not opened yet gets its own.
#[test]
fn a_crash_keeps_what_the_session_had_set() {
    let (true, Some(site)) = (chrome(), site()) else { return };
    let browser = Browser::new("settings", 5);
    let s = browser.start("s", &[]);
    let page = format!("{}/effects", site.url);
    let second = page.replace("127.0.0.1", "localhost");
    let signed_out = page.replace("127.0.0.1", "third.localhost");
    let left = page.replace("127.0.0.1", "fourth.localhost");
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("state.json").display().to_string();
    let origin = |url: &str| url.trim_end_matches("/effects").to_string();
    let item = |value: &str| serde_json::json!([{ "name": "token", "value": value }]);
    let state = serde_json::json!({ "cookies": [], "origins": [
        { "origin": origin(&page), "localStorage": item("first") },
        { "origin": origin(&second), "localStorage": item("second site") },
        { "origin": origin(&signed_out), "localStorage": item("signed in") },
        { "origin": origin(&left), "localStorage": item("signed in there") },
    ] });
    std::fs::write(&file, state.to_string()).unwrap();
    s.ok(&["state", "load", &file]);
    s.ok(&["route", "**/api/*", "--body", "mocked"]);
    s.ok(&["dialog", "--accept", "--prompt-text", "Ada"]);
    s.ok(&["set", "timezone", "Asia/Tokyo"]);
    s.ok(&["goto", &left]);
    assert_eq!(s.ok(&["eval", "localStorage.token"]), "signed in there");
    s.ok(&["eval", "localStorage.clear(); 1"]);
    snapshot_missing(0, Instant::now(), &s);
    s.ok(&["goto", &page]);
    assert_eq!(s.ok(&["init-script"]), "(no init scripts)", "stored state is not the user's script");
    s.ok(&["eval", "localStorage.token = 'newest'; 1"]);
    s.ok(&["tab-new", &signed_out]);
    assert_eq!(s.ok(&["eval", "localStorage.token"]), "signed in");
    s.ok(&["eval", "localStorage.clear(); 1"]);
    s.ok(&["tab-select", "0"]);
    snapshot_missing(0, Instant::now(), &s);
    browser.kill(browser.wait_browsers(1, Duration::from_secs(5))[0]);
    std::thread::sleep(Duration::from_millis(300));
    let (success, r) = after_crash(&s, &["eval", "localStorage.token"]);
    assert!(success && r["recovered"].is_object(), "{r}");
    assert_eq!(r["result"], "newest", "{r}");
    let now = "(async () => [await (await fetch('/api/x')).text(), prompt('who?'), \
               Intl.DateTimeFormat().resolvedOptions().timeZone])()";
    assert_eq!(s.ok(&["eval", now]), serde_json::json!(["mocked", "Ada", "Asia/Tokyo"]));
    s.ok(&["tab-select", "1"]);
    assert_eq!(s.ok(&["eval", "localStorage.token ?? 'none'"]), "none", "the sign-out holds");
    s.ok(&["tab-close"]);
    s.ok(&["goto", &second]);
    assert_eq!(s.ok(&["eval", "localStorage.token"]), "second site");
    s.ok(&["goto", &left]);
    assert_eq!(
        s.ok(&["eval", "localStorage.token ?? 'none'"]),
        "none",
        "nor does one on a site left since come undone"
    );
    // A clean slate has none of it left, and keeps the settings.
    s.ok(&["reset"]);
    s.ok(&["goto", &page]);
    assert_eq!(s.ok(&["eval", "localStorage.token ?? 'none'"]), "none");
    assert_eq!(s.ok(&["eval", now]), serde_json::json!(["mocked", "Ada", "Asia/Tokyo"]));
}

/// Sessions with a list (`--allow-domains`) share a browser of theirs, each
/// kept to its own list by every way out of a page, and a crash of that
/// browser changes nothing about it.
#[test]
fn sessions_with_lists_keep_to_them_side_by_side_and_after_a_crash() {
    let (true, Some(site)) = (chrome(), site()) else { return };
    let browser = Browser::new("lists", 5);
    let a = browser.start("a", &["--allow-domains", "127.0.0.1"]);
    let b = browser.start("b", &["--allow-domains", "localhost"]);
    let plain = browser.start("plain", &[]);
    let (page, by_name) = (format!("{}/effects", site.url), site.url.replace("127.0.0.1", "localhost") + "/effects");
    let each_keeps_to_its_list = |when: &str| {
        for (s, home, theirs, away) in [(&a, &page, "127.0.0.1", "localhost"), (&b, &by_name, "localhost", "127.0.0.1")]
        {
            // Listeners of their own for each: what one session may send
            // comes late too (QUIC repeats itself).
            let (theirs, away) = (Elsewhere::at(theirs), Elsewhere::at(away));
            s.ok(&["goto", home]);
            s.ok(&["eval", away.script()]);
            s.ok(&["eval", theirs.script()]);
            theirs.arrivals_with(&["websocket", "shared worker"]);
            assert_eq!(away.arrivals(), Vec::<&str>::new(), "{when}: {home}");
        }
        assert!(a.fails(&["goto", &by_name]).contains("refused by --allow-domains"), "{when}");
    };
    each_keeps_to_its_list("side by side");
    // The control: a session without a list does reach another site.
    let anywhere = Elsewhere::at("127.0.0.1");
    plain.ok(&["goto", &by_name]);
    plain.ok(&["eval", anywhere.script()]);
    anywhere.arrivals_with(&["websocket", "webrtc stun", "webtransport", "shared worker"]);

    assert_eq!(browser.wait_browsers(2, Duration::from_secs(5)).len(), 2, "one for the lists, one for the rest");
    let listed = processes().into_iter().find(|(_, _, cmd)| {
        cmd.contains(&browser.marker) && !cmd.contains("--type=") && cmd.contains("--webrtc-ip-handling-policy=")
    });
    browser.kill(listed.expect("the browser of the sessions with lists").0);
    std::thread::sleep(Duration::from_millis(300));
    for s in [&a, &b] {
        let (success, r) = after_crash(s, &["eval", "1"]);
        assert!(success && r["recovered"].is_object(), "{r}");
    }
    each_keeps_to_its_list("after the crash");
}

/// The page requests that `newtab_site.py` had since the last look, without
/// the browser's name and the user.
fn pages_asked_for(site: &Site) -> Vec<String> {
    let log = ureq::get(format!("{}/log", site.url)).call().unwrap().body_mut().read_to_string().unwrap();
    let log: Vec<String> = serde_json::from_str(&log).unwrap();
    log.iter().map(|line| line.split(' ').take(2).collect::<Vec<_>>().join(" ")).collect()
}

/// The browser holds every new tab while a session wants its own held. Each
/// is let go by its own session or by the host, never by one that hangs.
#[cfg(unix)]
#[test]
fn a_session_that_hangs_holds_no_tab_of_another() {
    let (true, Some(site)) = (chrome(), site_of("newtab_site.py")) else { return };
    let browser = Browser::new("hangs", 5);
    let [stopped, other, plain] = ["stopped", "other", "plain"].map(|name| browser.start(name, &[]));
    stopped.ok(&["set", "headers", "X-Mine: stopped"]);
    other.ok(&["set", "headers", "X-Mine: other"]);
    for s in [&stopped, &other, &plain] {
        s.ok(&["goto", &site.url]);
    }
    let server = processes().into_iter().find(|(_, _, cmd)| cmd.contains(&stopped.sock) && cmd.contains(" serve"));
    let server = server.expect("the session's server").0.to_string();
    let signal = |name: &str| assert!(Command::new("kill").args([name, &server]).status().unwrap().success());
    // It hangs before its page opens a tab, which waits for /go.
    stopped.ok(&["click", "--text", "later"]);
    signal("-STOP");
    ureq::get(format!("{}/go", site.url)).call().unwrap();
    std::thread::sleep(Duration::from_millis(500));
    let mut asked = Vec::new();
    for s in [&other, &plain] {
        s.ok(&["click", "--text", "link"]);
        assert_eq!(s.ok(&["title"]), "page");
        s.ok(&["tab-new", &format!("{}/page?new", site.url)]);
        assert_eq!(s.ok(&["title"]), "page");
        asked.append(&mut pages_asked_for(&site));
    }
    signal("-CONT");
    assert_eq!(asked, ["/page?link other", "/page?new other", "/page?link None", "/page?new None"]);
    // It goes on where it was, and its tab with its settings.
    let deadline = Instant::now() + Duration::from_secs(10);
    while stopped.ok(&["title"]) != "page" {
        assert!(Instant::now() < deadline, "the tab of the session that hung: {}", stopped.ok(&["tab-list"]));
        std::thread::sleep(Duration::from_millis(200));
    }
    assert_eq!(pages_asked_for(&site), ["/page?later stopped"]);
}

/// The browser that replaces a crashed one holds new tabs too, and so does a
/// session's new context.
#[test]
fn a_new_tab_has_the_settings_after_a_crash_and_a_reset() {
    let (true, Some(site)) = (chrome(), site_of("newtab_site.py")) else { return };
    let browser = Browser::new("tabs", 5);
    let s = browser.start("s", &[]);
    s.ok(&["set", "headers", "X-Mine: kept"]);
    s.ok(&["goto", &site.url]);
    browser.kill(browser.wait_browsers(1, Duration::from_secs(5))[0]);
    std::thread::sleep(Duration::from_millis(300));
    let (success, r) = after_crash(&s, &["title"]);
    assert!(success && r["recovered"].is_object(), "{r}");
    for (reset, mine) in [(&[][..], "kept"), (&["reset"], "kept"), (&["reset", "--all"], "None")] {
        if !reset.is_empty() {
            s.ok(reset);
            s.ok(&["goto", &site.url]);
        }
        s.ok(&["click", "--text", "link"]);
        assert_eq!(s.ok(&["title"]), "page");
        assert_eq!(pages_asked_for(&site), [format!("/page?link {mine}")], "{reset:?}");
    }
}
