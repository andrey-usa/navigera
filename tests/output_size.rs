//! What an agent reads costs it tokens on every later turn, so what
//! navigera prints is held to a size: one session on the local Acme Supply
//! site (`bench/site/server.py`), each command's compact output counted in
//! bytes, against the budget below. A change that prints more fails here;
//! one that should print more raises the number in the same commit.
//!
//! Bytes, not tokens: every model counts tokens its own way, and a tokenizer
//! would be one more dependency. Refs and the port count as one digit, since
//! their length is the browser's and the system's to choose.

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};

struct Stop(Child);

impl Drop for Stop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// `text` with each run of digits after `mark` as one `0`.
fn one_digit(text: &str, mark: &str) -> String {
    let mut parts = text.split(mark);
    let mut out = parts.next().unwrap_or_default().to_string();
    for part in parts {
        out += mark;
        out += "0";
        out += part.trim_start_matches(|c: char| c.is_ascii_digit());
    }
    out
}

/// A command, and the most bytes it may print.
const BUDGET: &[(&str, usize)] = &[
    ("start", 24),
    ("goto {base}/shop", 40),
    ("ax", 3100),
    ("ax --grep Titanium", 580),
    ("click --text Accept", 130),
    ("goto {base}/shop/p/103", 48),
    ("ax", 600),
    ("goto {base}/preferences", 48),
    ("ax --selector main", 6850),
    ("select --selector select[name=currency] EUR", 60),
    ("goto {base}/login", 48),
    ("fill --label Email demo@acme.test", 3),
    ("fill --label Password hunter2", 3),
    ("click --role button --name Sign", 90),
    ("ax --selector main", 1030),
    ("click --text Next", 1260),
    ("quit", 16),
];

/// The skill an agent loads before its first command, both variants.
const SKILL: usize = 4300;

#[test]
fn the_skill_stays_small() {
    for path in ["skills/navigera/SKILL.md", "plugin/navigera/SKILL.md"] {
        let text = std::fs::read_to_string(format!("{}/{path}", env!("CARGO_MANIFEST_DIR"))).unwrap();
        let size = text.replace("\r\n", "\n").len();
        assert!(size <= SKILL, "{path} is {size} bytes, over {SKILL}: every session reads all of it");
    }
}

#[test]
fn a_session_prints_no_more_than_its_budget() {
    let found = navigera::browser::resolve_executable_for(None, true).is_some();
    if !found {
        assert!(std::env::var_os("NAVIGERA_REQUIRE_BROWSER").is_none(), "no Chrome/Chromium was found");
        eprintln!("skipped: no Chrome/Chromium found");
        return;
    }
    let python = if cfg!(windows) { "python" } else { "python3" };
    let mut site = Command::new(python)
        .args([concat!(env!("CARGO_MANIFEST_DIR"), "/bench/site/server.py"), "--port", "0"])
        .stdout(Stdio::piped())
        .spawn()
        .expect("the site starts");
    let mut line = String::new();
    BufReader::new(site.stdout.take().unwrap()).read_line(&mut line).unwrap();
    let _site = Stop(site);
    let base = line.trim().strip_prefix("LISTENING ").expect("the site says where it listens").to_string();

    let session = format!("nv-size-{}", std::process::id());
    let run = |line: &str| {
        let args = line.split(' ').map(|a| a.replace("{base}", &base));
        let out = Command::new(env!("CARGO_BIN_EXE_navigera"))
            .env_remove("NAVIGERA_OUTPUT")
            .args(["-s", &session])
            .args(args)
            .stdin(Stdio::null())
            .output()
            .expect("run navigera");
        let text = String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "`{line}` failed: {text}");
        let text = text.replace("\r\n", "\n").replace(&session, "work");
        one_digit(&one_digit(&text, "ref="), "127.0.0.1:")
    };
    let (mut over, mut table, mut total, mut most) = (Vec::new(), String::new(), 0, 0);
    let printed: Vec<String> = BUDGET.iter().map(|(line, _)| run(line)).collect();
    for ((line, budget), text) in BUDGET.iter().zip(&printed) {
        let size = text.len();
        table += &format!("{size:>6} of {budget:>6}  {line}\n");
        (total, most) = (total + size, most + budget);
        if size > *budget {
            over.push(format!("`{line}` printed {size} bytes, over {budget}:\n{text}"));
        }
    }
    println!("{table}{total:>6} of {most:>6}");
    assert!(over.is_empty(), "{}\n{table}", over.join("\n"));
}
