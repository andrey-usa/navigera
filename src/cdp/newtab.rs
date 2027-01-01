//! What a tab that a page opens (`target=_blank`, `window.open`) gets before
//! its first request.
//!
//! A session's settings are per tab, and such a tab is on its way before
//! navigera has heard of it: its first page went out without the headers,
//! the user agent, the `route` rules. So the browser holds each new tab
//! (`Target.setAutoAttach` with `waitForDebuggerOnStart`); the watcher sends
//! it the settings and, last, the word to go on. All at once: a tab that a
//! link opens answers nothing before it goes on, but the browser keeps the
//! order, so what was sent first counts for the first request.
//!
//! In a browser with a window for a person that begins with the first
//! setting. In one without, it begins at once: which requests the tab's
//! first page has open is what tells of a login window over it (see
//! [`super::login_window`]).
//!
//! The hold is the whole browser's. In a browser that sessions share, the
//! host asks for it, and hands a held tab only to the session it belongs to
//! (see [`crate::shared`]). A browser navigera did not start is left alone:
//! a person's own new tab would wait for a program that may hang.

use super::client::{CdpClient, Posted};
use super::events::{remove_scripts, Scope, Shared};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

/// Asks the host of a shared browser to hold the session's new tabs.
pub const HOLD_NEW_TABS: &str = "Navigera.holdNewTabs";

/// The parameters of `Target.setAutoAttach` that hold them.
pub const HOLD: &str = r#"{"autoAttach":true,"waitForDebuggerOnStart":true,"flatten":true,"filter":[{"type":"page"}]}"#;

/// Lets a held tab go on.
pub const GO_ON: &str = "Runtime.runIfWaitingForDebugger";

/// A session's settings, as a new tab gets them.
#[derive(Default)]
pub struct NewTab {
    pub calls: Vec<(String, Value)>,
    pub init_scripts: Vec<String>,
    pub clock: Option<String>,
}

impl NewTab {
    pub fn is_empty(&self) -> bool {
        self.calls.is_empty() && self.init_scripts.is_empty() && self.clock.is_none()
    }
}

/// A tab that got them, until its session takes it in.
pub struct Dressed {
    pub session: String,
    /// What it got: the session's settings may be others by then.
    pub tab: Option<Arc<NewTab>>,
    pub calls: Vec<Posted>,
    /// The answers name the scripts, to remove them by.
    pub init_scripts: Vec<Posted>,
    pub clock: Option<Posted>,
}

/// The browser attached to a tab by itself. A new one that a session's page
/// opened gets the settings of that session. Any other is none of ours: one
/// that navigera opens gets its session where it is opened, and one that was
/// there before the hold has one.
pub(super) fn attached(client: &CdpClient, shared: &Arc<Shared>, params: &Value, parent: &str) {
    let text = |at: &str| params.pointer(at).and_then(Value::as_str).unwrap_or("");
    let (session, target) = (text("/sessionId"), text("/targetInfo/targetId"));
    let waits = params["waitingForDebugger"] == true;
    if !waits && (parent.is_empty() || shared.holder.get().is_none_or(|holder| holder != parent)) {
        return;
    }
    let scope = scope_of_new(shared, target, text("/targetInfo/openerId")).filter(|_| waits);
    let Some(scope) = scope else {
        client.post_harmless(GO_ON, json!({}), Some(session));
        drop_session(client, shared, session);
        return;
    };
    shared.register(session, target, &scope);
    let post = |method: &str, params: Value| client.post_kept(method, params, Some(session));
    super::page::domains().for_each(|enable| drop(post(enable, json!({}))));
    let tab = shared.new_tabs.lock().unwrap().get(&scope).cloned();
    // Not in the document of the moment as well (`runImmediately`): Moli
    // then runs them twice in some tabs.
    let add = |source: &str| post("Page.addScriptToEvaluateOnNewDocument", json!({ "source": source }));
    let stored: Vec<_> = shared.stored_scripts(&scope, session).into_iter().map(|(at, s)| (at, add(&s))).collect();
    let mut dressed = Dressed {
        session: session.to_string(),
        tab: tab.clone(),
        calls: Vec::new(),
        init_scripts: Vec::new(),
        clock: None,
    };
    if let Some(tab) = tab {
        if !tab.init_scripts.is_empty() {
            shared.first_windows.lock().unwrap().insert(session.to_string(), (false, Arc::clone(&tab)));
        }
        dressed.calls = tab.calls.iter().map(|(method, params)| post(method, params.clone())).collect();
        dressed.init_scripts = tab.init_scripts.iter().map(|source| add(source)).collect();
        dressed.clock = tab.clock.as_deref().map(add);
    }
    drop(post(GO_ON, json!({})));
    shared.dressed.lock().unwrap().insert(target.to_string(), dressed);
    // The first page of a stored site takes its script out again.
    for (origin, posted) in stored {
        let (client, shared) = (client.clone(), Arc::clone(shared));
        let (session, scope) = (session.to_string(), scope.clone());
        tokio::spawn(async move {
            let Ok(added) = posted.answer(Duration::from_secs(30)).await else { return };
            let script = (session, added["identifier"].as_str().unwrap_or_default().to_string());
            remove_scripts(&client, shared.stored_script_is_in(&scope, &origin, script));
        });
    }
}

/// An event of a new tab, until its first page is in. Chrome keeps the blank
/// page's window for that page when the opener reaches it, and runs a script
/// for new documents once a window. The init scripts have run in the blank
/// page then, and what they did to its document is gone with it: they run in
/// the page's document too.
pub(super) fn first_window(client: &CdpClient, shared: &Shared, method: &str, params: &Value, session: &str) {
    let mut windows = shared.first_windows.lock().unwrap();
    let Some((ran, _)) = windows.get_mut(session) else { return };
    match method {
        "Runtime.executionContextCreated" => *ran = true,
        "Runtime.executionContextsCleared" => *ran = false,
        // Not a frame in the blank page: the opener wrote that page itself.
        "Page.frameNavigated" if params.pointer("/frame/parentId").is_none() => {
            if let Some((true, tab)) = windows.remove(session) {
                for source in &tab.init_scripts {
                    client.post_harmless("Runtime.evaluate", json!({ "expression": source }), Some(session));
                }
            }
        }
        _ => {}
    }
}

/// Close a session that the hold opened.
pub(super) fn drop_session(client: &CdpClient, shared: &Shared, session: &str) {
    let holder = shared.holder.get().map(String::as_str);
    client.post_harmless("Target.detachFromTarget", json!({ "sessionId": session }), holder);
}

/// The session a new tab belongs to, by the tab whose page opened it. None
/// for a tab that has a CDP session already.
fn scope_of_new(shared: &Shared, target: &str, opener: &str) -> Option<Scope> {
    let session = {
        let sessions = shared.sessions.lock().unwrap();
        // That the tab is there came before this, and with it who asked for
        // it (see `Shared::opener_of`).
        let asked = shared.openers.lock().unwrap().get(target).cloned().unwrap_or_default();
        let opener = if opener.is_empty() { asked.as_str() } else { opener };
        if opener.is_empty() || sessions.values().any(|t| t == target) {
            return None;
        }
        sessions.iter().find(|(_, t)| *t == opener)?.0.clone()
    };
    Some(shared.scope_of(&session))
}

#[cfg(test)]
mod tests {
    use super::super::client::Codec;
    use super::super::events::on_event;
    use super::*;
    use tokio::io::{AsyncReadExt, DuplexStream};

    /// The commands that the browser's end has got since the last look, as
    /// `<session> <method> <what it is about>`.
    async fn sent(browser: &mut DuplexStream) -> Vec<String> {
        let (mut all, mut chunk) = (Vec::new(), [0; 4096]);
        while let Ok(Ok(n)) = tokio::time::timeout(Duration::from_millis(100), browser.read(&mut chunk)).await {
            all.extend_from_slice(&chunk[..n]);
        }
        let commands = all.split(|b| *b == 0).filter(|c| !c.is_empty()).map(|c| serde_json::from_slice(c).unwrap());
        let line = |c: Value| {
            let about = ["source", "expression", "sessionId", "userAgent"].iter().find_map(|k| c["params"][k].as_str());
            [c["sessionId"].as_str(), c["method"].as_str(), about].map(|s| s.unwrap_or("-")).join(" ")
        };
        commands.map(line).collect()
    }

    fn pair() -> (CdpClient, Arc<Shared>, DuplexStream) {
        let (ours, browser) = tokio::io::duplex(1 << 16);
        let (r, w) = tokio::io::split(ours);
        let shared = Arc::new(Shared::default());
        shared.register("a", "tab-a", "mine");
        shared.register("b", "tab-b", "other");
        let calls = vec![("Emulation.setUserAgentOverride".to_string(), json!({ "userAgent": "Mine" }))];
        let tab = NewTab { calls, init_scripts: vec!["one".into(), "two".into()], clock: Some("clock".into()) };
        shared.new_tabs.lock().unwrap().insert("mine".into(), Arc::new(tab));
        (CdpClient::connect_framed(r, w, Codec::Json), shared, browser)
    }

    fn held(session: &str, opener: &str) -> Value {
        let about = json!({ "targetId": format!("tab-{session}"), "type": "page", "openerId": opener });
        let params = json!({ "sessionId": session, "targetInfo": about, "waitingForDebugger": true });
        json!({ "method": "Target.attachedToTarget", "params": params })
    }

    /// Its events, its settings, and last the word to go on. A tab of a
    /// session that has set nothing gets that alone, and one that nobody's
    /// page opened is let go for good.
    #[tokio::test]
    async fn a_held_tab_gets_the_settings_of_the_session_that_opened_it() {
        let (client, shared, mut browser) = pair();
        on_event(&client, &shared, &held("n1", "tab-a"));
        let mut events: Vec<String> = super::super::page::domains().map(|m| format!("n1 {m} -")).collect();
        let add = "n1 Page.addScriptToEvaluateOnNewDocument";
        events.push("n1 Emulation.setUserAgentOverride Mine".into());
        events.extend(["one", "two", "clock"].map(|script| format!("{add} {script}")));
        events.push(format!("n1 {GO_ON} -"));
        assert_eq!(sent(&mut browser).await, events);
        assert_eq!(shared.scope_of("n1"), "mine");
        on_event(&client, &shared, &held("n2", "tab-b"));
        let mut events: Vec<String> = super::super::page::domains().map(|m| format!("n2 {m} -")).collect();
        events.push(format!("n2 {GO_ON} -"));
        assert_eq!(sent(&mut browser).await, events);
        // So is a second session of a tab that has one.
        shared.register("own", "tab-n5", "mine");
        for (session, opener) in [("n3", ""), ("n4", "tab-unknown"), ("n5", "tab-a")] {
            on_event(&client, &shared, &held(session, opener));
            let let_go = [format!("{session} {GO_ON} -"), format!("- Target.detachFromTarget {session}")];
            assert_eq!(sent(&mut browser).await, let_go);
            assert!(!shared.sessions.lock().unwrap().contains_key(session));
        }
    }

    /// Chrome doesn't say that the first page of a tab from a link loads,
    /// only that it is asked for. Elsewhere that says nothing new.
    #[tokio::test]
    async fn the_first_page_of_a_held_tab_loads_once_it_is_asked_for() {
        let (client, shared, _browser) = pair();
        on_event(&client, &shared, &held("n1", "tab-a"));
        let said = |method: &str, params: Value| {
            on_event(&client, &shared, &json!({ "method": method, "params": params, "sessionId": "n1" }));
            shared.nav_state("n1").awaited_since().is_some()
        };
        let page = json!({ "frameId": "tab-n1", "loaderId": "l", "url": "http://a/" });
        assert!(said("Page.frameStartedNavigating", page.clone()));
        let there = json!({ "frame": { "id": "tab-n1", "loaderId": "l", "url": "http://a/" } });
        assert!(!said("Page.frameNavigated", there));
        assert!(!said("Page.frameStoppedLoading", json!({ "frameId": "tab-n1" })));
        assert!(!said("Page.frameStartedNavigating", page) && !shared.nav_state("n1").loading);
    }

    /// As the hold begins, the browser attaches to the tabs that are there
    /// too: each keeps the one session it has.
    #[tokio::test]
    async fn a_tab_from_before_the_hold_gets_no_second_session() {
        let (client, shared, mut browser) = pair();
        shared.holder.set("holder".into()).unwrap();
        for (parent, left) in [("holder", &["holder Target.detachFromTarget n1"][..]), ("", &[]), ("other", &[])] {
            let mut there = held("n1", "tab-b");
            there["params"]["waitingForDebugger"] = false.into();
            there["sessionId"] = parent.into();
            on_event(&client, &shared, &there);
            let sent: Vec<_> = sent(&mut browser).await.into_iter().filter(|c| !c.contains(GO_ON)).collect();
            assert_eq!(sent, left, "{parent:?}");
        }
        assert_eq!(shared.sessions.lock().unwrap().len(), 2);
    }

    /// They go with the session's context: its next one gets its own.
    #[tokio::test]
    async fn settings_end_with_their_context() {
        let ends: [fn(&Shared); 3] =
            [|s| s.move_scope("mine", "next", true), |s| s.move_scope("mine", "next", false), |s| s.drop_scope("mine")];
        for end in ends {
            let (_client, shared, _browser) = pair();
            assert!(shared.gives("mine") && !shared.gives("other"));
            end(&shared);
            assert!(shared.new_tabs.lock().unwrap().is_empty());
        }
    }

    /// One that closes before its session takes it in leaves nothing.
    #[tokio::test]
    async fn a_held_tab_that_closes_is_forgotten() {
        let (client, shared, _browser) = pair();
        on_event(&client, &shared, &held("n1", "tab-a"));
        assert!(shared.dressed.lock().unwrap().contains_key("tab-n1"));
        on_event(&client, &shared, &json!({ "method": "Target.targetDestroyed", "params": { "targetId": "tab-n1" } }));
        assert!(shared.dressed.lock().unwrap().is_empty() && shared.first_windows.lock().unwrap().is_empty());
        assert_eq!(shared.sessions.lock().unwrap().len(), 2);
    }

    /// The init scripts run again in a page that has the blank page's window:
    /// not in one with its own, and not for a frame in the blank page.
    #[tokio::test]
    async fn init_scripts_run_again_only_in_a_window_that_was_kept() {
        let made = ("Runtime.executionContextCreated", json!({}));
        let cleared = ("Runtime.executionContextsCleared", json!({}));
        let page = ("Page.frameNavigated", json!({ "frame": { "id": "f", "loaderId": "l", "url": "http://a/" } }));
        let frame = json!({ "id": "g", "parentId": "f", "loaderId": "m", "url": "http://a/frame" });
        let frame = ("Page.frameNavigated", json!({ "frame": frame }));
        let again = ["n1 Runtime.evaluate one", "n1 Runtime.evaluate two"];
        for (events, ran) in [
            (vec![&made, &page, &page], &again[..]),
            (vec![&made, &cleared, &page], &[]),
            (vec![&page, &made], &[]),
            (vec![&made, &frame], &[]),
            (vec![&made, &frame, &page], &again),
        ] {
            let (client, shared, mut browser) = pair();
            on_event(&client, &shared, &held("n1", "tab-a"));
            sent(&mut browser).await;
            for (method, params) in events {
                on_event(&client, &shared, &json!({ "method": method, "params": params, "sessionId": "n1" }));
            }
            let scripts: Vec<_> =
                sent(&mut browser).await.into_iter().filter(|c| c.contains("Runtime.evaluate")).collect();
            assert_eq!(scripts, ran);
        }
    }
}
