//! From-scratch minimal CDP engine: no external browser-automation crate.
//!
//! Design goals (this is what makes it faster than the alternatives):
//! * `Runtime.evaluate` with `returnByValue: true` — object results come back
//!   in ONE round trip (no evaluate + callFunctionOn + releaseObject dance).
//! * A tiny tokio runtime (2 workers) owned by the engine — no framework
//!   machinery, no background tasks beyond the single socket pump.
//! * Boring, direct teardown: SIGKILL the browser's process group, delete
//!   the throwaway profile (on tmpfs where possible, see `profile`), reap
//!   in the background. No close lifecycles, no nested runtimes.
//! * Synchronous public facade: the CLI stays simple, `block_on` per call.
//!
//! Layout: `transport` launches Chrome and finds the DevTools endpoint,
//! `client` multiplexes JSON-RPC over the websocket, `browser` owns the
//! browser-level connection, `page` implements the tab-level operations.

pub mod attach;
pub mod ax;
mod browser;
pub(crate) mod cbor;
pub(crate) mod client;
pub(crate) mod domax;
pub mod downloads;
mod events;
mod frames;
mod fxhash;
pub mod import;
mod login_window;
pub mod logs;
pub mod newtab;
pub(crate) mod own_time;
pub(crate) mod page;
pub(crate) mod procjob;
mod profile;
pub(crate) mod snap;
pub(crate) mod transport;

pub use browser::{chromium_name, Browser, LaunchOptions, TabView};
pub use client::CdpClient;
pub use client::CLOSED as CONNECTION_CLOSED;
pub use client::NEVER_REACHED;
pub(crate) use client::{lone_surrogates_replaced, NO_ANSWER};
pub use client::{session_gone, SESSION_GONE};
pub use client::{NeverReached, NEVER_REACHED_CODE};
pub(crate) use events::ACTION_LONG_REQUEST;
pub(crate) use events::{document_id, NavState};
pub use events::{
    glob_match, DialogPolicy, HarEntry, Missing, Route, RouteAction, StoredSite, Waited, SIDE_EFFECTS_CHECKED,
    SIDE_EFFECTS_RUN,
};
pub use frames::{Does, Frames};
pub use page::{
    locate_fn as locate_js, presses, AxOptions, ClickOptions, Drawn, Locator, Page, Pressed, RawCdp, Restated, Target,
    DEEP, DEFAULT_ELEMENT_WAIT,
};
pub(crate) use page::{net_error, within, BEGAN, NOT_ANSWERED, PLACEHOLDER_WORDS, PROXY_ASKS, STALLED_WAIT, UNTIL};
pub use transport::electron_exit_note;

/// Element functions shared with the session layer.
pub(crate) mod page_js {
    pub(crate) use super::page::{COMBO_FOCUS, COMBO_PICK, FOCUS_EL, FOCUS_SELECT_ALL, GET_EL, IS_EL, MOUSE_AT};
}
