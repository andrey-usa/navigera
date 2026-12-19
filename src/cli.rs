//! The `navigera` command line, as a function: the `navigera` binary is
//! this, and a program that embeds navigera (bitti) can offer the same
//! commands, its own executable then serving the sessions it starts.

use std::io::{self, Write};
use std::process::ExitCode;

use crate::protocol::{self, ArgsError};

/// Run the CLI on `args` (the program name first, as `std::env::args()`).
/// How this binary was called (`navigera`, or `bitti navigera` from
/// inside bitti), for the commands a message tells to run.
static PROGRAM: std::sync::OnceLock<String> = std::sync::OnceLock::new();

pub(crate) fn program() -> &'static str {
    PROGRAM.get().map_or("navigera", String::as_str)
}

/// Experiment only: when this process's main began.
pub(crate) static MAIN_AT: std::sync::OnceLock<(std::time::Instant, f64)> = std::sync::OnceLock::new();

pub fn main(args: impl IntoIterator<Item = String>) -> ExitCode {
    let _ = MAIN_AT.set((std::time::Instant::now(), crate::exp::epoch_ms()));
    let args: Vec<String> = args.into_iter().collect();
    if let Some(first) = args.first() {
        let name = std::path::Path::new(first).file_name().map_or(first.clone(), |f| f.to_string_lossy().into_owned());
        let _ = PROGRAM.set(name);
    }
    // Panics now go to stderr, which stays clean: Chrome's own stderr is piped
    // (and drained) inside the launch, so its DBus noise can't mask our output.
    let parsed = match protocol::parse_args(args) {
        Ok(parsed) => parsed,
        Err(ArgsError::Help(text)) => {
            println!("{text}");
            return ExitCode::SUCCESS;
        }
        Err(ArgsError::Invalid(message)) => {
            eprintln!("navigera: {message}");
            return ExitCode::from(2);
        }
    };

    let stdout = io::stdout();
    let mut output = stdout.lock();
    let code = run(&parsed, &mut output);
    let _ = output.flush();
    code
}

/// Route to the right mode: one-shot, stdin `serve`, or a named session
/// (server, detached `start`, or a client call against a warm browser).
fn run(parsed: &protocol::ParsedArgs, output: &mut dyn Write) -> ExitCode {
    let config = &parsed.config;
    if let Some(local) = &parsed.local {
        return protocol::run_local(local, config, output);
    }
    if parsed.mcp {
        return crate::mcp::serve(config, io::BufReader::new(io::stdin()), output);
    }
    {
        use crate::session;
        // An explicit `--session` always wins; $NAVIGERA_SESSION only
        // routes client calls and `start` (a bare `serve` stays on stdin).
        if parsed.start {
            return match config.session.clone().or_else(session::env_session) {
                Some(name) => session::start(config, &name, output),
                None => {
                    eprintln!("navigera: `start` needs --session <name>");
                    ExitCode::from(2)
                }
            };
        }
        match (&parsed.command, &config.session) {
            (None, Some(name)) => return session::serve_socket(config, name),
            (Some(command), Some(name)) => return session::client(config, name, command, output),
            (Some(command), None) => {
                if let Some(name) = session::env_session() {
                    return session::client(config, &name, command, output);
                }
            }
            (None, None) => {}
        }
    }
    match &parsed.command {
        Some(command) => protocol::oneshot(config, command, output),
        None => protocol::serve(config, io::BufReader::new(io::stdin()), output),
    }
}
