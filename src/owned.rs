//! A browser navigera starts ends with navigera.
//!
//! [`Owned`] holds its process and ends it when it is dropped, with
//! everything it started: on Unix it leads a process group of its own, on
//! Windows it is in a job (`cdp::procjob`). So a start that fails half-way
//! leaves nothing running.
//!
//! What if navigera goes first? Chrome notices by itself: the pipe it is
//! driven through closes. A browser behind a port doesn't. It would run on,
//! with no one left to use or to close it, so it is tied to this process
//! ([`Owned::spawn_tied`]):
//!
//! - SIGHUP, SIGINT and SIGTERM (Ctrl-C on `serve`, an MCP client that ends
//!   its server) end it first, and then this process as before. That is for
//!   navigera's own program ([`end_on_signals`]): the library leaves the
//!   signals of the program it is part of alone.
//! - On Linux the kernel ends it when this process is killed outright or
//!   crashes. macOS has nothing like that.
//! - On Windows the job ends it, whatever ended this process.

use std::process::{Child, ChildStderr, Command, ExitStatus};

use crate::cdp::procjob::ProcJob;

/// The process of a browser, an app or a driver that navigera started.
pub struct Owned {
    child: Child,
    /// The process group it leads, until that is ended: from then on the
    /// number can be another program's.
    #[cfg(unix)]
    group: Option<i32>,
    job: Option<ProcJob>,
}

impl Owned {
    /// Start one that notices by itself when this process is gone.
    pub fn spawn(cmd: &mut Command) -> std::io::Result<Owned> {
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(cmd, 0);
        let child = cmd.spawn()?;
        Ok(Owned {
            #[cfg(unix)]
            group: Some(child.id() as i32),
            // Before it starts processes of its own, so they are in it too.
            job: ProcJob::contain(&child),
            child,
        })
    }

    /// Start one that doesn't, tied to this process.
    pub fn spawn_tied(cmd: &mut Command) -> std::io::Result<Owned> {
        #[cfg(target_os = "linux")]
        end_with_this_process(cmd);
        let owned = Self::spawn(cmd)?;
        #[cfg(unix)]
        tie(owned.id() as i32);
        Ok(owned)
    }

    pub fn id(&self) -> u32 {
        self.child.id()
    }

    pub fn take_stderr(&mut self) -> Option<ChildStderr> {
        self.child.stderr.take()
    }

    /// How the process that was started exited, once it has. The browser
    /// can run on without it: Edge's launcher starts the real one and
    /// exits.
    pub fn exited(&mut self) -> Option<ExitStatus> {
        self.child.try_wait().ok().flatten()
    }

    /// The same for a browser that no longer answers: once its process has
    /// exited, what it left running ends too.
    pub fn over(&mut self) -> Option<ExitStatus> {
        let status = self.exited()?;
        self.end();
        Some(status)
    }

    /// End it now, with everything it started. Ending only the browser
    /// process left Chrome's network and storage services alive for a few
    /// ms, writing `Default/Reporting and NEL` and friends into a profile
    /// that was being deleted (3 leaked profile dirs in 24 local cold
    /// runs).
    pub fn end(&mut self) {
        #[cfg(unix)]
        if let Some(group) = self.group.take() {
            // SAFETY: a plain syscall on the group made at the spawn; one
            // that is gone answers ESRCH.
            unsafe {
                kill(-group, SIGKILL);
            }
            untie(group);
        }
        if let Some(job) = &self.job {
            job.terminate();
        }
        let _ = self.child.kill();
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        self.end();
        let _ = self.child.wait();
    }
}

/// Have the kernel end the process that `cmd` starts when this one ends.
/// It goes by the thread that starts it, so this is for the main thread
/// alone, which lives as long as the process.
#[cfg(target_os = "linux")]
fn end_with_this_process(cmd: &mut Command) {
    use std::os::unix::process::CommandExt;
    extern "C" {
        fn prctl(option: i32, ...) -> i32;
        fn getppid() -> i32;
    }
    const PR_SET_PDEATHSIG: i32 = 1;
    const ESRCH: i32 = 3;
    if std::thread::current().name() != Some("main") {
        return;
    }
    let us = std::process::id() as i32;
    // SAFETY: only prctl and getppid, async-signal-safe, between fork and
    // exec.
    unsafe {
        cmd.pre_exec(move || {
            prctl(PR_SET_PDEATHSIG, SIGKILL as std::ffi::c_ulong);
            // Ended before the call: nothing would tell it.
            if getppid() == us {
                Ok(())
            } else {
                Err(std::io::Error::from_raw_os_error(ESRCH))
            }
        });
    }
}

#[cfg(unix)]
extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
    fn raise(sig: i32) -> i32;
    fn signal(sig: i32, handler: usize) -> usize;
}
// The same on Linux and macOS.
#[cfg(unix)]
const SIGHUP: i32 = 1;
#[cfg(unix)]
const SIGINT: i32 = 2;
#[cfg(unix)]
const SIGKILL: i32 = 9;
#[cfg(unix)]
const SIGTERM: i32 = 15;
#[cfg(unix)]
const SIG_DFL: usize = 0;
#[cfg(unix)]
const SIG_ERR: usize = usize::MAX;

/// The process groups tied to this process; 0 is a free place.
#[cfg(unix)]
static TIED: [std::sync::atomic::AtomicI32; 64] = [const { std::sync::atomic::AtomicI32::new(0) }; 64];

#[cfg(unix)]
fn tie(group: i32) {
    use std::sync::atomic::Ordering::SeqCst;
    let _ = TIED.iter().find(|place| place.compare_exchange(0, group, SeqCst, SeqCst).is_ok());
}

#[cfg(unix)]
fn untie(group: i32) {
    use std::sync::atomic::Ordering::SeqCst;
    let _ = TIED.iter().find(|place| place.compare_exchange(group, 0, SeqCst, SeqCst).is_ok());
}

/// Let SIGHUP, SIGINT and SIGTERM end the tied browsers before this
/// process. Called once, as a program starts; a signal it was started to
/// ignore (`nohup`) stays ignored.
pub fn end_on_signals() {
    #[cfg(unix)]
    for sig in [SIGHUP, SIGINT, SIGTERM] {
        // SAFETY: the handler does only what a signal handler may.
        unsafe {
            let before = signal(sig, end_tied_and_us as extern "C" fn(i32) as usize);
            if before != SIG_DFL && before != SIG_ERR {
                signal(sig, before);
            }
        }
    }
}

/// End the tied browsers, then this process as the signal would have.
#[cfg(unix)]
extern "C" fn end_tied_and_us(sig: i32) {
    // SAFETY: loads, kill, signal and raise, all async-signal-safe.
    unsafe {
        for group in &TIED {
            let group = group.load(std::sync::atomic::Ordering::SeqCst);
            if group > 1 {
                kill(-group, SIGKILL);
            }
        }
        signal(sig, SIG_DFL);
        raise(sig);
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::io::{BufRead as _, BufReader, Read as _};
    use std::process::{ChildStdout, Stdio};
    use std::time::{Duration, Instant};

    /// `script` as a browser: it and what it starts write to one pipe.
    /// Returns once it has said `up`.
    fn started(script: &str) -> (Owned, BufReader<ChildStdout>) {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", script]).stdout(Stdio::piped());
        let mut owned = Owned::spawn_tied(&mut cmd).unwrap();
        let mut out = BufReader::new(owned.child.stdout.take().unwrap());
        assert_eq!(out.by_ref().lines().next().unwrap().unwrap(), "up");
        (owned, out)
    }

    /// Whether `out` ends within `wait`: nothing that writes to it runs.
    fn ends(mut out: BufReader<ChildStdout>, wait: Duration) -> bool {
        let (done, end) = std::sync::mpsc::channel();
        std::thread::spawn(move || done.send(out.read_to_end(&mut Vec::new()).is_ok()));
        end.recv_timeout(wait) == Ok(true)
    }

    fn eventually<T>(mut f: impl FnMut() -> Option<T>) -> T {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match f() {
                Some(v) => return v,
                None => assert!(Instant::now() < deadline, "never happened"),
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    const LONG: Duration = Duration::from_secs(10);

    #[test]
    fn a_browser_ends_with_its_owner_and_so_does_what_it_started() {
        let (owned, out) = started("sleep 60 & echo up; wait");
        drop(owned);
        assert!(ends(out, LONG), "still running");
    }

    /// Edge's launcher exits once the browser runs. That is no end of it,
    /// and the browser still ends with its owner.
    #[test]
    fn a_launcher_that_exits_leaves_its_browser_running() {
        let (mut owned, out) = started("sleep 60 & echo up");
        assert!(eventually(|| owned.exited()).success());
        let (told, ended) = std::sync::mpsc::channel();
        std::thread::spawn(move || told.send(ends(out, LONG)));
        assert!(ended.recv_timeout(Duration::from_millis(200)).is_err(), "it ended with its launcher");
        drop(owned);
        assert_eq!(ended.recv(), Ok(true), "still running");
    }

    /// Once a crash is noticed, what is left ends, and the number of the
    /// group is never used again: it can be another program's.
    #[test]
    fn what_a_crashed_browser_left_ends_once() {
        let (mut owned, out) = started("sleep 60 & echo up; exit 3");
        assert_eq!(eventually(|| owned.over()).code(), Some(3));
        assert!(ends(out, LONG), "still running");
        assert_eq!(owned.group, None);
        assert!(!TIED.iter().any(|g| g.load(std::sync::atomic::Ordering::SeqCst) == owned.id() as i32));
        assert_eq!(owned.over().and_then(|s| s.code()), Some(3), "how it ended is still known");
    }

    /// The program that the test below ends by a signal.
    #[test]
    #[ignore = "started by a_signal_ends_a_tied_browser_first"]
    fn a_program_with_a_tied_browser() {
        end_on_signals();
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "sleep 60 & wait"]);
        let mut owned = Owned::spawn_tied(&mut cmd).unwrap();
        println!("up");
        let _ = owned.child.wait();
    }

    /// A tied browser ends before the program, and the program ends by the
    /// signal it got. One it was started to ignore stays ignored. The
    /// browser is started on a test's thread, so on Linux this isn't the
    /// kernel's doing.
    #[test]
    fn a_signal_ends_a_tied_browser_first() {
        use std::os::unix::process::{CommandExt as _, ExitStatusExt as _};
        const SIG_IGN: usize = 1;
        for (sig, ignored) in [(SIGHUP, 0), (SIGINT, 0), (SIGTERM, 0), (SIGTERM, SIGHUP)] {
            let mut cmd = Command::new(std::env::current_exe().unwrap());
            cmd.args(["owned::tests::a_program_with_a_tied_browser", "--exact", "--ignored", "--nocapture"])
                .args(["--test-threads", "2"])
                .stdout(Stdio::piped());
            if ignored != 0 {
                // SAFETY: signal is async-signal-safe, between fork and exec.
                unsafe {
                    cmd.pre_exec(move || {
                        signal(ignored, SIG_IGN);
                        Ok(())
                    });
                }
            }
            let mut us = cmd.spawn().unwrap();
            let pid = us.id() as i32;
            // SAFETY: a plain syscall on our own child.
            let send = |sig: i32| assert_eq!(unsafe { kill(pid, sig) }, 0);
            let mut out = BufReader::new(us.stdout.take().unwrap());
            let mut line = String::new();
            while !line.ends_with("up\n") {
                assert_ne!(out.read_line(&mut line).unwrap(), 0, "it ended early: {line}");
            }
            if ignored != 0 {
                send(ignored);
                std::thread::sleep(Duration::from_millis(300));
            }
            send(sig);
            assert_eq!(us.wait().unwrap().signal(), Some(sig), "ignored: {ignored}");
            assert!(ends(out, LONG), "signal {sig}: still running");
        }
    }
}
