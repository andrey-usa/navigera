//! navigera: from-scratch CDP CLI for AI-agentic browser exploration.
//!
//! Native Rust Chrome DevTools Protocol engine (no WebDriver, no external
//! driver crates): direct CDP JSON-RPC over WebSocket, two-worker Tokio
//! runtime, JSON-lines protocol with `serve` mode and one-shot subcommands.

pub mod a11y;
pub mod annotate;
pub mod browser;
pub mod cdp;
pub mod cli;
pub mod clock;
pub mod docstatus;
pub mod domains;
pub mod emulate;
pub mod grep;
mod help_examples;
#[cfg(feature = "http")]
pub mod http;
pub mod install;
#[doc(hidden)]
pub mod jsmin;
mod lean;
pub mod mcp;
pub mod owned;
pub mod passkey;
pub mod port;
pub mod proc;
pub mod protocol;
pub mod proxy;
pub mod relay;
pub mod screencast;
pub mod session;
pub mod shared;
pub mod signin;
mod steady;
pub mod timing;
pub mod tls;
pub mod totp;
pub mod vitals;
pub mod wd;
