//! Opt-in phase timings: set `NAVIGERA_TIMINGS=1` and navigera prints one
//! `NAVIGERA_TIMINGS {"phase": ms, ...}` line to stderr when it shuts down.
//!
//! This is how launch and teardown cost is attributed (spawn → DevTools URL,
//! WebSocket connect, first page, close) instead of guessed; the benchmark
//! ladder records these lines for every navigera run.

use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

static PHASES: Mutex<Vec<(&'static str, f64)>> = Mutex::new(Vec::new());

/// True when `NAVIGERA_TIMINGS` is set. Read once: a process keeps the
/// environment it started with, and a read of it costs thousands of
/// instructions a call where this is asked several times an action.
pub fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("NAVIGERA_TIMINGS").is_some())
}

/// Record `name` as the time elapsed since `since`.
pub fn record(name: &'static str, since: Instant) {
    if !enabled() {
        return;
    }
    if let Ok(mut phases) = PHASES.lock() {
        phases.push((name, since.elapsed().as_secs_f64() * 1000.0));
    }
}

/// Print the recorded phases (once, at shutdown) when enabled.
pub fn report() {
    if !enabled() {
        return;
    }
    let Ok(phases) = PHASES.lock() else { return };
    let map: serde_json::Map<String, serde_json::Value> =
        phases.iter().map(|(name, ms)| (name.to_string(), serde_json::json!((ms * 1000.0).round() / 1000.0))).collect();
    eprintln!("NAVIGERA_TIMINGS {}", serde_json::Value::Object(map));
}

/// Diagnostic line on stderr, only with `NAVIGERA_VERBOSE` set (or `NAVIGERA_TIMINGS`):
/// agents read stderr too, so routine launch chatter costs them tokens.
pub fn log(line: &str) {
    static VERBOSE: OnceLock<bool> = OnceLock::new();
    if *VERBOSE.get_or_init(|| std::env::var_os("NAVIGERA_VERBOSE").is_some()) || enabled() {
        eprintln!("{line}");
    }
}

/// Something that takes this long says where the time went (see [`Steps`]).
pub const SLOW: Duration = Duration::from_secs(5);

/// The steps of something that is over in a second or two, a browser's start.
/// When it took [`SLOW`] or longer, one line on stderr (a session's log, or
/// the shared browser's) says how long each step took. Now and then a new
/// Chrome stands still for 15 to 20 s on Windows, and nothing said where.
pub struct Steps {
    what: &'static str,
    begun: Instant,
    last: Instant,
    taken: Vec<(&'static str, Duration)>,
}

impl Steps {
    pub fn of(what: &'static str) -> Self {
        let now = Instant::now();
        Self { what, begun: now, last: now, taken: Vec::new() }
    }

    /// The step that has just ended.
    pub fn ended(&mut self, step: &'static str) {
        let now = Instant::now();
        self.taken.push((step, now - self.last));
        self.last = now;
    }

    /// The line, if all of it took `slow` or longer. What came after the last
    /// step that ended is in it too: that step did not end.
    fn line(&self, slow: Duration) -> Option<String> {
        let all = self.begun.elapsed();
        if all < slow {
            return None;
        }
        let steps: Vec<String> =
            self.taken.iter().map(|(step, took)| format!("{step} {} ms", took.as_millis())).collect();
        Some(format!(
            "navigera: {} took {} ms: {}, then {} ms",
            self.what,
            all.as_millis(),
            steps.join(", "),
            self.last.elapsed().as_millis()
        ))
    }
}

impl Drop for Steps {
    fn drop(&mut self) {
        if let Some(line) = self.line(SLOW) {
            eprintln!("{line}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slow_steps_say_where_the_time_went() {
        let mut steps = Steps::of("the browser's start");
        std::thread::sleep(Duration::from_millis(20));
        steps.ended("its process");
        steps.ended("its address");
        assert_eq!(steps.line(SLOW), None);
        let line = steps.line(Duration::from_millis(20)).unwrap();
        let ms: Vec<u64> = line.split(' ').filter_map(|word| word.parse().ok()).collect();
        assert!(line.starts_with("navigera: the browser's start took "), "{line}");
        assert!(line.contains("its process ") && line.contains(", its address ") && line.contains(", then "), "{line}");
        assert!(ms.len() == 4 && ms[1] >= 20 && ms[0] >= ms[1], "{line}");
    }
}
