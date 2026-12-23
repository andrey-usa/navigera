//! Opt-in phase timings: set `NAVIGERA_TIMINGS=1` and navigera prints one
//! `NAVIGERA_TIMINGS {"phase": ms, ...}` line to stderr when it shuts down.
//!
//! This is how launch and teardown cost is attributed (spawn → DevTools URL,
//! WebSocket connect, first page, close) instead of guessed; the benchmark
//! ladder records these lines for every navigera run.

use std::sync::{Mutex, OnceLock};
use std::time::Instant;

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
