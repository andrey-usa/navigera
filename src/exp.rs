//! Experiment only: where a session's command spends its time, one JSON
//! line per command in the file `NV_EXP_TIMES` names (server side), and
//! one per client process in `NV_EXP_CLI_TIMES`.

use std::sync::Mutex;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

struct Marks {
    t0: Option<Instant>,
    marks: Vec<(String, f64)>,
}

static MARKS: Mutex<Marks> = Mutex::new(Marks { t0: None, marks: Vec::new() });

pub fn epoch_ms() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64() * 1000.0).unwrap_or(0.0)
}

fn on() -> bool {
    std::env::var_os("NV_EXP_TIMES").is_some()
}

pub fn knob(name: &str) -> bool {
    std::env::var(name).is_ok_and(|v| !v.is_empty() && v != "0")
}

/// A command came in.
pub fn begin() {
    if !on() {
        return;
    }
    if let Ok(mut m) = MARKS.lock() {
        m.t0 = Some(Instant::now());
        m.marks.clear();
        m.marks.push(("t0_epoch".into(), epoch_ms()));
    }
}

/// `name` happened now (ms since the command came in).
pub fn mark(name: &str) {
    if !on() {
        return;
    }
    if let Ok(mut m) = MARKS.lock() {
        if let Some(t0) = m.t0 {
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            m.marks.push((name.to_string(), ms));
        }
    }
}

/// A value of its own (a browser timestamp, say).
pub fn value(name: &str, v: f64) {
    if !on() {
        return;
    }
    if let Ok(mut m) = MARKS.lock() {
        if m.t0.is_some() {
            m.marks.push((name.to_string(), v));
        }
    }
}

/// The command's answer is about to be written: its line.
pub fn end(op: &str) {
    let Ok(path) = std::env::var("NV_EXP_TIMES") else { return };
    let Ok(mut m) = MARKS.lock() else { return };
    let Some(t0) = m.t0.take() else { return };
    let mut map = serde_json::Map::new();
    map.insert("op".into(), serde_json::json!(op));
    for (k, v) in m.marks.drain(..) {
        map.insert(k, serde_json::json!((v * 1000.0).round() / 1000.0));
    }
    map.insert("done".into(), serde_json::json!((t0.elapsed().as_secs_f64() * 1e6).round() / 1000.0));
    let line = format!("{}\n", serde_json::Value::Object(map));
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = std::io::Write::write_all(&mut f, line.as_bytes());
    }
}

/// A client process's line: its marks (ms since `started`) and request.
pub fn client_line(started: Instant, start_epoch: f64, marks: &[(&str, Instant)], request: &str) {
    let Ok(path) = std::env::var("NV_EXP_CLI_TIMES") else { return };
    let mut map = serde_json::Map::new();
    map.insert("start_epoch".into(), serde_json::json!(start_epoch));
    for (k, t) in marks {
        map.insert(k.to_string(), serde_json::json!(t.duration_since(started).as_secs_f64() * 1000.0));
    }
    map.insert("req".into(), serde_json::json!(request));
    let line = format!("{}\n", serde_json::Value::Object(map));
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = std::io::Write::write_all(&mut f, line.as_bytes());
    }
}
