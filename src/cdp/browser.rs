//! Browser-level CDP: launch, tab targets, shutdown.

use std::sync::Mutex;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};

use std::sync::Arc;

use super::client::CdpClient;
use super::events::{self, DialogPolicy, Shared};
use super::newtab::{self, Dressed, NewTab};
use super::page::Page;
use super::profile::Profile;
use super::transport::{self, LaunchedChrome};
use crate::browser::CdpServer;
use crate::owned::Owned;
use crate::signin::bare;

const CMD_TIMEOUT: Duration = Duration::from_secs(30);

pub struct LaunchOptions {
    pub exe: String,
    pub headless: bool,
    /// Extra Chromium flags (skipped for non-Chromium engines).
    pub chrome_flags: Vec<String>,
    /// Pre-picked remote debugging port (used by engines whose launcher
    /// needs to know it, e.g. the Lightpanda shim).
    pub debugging_port: Option<u16>,
    /// CDP over `--remote-debugging-pipe` instead of a WebSocket port.
    pub pipe: bool,
    /// The form of the pipe's messages.
    pub pipe_codec: super::client::Codec,
}

/// How long a browser that navigera has started may take to answer at the
/// address it has printed. One that ended refuses at once; one that stands
/// still (a busy machine, seen on Windows) comes back.
const CONNECT_STARTED: Duration = Duration::from_secs(30);

/// The name messages give a Chrome-family browser, by its executable's
/// file name: Edge, Brave, Vivaldi, Opera or Chromium, else Chrome (its
/// channels and chrome-headless-shell too).
pub fn chromium_name(exe: &str) -> &'static str {
    let file =
        std::path::Path::new(exe).file_name().map(|f| f.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    [("edge", "Edge"), ("brave", "Brave"), ("vivaldi", "Vivaldi"), ("opera", "Opera"), ("chromium", "Chromium")]
        .iter()
        .find(|(part, _)| file.contains(part))
        .map_or("Chrome", |(_, name)| name)
}

/// A CDP server engine's name as messages say it.
fn server_title(server: CdpServer) -> &'static str {
    match server {
        CdpServer::Lightpanda => "Lightpanda",
        CdpServer::Obscura => "Obscura",
        CdpServer::Moli => "Moli",
    }
}

/// Read in a tab: whether it is on screen, whether its window has the
/// keyboard, and when it last came on screen (Chrome 115+ records each
/// change as a `visibility-state` performance entry; the tab's own clock
/// plus its time origin makes them comparable across tabs).
const TAB_VIEW_JS: &str = "(() => { let shown = 0; try { const v = performance.getEntriesByType('visibility-state').filter(e => e.name === 'visible'); if (v.length) shown = performance.timeOrigin + v[v.length - 1].startTime; } catch (e) {} return [document.visibilityState === 'visible', document.hasFocus(), shown]; })()";

/// What a tab shows the person at the browser (see [`Browser::tab_views`]).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TabView {
    /// The active tab of a window that is on screen.
    pub visible: bool,
    /// In the window that has the keyboard: none while the person types
    /// somewhere else (a terminal, an editor). A tab navigera typed in
    /// says so too, on screen or not.
    pub focused: bool,
    /// When it last came on screen, in ms since the epoch (0: unknown).
    pub shown_at: f64,
}

impl TabView {
    fn from_answer(v: &Value) -> Self {
        TabView {
            visible: v.get(0).and_then(Value::as_bool).unwrap_or(false),
            focused: v.get(1).and_then(Value::as_bool).unwrap_or(false),
            shown_at: v.get(2).and_then(Value::as_f64).unwrap_or(0.0),
        }
    }

    /// The tab the person is on, of several: of those on screen (one per
    /// window), the one whose window has the keyboard, else the one that
    /// came on screen last; with none on screen, the one seen last. A tab
    /// off screen is never the one, whatever focus it says it has.
    pub fn current<'a, K>(views: impl IntoIterator<Item = (K, &'a TabView)>) -> Option<K> {
        views
            .into_iter()
            .max_by(|(_, a), (_, b)| {
                (a.visible, a.focused)
                    .cmp(&(b.visible, b.focused))
                    .then(a.shown_at.partial_cmp(&b.shown_at).unwrap_or(std::cmp::Ordering::Equal))
            })
            .map(|(k, _)| k)
    }
}

/// A launched browser: one CDP client on the browser target, plus the child
/// process handle so `close` can reap it without orphans.
pub struct Browser {
    handle: tokio::runtime::Handle,
    client: CdpClient,
    child: Mutex<Option<Owned>>,
    /// Kept alive for the session; deleted by `close` (or on drop). `None`
    /// for an Electron app and for a browser someone else runs.
    profile_dir: Mutex<Option<Profile>>,
    ws_url: String,
    /// The tail of its stderr (not for Chrome on a WebSocket), for "why did
    /// it die" errors.
    stderr: Option<transport::StderrTail>,
    /// Dialog log, popups and per-tab navigation state (see `events`).
    shared: Arc<Shared>,
    /// An Electron app's main process (Node's inspector), and a client on
    /// it once `eval --main` has connected.
    node_ws: Option<String>,
    node_client: Mutex<Option<CdpClient>>,
    /// Reached through the host of a shared browser.
    on_host: bool,
}

/// Start a CDP server engine and wait for its `/json/version` endpoint.
/// One that exits before it listens fails at once, with its exit status and
/// the last lines it printed: a bad flag (an old Moli rejecting
/// `--realtime`) or a missing library shows up in under a second instead
/// of after the full timeout. Its temp directory is `temp`.
fn try_launch_server(
    program: &str,
    args: &[String],
    server: CdpServer,
    port: u16,
    temp: &std::path::Path,
) -> Result<(Owned, transport::StderrTail, String)> {
    let line = format!("`{program} {}`", args.join(" "));
    let mut cmd = std::process::Command::new(program);
    cmd.args(args)
        .envs(serve_env(server).iter().copied())
        .envs(TEMP_VARS.iter().map(|var| (var, temp)))
        // Its last lines go into error messages.
        .env("NO_COLOR", "1");
    let (mut child, output) = transport::spawn_server(cmd).with_context(|| format!("spawn {line}"))?;
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    loop {
        let e = match transport::poll_ws_url_standalone(port, Duration::from_millis(250)) {
            Ok(url) => return Ok((child, output, url)),
            Err(e) => e,
        };
        if let Some(status) = child.exited() {
            let said = output.last_words();
            anyhow::bail!("{line} exited ({status}) before listening on 127.0.0.1:{port}; it said:\n{said}");
        }
        if std::time::Instant::now() >= deadline {
            anyhow::bail!("{line} did not come up on 127.0.0.1:{port}: {e:#}; it said:\n{}", output.tail());
        }
    }
}

/// [`try_launch_server`] on a port no other session has. When another
/// program took it before the server did, on another one: three tries in all.
/// That program may have let go of it by the time this looks (a connection
/// that ended), so what the server said counts too.
fn serve_on_a_free_port(
    program: &str,
    args: impl Fn(u16) -> Vec<String>,
    server: CdpServer,
    temp: &std::path::Path,
) -> Result<(Owned, transport::StderrTail, String)> {
    let mut tries = 0;
    loop {
        tries += 1;
        let port = crate::port::FreePort::pick()?;
        let started = try_launch_server(program, &args(port.number()), server, port.number(), temp);
        match started {
            Err(e) if tries < 3 && (port.taken() || says_in_use(&format!("{e:#}"))) => {
                crate::timing::log(&format!("[browser] {e:#}; starting it on another port"));
            }
            started => return started,
        }
    }
}

/// A server's own word that its port was taken. Windows words it in the
/// user's language, so there only the number counts.
fn says_in_use(said: &str) -> bool {
    said.contains("(os error 10048)") || said.to_ascii_lowercase().contains("address already in use")
}

impl Browser {
    /// Launch a CDP server engine's `serve` directly (no Chromium flags, no
    /// shim) and connect the browser-level CDP session.
    ///
    /// Lightpanda, Obscura and Moli are CDP servers, not Chromium
    /// executables: each is started as `<bin> serve --host … --port …`, and
    /// the browser WebSocket URL is discovered via its `/json/version`
    /// endpoint.
    pub fn launch_server(handle: &tokio::runtime::Handle, server: CdpServer, bin: &str) -> Result<Self> {
        let name = server.name();
        let program = bin.to_string();
        let temp = super::profile::temp_profile()?;
        // Old Moli (before 1.1.28) rejects --realtime at startup: run it
        // once more with --layout only. It still works; the probe falls
        // back to the 1x1 refresh for layout.
        let started = serve_on_a_free_port(&program, |port| serve_args(server, port), server, temp.path());
        let (child, output, ws_url) = match started {
            Ok(v) => v,
            Err(e) => {
                if server == CdpServer::Moli && rejects_realtime(&format!("{e:#}")) {
                    let version = moli_version(&program);
                    let who = if version.is_empty() { "Moli".to_string() } else { format!("Moli {version}") };
                    // Unconditional, not timing::log: this is a one-time
                    // degradation notice, not routine launch chatter, and
                    // the user only learns their Moli is old from it. It
                    // lands in the session log.
                    eprintln!(
                        "[browser] {who} has no --realtime: started with --layout; layouts are refreshed by a 1x1 screenshot; update Moli to 1.1.28+"
                    );
                    serve_on_a_free_port(&program, moli_serve_args_layout_only, server, temp.path())?
                } else {
                    return Err(e);
                }
            }
        };
        temp.record_browser(child.id());
        crate::timing::log(&format!("[browser] {name} serve -> {ws_url}"));
        let client = handle.block_on(CdpClient::connect(&ws_url)).with_context(|| format!("connect to {name}"))?;
        if !server.single_target() {
            // Tabs, contexts and popups as Chrome has them: the same setup,
            // target discovery included. The server leads its own process
            // group, so closing it takes its workers along. Whether its
            // dialogs are announced, whether its layout follows the page,
            // whether its tree holds shadow roots and whether its press
            // reaches into them is asked with its first tab.
            let mut browser = Self::finish(handle, client, Some(child), Some(temp), ws_url);
            browser.stderr = Some(output);
            let _ = browser.shared.engine.set(server_title(server));
            browser.shared.dialogs_mode.store(events::DIALOGS_ASK, std::sync::atomic::Ordering::Relaxed);
            browser.shared.layout_mode.store(events::LAYOUT_ASK, std::sync::atomic::Ordering::Relaxed);
            browser.shared.ax_shadow_mode.store(events::AX_SHADOW_ASK, std::sync::atomic::Ordering::Relaxed);
            browser.shared.press_shadow_mode.store(events::PRESS_SHADOW_ASK, std::sync::atomic::Ordering::Relaxed);
            return Ok(browser);
        }
        let shared = Arc::new(Shared::default());
        shared.single_target.store(true, std::sync::atomic::Ordering::Relaxed);
        let _ = shared.engine.set(server_title(server));
        events::spawn(handle, &client, Arc::clone(&shared));
        Ok(Self {
            handle: handle.clone(),
            client,
            child: Mutex::new(Some(child)),
            profile_dir: Mutex::new(Some(temp)),
            ws_url,
            stderr: Some(output),
            shared,
            node_ws: None,
            node_client: Mutex::new(None),
            on_host: false,
        })
    }

    /// Launch the engine and connect the browser-level CDP session.
    pub fn launch(handle: &tokio::runtime::Handle, opts: &LaunchOptions) -> Result<Self> {
        let started = std::time::Instant::now();
        #[cfg(unix)]
        if opts.pipe && opts.debugging_port.is_none() {
            let launched = transport::launch_chrome_pipe(&opts.exe, opts.headless, &opts.chrome_flags, opts.pipe_codec)
                .context("launch chrome")?;
            crate::timing::record("spawn", started);
            let client = {
                let _guard = handle.enter();
                handle.block_on(CdpClient::connect_pipe(launched.from_browser, launched.to_browser, opts.pipe_codec))
            }
            .context("connect to the browser over its pipe")?;
            let mut browser =
                Self::finish(handle, client, Some(launched.child), Some(launched.profile_dir), "pipe".into());
            browser.stderr = Some(launched.stderr);
            let _ = browser.shared.engine.set(chromium_name(&opts.exe));
            return Ok(browser);
        }
        let mut steps = crate::timing::Steps::of("the browser's start");
        let LaunchedChrome { child, profile_dir, ws_url } =
            transport::launch_chrome(&opts.exe, opts.headless, &opts.chrome_flags, opts.debugging_port, &mut steps)
                .context("launch chrome")?;
        crate::timing::record("devtools_url", started);
        let connect_started = std::time::Instant::now();
        let client =
            handle.block_on(CdpClient::connect_within(&ws_url, CONNECT_STARTED)).context("connect to the browser")?;
        crate::timing::record("ws_connect", connect_started);
        steps.ended("the connection");
        let browser = Self::finish(handle, client, Some(child), Some(profile_dir), ws_url);
        let _ = browser.shared.engine.set(chromium_name(&opts.exe));
        Ok(browser)
    }

    /// Launch an Electron app (`start --electron`) and connect to it. The
    /// app's windows are its pages: every page target it opens is adopted
    /// as a tab (an app's new windows have no opener, unlike a popup), and
    /// closing the session ends the app.
    pub fn launch_electron(
        handle: &tokio::runtime::Handle,
        exe: &str,
        args: &[String],
        no_sandbox: bool,
    ) -> Result<Self> {
        let started = std::time::Instant::now();
        let launched = transport::launch_electron(exe, args, no_sandbox)?;
        crate::timing::record("devtools_url", started);
        let client = match handle.block_on(CdpClient::connect(&launched.ws_url)) {
            Ok(client) => client,
            Err(e) => {
                // The app may have quit right after opening its port (a
                // single-instance app whose other copy is running).
                let mut child = launched.child;
                let status = wait_exit(&mut child, Duration::from_secs(1));
                return Err(e.context(format!(
                    "connect to the Electron app at {}{}",
                    launched.ws_url,
                    transport::electron_exit_note(status)
                )));
            }
        };
        let mut browser = Self::finish(handle, client, Some(launched.child), None, launched.ws_url);
        browser.stderr = Some(launched.stderr);
        browser.node_ws = launched.node_ws;
        browser.shared.adopt_windows.store(true, std::sync::atomic::Ordering::Relaxed);
        let _ = browser.shared.engine.set("Electron");
        Ok(browser)
    }

    /// Whether an Electron app's main process can be reached (`eval --main`):
    /// its Node inspector answered at launch.
    pub fn has_main_process(&self) -> bool {
        self.node_ws.is_some()
    }

    /// Run JavaScript in an Electron app's main process (`eval --main`):
    /// an expression, or a function called with the `electron` module
    /// (`({ app }) => app.getName()`). Awaited; the result comes back as
    /// JSON.
    pub fn eval_main(&self, expression: &str, timeout: Duration) -> Result<Value> {
        let Some(ws) = self.node_ws.as_deref() else {
            bail!(
                "the app's main process has no inspector: it was not started with --electron, or the app turns \
                 Node's --inspect switch off (Electron's EnableNodeCliInspectArguments fuse)"
            );
        };
        let client = {
            let mut slot = self.node_client.lock().unwrap();
            if slot.is_none() {
                let connected = self
                    .block_on(CdpClient::connect(ws))
                    .with_context(|| format!("connect to the app's main process at {ws}"))?;
                *slot = Some(connected);
            }
            slot.clone().expect("connected above")
        };
        let script = format!(
            "(async () => {{\n\
             const load = globalThis.process && process.mainModule\n\
               ? (m) => process.mainModule.require(m)\n\
               : process.getBuiltinModule('module').createRequire(process.execPath);\n\
             const electron = load('electron');\n\
             const value = ({expression}\n);\n\
             return typeof value === 'function' ? await value(electron) : await value;\n\
             }})()"
        );
        let res = self.block_on(client.send(
            "Runtime.evaluate",
            json!({ "expression": script, "awaitPromise": true, "returnByValue": true }),
            None,
            timeout,
        ))?;
        if let Some(details) = res.get("exceptionDetails") {
            let text = details
                .pointer("/exception/description")
                .and_then(Value::as_str)
                .or_else(|| details.get("text").and_then(Value::as_str))
                .unwrap_or("the script threw");
            bail!("{}", text.lines().next().unwrap_or(text));
        }
        Ok(res.pointer("/result/value").cloned().unwrap_or(Value::Null))
    }

    /// Connect to a browser someone else runs (`--attach`, `--profile`).
    /// navigera owns no process here: `close` only disconnects, and the
    /// browser, its windows and tabs stay as they are.
    pub fn connect(handle: &tokio::runtime::Handle, ws_url: &str, bound: Duration) -> Result<Self> {
        let started = std::time::Instant::now();
        // The client's error names the endpoint (without its key).
        let client = handle.block_on(CdpClient::connect_within(ws_url, bound))?;
        crate::timing::record("ws_connect", started);
        Ok(Self::finish(handle, client, None, None, ws_url.to_string()))
    }

    /// A browser a shared-browser host keeps (see `crate::shared`),
    /// reached over `client`: navigera owns no process here either.
    pub fn on_host(handle: &tokio::runtime::Handle, client: CdpClient, label: String) -> Self {
        let mut browser = Self::finish(handle, client, None, None, label);
        browser.on_host = true;
        browser
    }

    /// A sender of raw messages to the browser (see
    /// [`CdpClient::raw_writer`]).
    pub fn raw_writer(&self) -> Result<tokio::sync::mpsc::UnboundedSender<Vec<u8>>> {
        self.client.raw_writer()
    }

    /// Hand every message from the browser to `handler` (see
    /// [`CdpClient::take_raw`]): the shared-browser host routes them.
    pub fn take_raw(&self, handler: super::client::RawHandler) {
        self.client.take_raw(handler)
    }

    /// Has the connection to the browser ended?
    pub fn is_closed(&self) -> bool {
        self.client.is_closed()
    }

    /// Requests whose effect on the browser cannot be certified absent:
    /// an op with none new across it could not have changed the browser.
    pub fn effects_uncertain(&self) -> u64 {
        self.client.effects_uncertain()
    }

    /// A cheap handle that says when the connection has ended, for a
    /// watcher that must react as soon as it does.
    pub fn closed_watch(&self) -> super::client::CdpClient {
        self.client.clone()
    }

    /// How the browser's own process (one navigera launched) ended, waiting
    /// up to `wait` for it to.
    pub fn exit_status_within(&self, wait: Duration) -> Option<std::process::ExitStatus> {
        let mut slot = self.child.lock().ok()?;
        wait_exit(slot.as_mut()?, wait)
    }

    /// How many browser contexts other than the default one are open.
    pub fn context_count(&self) -> Result<usize> {
        let r = self.block_on(self.client.send("Target.getBrowserContexts", json!({}), None, CMD_TIMEOUT))?;
        Ok(r.get("browserContextIds").and_then(Value::as_array).map_or(0, Vec::len))
    }

    fn finish(
        handle: &tokio::runtime::Handle,
        client: CdpClient,
        child: Option<Owned>,
        profile_dir: Option<Profile>,
        ws_url: String,
    ) -> Self {
        let shared = Arc::new(Shared::default());
        events::spawn(handle, &client, Arc::clone(&shared));
        // Popups (`target=_blank`, `window.open`) announce themselves as
        // `Target.targetCreated` with an `openerId`; the session adopts them
        // as tabs. One round trip, before any page exists.
        if std::env::var_os("NAVIGERA_NO_DISCOVER").is_none() {
            let _ = handle.block_on(client.send(
                "Target.setDiscoverTargets",
                json!({ "discover": true }),
                None,
                CMD_TIMEOUT,
            ));
        }
        Self {
            handle: handle.clone(),
            client,
            child: Mutex::new(child),
            profile_dir: Mutex::new(profile_dir),
            ws_url,
            shared,
            stderr: None,
            node_ws: None,
            node_client: Mutex::new(None),
            on_host: false,
        }
    }

    fn block_on<F: std::future::Future>(&self, fut: F) -> F::Output {
        self.handle.block_on(fut)
    }

    pub fn ws_url(&self) -> &str {
        &self.ws_url
    }

    /// Open a new tab target, attach a session, enable Page/Runtime domains.
    /// Create a page on Lightpanda: it requires an explicit browser context
    /// per connection (one context + one page per process).
    pub fn new_page_lightpanda(&self, url: Option<&str>) -> Result<Page> {
        self.block_on(async {
            let ctx = self
                .client
                .send("Target.createBrowserContext", json!({}), None, CMD_TIMEOUT)
                .await
                .context("Target.createBrowserContext")?;
            let browser_context_id = ctx
                .get("browserContextId")
                .and_then(Value::as_str)
                .ok_or_else(|| anyhow::anyhow!("createBrowserContext: no browserContextId"))?
                .to_string();
            let target = self
                .client
                .send(
                    "Target.createTarget",
                    json!({
                        "url": url.unwrap_or("about:blank"),
                        "browserContextId": browser_context_id,
                    }),
                    None,
                    CMD_TIMEOUT,
                )
                .await
                .context("Target.createTarget")?;
            let target_id = target.get("targetId").and_then(Value::as_str).ok_or_else(no_target_id)?.to_string();
            let session = self
                .client
                .send("Target.attachToTarget", json!({ "targetId": target_id, "flatten": true }), None, CMD_TIMEOUT)
                .await
                .context("Target.attachToTarget")?;
            let session_id = session
                .get("sessionId")
                .and_then(Value::as_str)
                .ok_or_else(|| anyhow::anyhow!("attachToTarget: no sessionId"))?
                .to_string();
            self.shared.register(&session_id, &target_id, "");
            let page = Page::new(
                self.handle.clone(),
                self.client.clone(),
                session_id.clone(),
                target_id,
                Arc::clone(&self.shared),
            );
            page.enable().await?;
            events::arm_dialog(&self.client, &self.shared, &session_id).await;
            // Since 1.0.9 a popup is a page with a target of its own, which
            // 1.0.10 reports to a connection that auto-attaches: attached
            // as it opens, its navigation's events come on its own session,
            // where the watcher reads the url to follow (`note_popup`).
            // Sent once the tab is attached: before there is a browser
            // context, Lightpanda answers it with a placeholder target. An
            // older engine (1.0.8: popups are frames of the tab) only sets
            // the flag.
            if let Err(e) = self
                .client
                .send(
                    "Target.setAutoAttach",
                    json!({ "autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true }),
                    None,
                    CMD_TIMEOUT,
                )
                .await
            {
                crate::timing::log(&format!(
                    "[browser] Target.setAutoAttach: {e:#}; popups open as targets are not followed"
                ));
            }
            Ok(page)
        })
    }

    /// Wait (briefly) until the event watcher has handled every event that
    /// arrived so far (see [`Shared::caught_up`]).
    pub fn caught_up(&self) -> bool {
        self.shared.caught_up(&self.client, Duration::from_millis(250))
    }

    /// See [`Shared::behind`].
    pub fn watcher_behind(&self) -> bool {
        self.shared.behind(&self.client)
    }

    /// Report downloads (`Browser.downloadWillBegin`/`downloadProgress`),
    /// saving them in `dir`, or where the browser would (no `dir`: a browser
    /// that is the user's own keeps its own setting).
    pub fn enable_downloads(&self, dir: Option<&std::path::Path>) -> Result<()> {
        self.enable_downloads_in(dir, None)
    }

    /// [`Browser::enable_downloads`] for one browser context (the default
    /// one without `context`).
    pub fn enable_downloads_in(&self, dir: Option<&std::path::Path>, context: Option<&str>) -> Result<()> {
        let mut params = match dir {
            Some(d) => {
                let there = self.shared.downloads.lock().unwrap().there.clone();
                let path = there.unwrap_or_else(|| d.display().to_string());
                json!({ "behavior": "allowAndName", "downloadPath": path, "eventsEnabled": true })
            }
            None => json!({ "behavior": "default", "eventsEnabled": true }),
        };
        if let Some(context) = context {
            params["browserContextId"] = json!(context);
        }
        self.block_on(self.client.send("Browser.setDownloadBehavior", params, None, CMD_TIMEOUT))?;
        let mut downloads = self.shared.downloads.lock().unwrap();
        match (context, dir) {
            (None, dir) => downloads.dir = dir.map(std::path::Path::to_path_buf),
            (Some(c), Some(d)) => {
                downloads.dirs.insert(c.to_string(), d.to_path_buf());
            }
            (Some(c), None) => {
                downloads.dirs.remove(c);
            }
        }
        Ok(())
    }

    /// Grant a permission (e.g. `geolocation`) to every origin, in one
    /// browser context (the default one without `context`).
    pub fn grant_permission(&self, permission: &str, context: Option<&str>) -> Result<()> {
        self.set_permission(permission, "granted", context)
    }

    /// `Browser.setPermission`: `setting` is `granted`, `denied` or `prompt`.
    pub fn set_permission(&self, permission: &str, setting: &str, context: Option<&str>) -> Result<()> {
        let mut params = json!({ "permission": { "name": permission }, "setting": setting });
        if let Some(context) = context {
            params["browserContextId"] = json!(context);
        }
        self.block_on(self.client.send("Browser.setPermission", params, None, CMD_TIMEOUT)).map(|_| ())
    }

    /// Pause every request of every target at the browser, for the domain
    /// allowlist: a tab's own interception starts only once navigera has
    /// attached to it, and a popup's first request goes out before that.
    /// `shared`: other processes' sessions use this browser too, so a
    /// request no tab of this process made is theirs to judge. The flag is
    /// set first: a request paused before the reply is answered by it.
    pub fn intercept_all(&self, shared: bool) -> Result<()> {
        use std::sync::atomic::Ordering::Relaxed;
        let mode = if shared { events::INTERCEPT_SHARED } else { events::INTERCEPT_OWN };
        self.shared.intercept_all.store(mode, Relaxed);
        let params = json!({ "patterns": [{ "urlPattern": "*", "requestStage": "Request" }] });
        if let Err(e) = self.block_on(self.client.send("Fetch.enable", params, None, CMD_TIMEOUT)) {
            self.shared.intercept_all.store(events::INTERCEPT_OFF, Relaxed);
            return Err(e.context("Fetch.enable on the browser"));
        }
        Ok(())
    }

    /// The watcher's shared state (dialog log, popups, navigation).
    pub fn shared(&self) -> &Arc<Shared> {
        &self.shared
    }

    /// See [`Shared::stored`]: the scripts of a site whose items are back,
    /// or are replaced.
    pub fn remove_scripts(&self, scripts: Vec<(String, String)>) {
        super::events::remove_scripts(&self.client, scripts);
    }

    /// How dialogs in `scope` (a session's browser context, "" for the
    /// default one) are answered from now on.
    pub fn set_dialog_policy(&self, scope: &str, policy: DialogPolicy) {
        self.shared.policy.lock().unwrap().insert(scope.to_string(), policy);
        let page_side = self.shared.dialogs_mode.load(std::sync::atomic::Ordering::Relaxed) == events::DIALOGS_PAGE;
        if self.shared.is_single_target() || page_side {
            let sessions: Vec<String> = self.shared.sessions.lock().unwrap().keys().cloned().collect();
            for session in sessions {
                // Page-side functions answer per their own scope's policy:
                // only this scope's change.
                if page_side && self.shared.scope_of(&session) != scope {
                    continue;
                }
                self.block_on(events::arm_dialog(&self.client, &self.shared, &session));
            }
        }
    }

    /// What the tabs that the pages of `scope` open get before their first
    /// request, from now on (see [`super::newtab`]). The browser holds new
    /// tabs since the first time there is something to give; not one that
    /// navigera did not start, and not an app, whose windows are its own.
    pub fn new_tabs_get(&self, scope: &str, tab: NewTab) {
        if tab.is_empty() {
            self.shared.new_tabs.lock().unwrap().remove(scope);
        } else {
            self.shared.new_tabs.lock().unwrap().insert(scope.to_string(), Arc::new(tab));
        }
        self.hold_new_tabs(scope);
    }

    /// Nobody sees this browser's windows, so nobody can answer a login
    /// window of its (see [`super::login_window`]). `mac`: it runs on macOS.
    pub fn nobody_there(&self, mac: bool) {
        self.shared.login_windows.nobody_there(mac);
        self.hold_new_tabs("");
    }

    fn hold_new_tabs(&self, scope: &str) {
        use std::sync::atomic::Ordering::Relaxed;
        let app = self.shared.adopt_windows.load(Relaxed);
        let ours = self.on_host || (self.child.lock().unwrap().is_some() && !app && !self.shared.is_single_target());
        if !ours || !self.shared.gives(scope) || self.shared.holding.swap(true, Relaxed) {
            return;
        }
        let held = self.block_on(async {
            if self.on_host {
                return self.client.send(newtab::HOLD_NEW_TABS, json!({}), None, CMD_TIMEOUT).await;
            }
            // On a session of the browser of its own: it attaches to the
            // tabs there are too, and says so as for a tab attached to on
            // purpose.
            let own = self.client.send("Target.attachToBrowserTarget", json!({}), None, CMD_TIMEOUT).await?;
            let own = own["sessionId"].as_str().context("attachToBrowserTarget: no sessionId")?;
            let own = self.shared.holder.get_or_init(|| own.to_string());
            let hold = serde_json::from_str(newtab::HOLD)?;
            self.client.send("Target.setAutoAttach", hold, Some(own), CMD_TIMEOUT).await
        });
        if let Err(e) = held {
            eprintln!("[browser] a tab that a page opens gets the settings after its first page: {e:#}");
        }
    }

    /// What the browser said to a command written before.
    pub fn answer(&self, posted: super::client::Posted, timeout: Duration) -> Result<Value> {
        self.block_on(posted.answer(timeout))
    }

    /// Attach to a page target the browser opened on its own (a popup) and
    /// enable it like a tab we created. `scope`: the browser context of the
    /// session it belongs to ("" for the default one).
    pub fn attach_page(&self, target_id: &str, scope: &str) -> Result<Page> {
        self.attach(target_id, scope, None)
    }

    /// [`Browser::attach_page`] for a tab that a page opened. With what it
    /// got as it opened; none when that is not what the session has now, or
    /// it got nothing: the caller gives it the settings then.
    pub fn attach_opened(&self, target_id: &str, scope: &str) -> Result<(Page, Option<Dressed>)> {
        let dressed = || self.shared.dressed.lock().unwrap().remove(target_id);
        let mut tab = dressed();
        if tab.is_none() && self.shared.holding.load(std::sync::atomic::Ordering::Relaxed) {
            // That a tab is held comes right behind that it is there: an
            // answer the browser gives now comes after both.
            let about = json!({ "targetId": target_id });
            let _ = self.block_on(self.client.send("Target.getTargetInfo", about, None, CMD_TIMEOUT));
            self.caught_up();
            tab = dressed();
        }
        let now = self.shared.new_tabs.lock().unwrap().get(scope).cloned();
        if let Some(old) = tab.take_if(|tab| tab.tab.as_ref().map(Arc::as_ptr) != now.as_ref().map(Arc::as_ptr)) {
            // Its settings go with its session.
            self.shared.unregister(&old.session);
            newtab::drop_session(&self.client, &self.shared, &old.session);
        }
        let page = self.attach(target_id, scope, tab.as_ref().map(|tab| tab.session.clone()))?;
        Ok((page, tab))
    }

    /// The tab of a target, in the CDP session it has (`held`: enabled as
    /// the tab opened) or a new one.
    fn attach(&self, target_id: &str, scope: &str, held: Option<String>) -> Result<Page> {
        let new = held.is_none();
        self.block_on(async {
            let session_id = match held {
                Some(session) => session,
                None => {
                    let params = json!({ "targetId": target_id, "flatten": true });
                    let session = self.client.send("Target.attachToTarget", params, None, CMD_TIMEOUT).await;
                    let session = session.context("Target.attachToTarget")?;
                    let session = session["sessionId"].as_str().context("attachToTarget: no sessionId")?;
                    self.shared.register(session, target_id, scope);
                    session.to_string()
                }
            };
            let page = Page::new(
                self.handle.clone(),
                self.client.clone(),
                session_id.clone(),
                target_id.to_string(),
                Arc::clone(&self.shared),
            );
            if new {
                page.enable().await?;
            }
            events::arm_dialog(&self.client, &self.shared, &session_id).await;
            // The popup's navigation started before we attached: read where
            // it stands so the next op waits for it instead of reading the
            // initial about:blank.
            let target_url = self
                .client
                .send("Target.getTargetInfo", json!({ "targetId": target_id }), None, CMD_TIMEOUT)
                .await
                .ok()
                .and_then(|i| i.pointer("/targetInfo/url").and_then(Value::as_str).map(str::to_string))
                .unwrap_or_default();
            let tree = async {
                let tree = self.client.send("Page.getFrameTree", json!({}), Some(&session_id), CMD_TIMEOUT);
                // A held tab whose first page is on its way answers once that
                // is there. Its events have said all there is to know.
                let awaited = async {
                    while new || self.shared.nav_state(&session_id).awaited_since().is_none() {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                };
                tokio::select! {
                    tree = tree => tree.unwrap_or_default(),
                    _ = awaited => Value::Null,
                }
            };
            let (tree, doc) = tokio::join!(tree, async {
                // The events of one that was held say the rest. A script
                // run in its blank document would be the init scripts'
                // first, and the page may go on in that same window.
                if !new {
                    return Value::Null;
                }
                let read = json!({ "expression": "[document.readyState, location.href]", "returnByValue": true });
                let read = self.client.send("Runtime.evaluate", read, Some(&session_id), CMD_TIMEOUT).await;
                read.ok().and_then(|r| r.pointer("/result/value").cloned()).unwrap_or_default()
            });
            let frame = |key: &str| tree.pointer("/frameTree/frame").and_then(|f| f[key].as_str());
            let ready = doc.get(0).and_then(Value::as_str).unwrap_or("complete");
            let href = if new { doc.get(1).and_then(Value::as_str) } else { frame("url") };
            let pending = href == Some("about:blank") && !target_url.is_empty() && target_url != "about:blank";
            self.shared.seed_nav(&session_id, ready, pending, frame("loaderId"), frame("unreachableUrl"));
            Ok(page)
        })
    }

    pub fn new_page(&self, url: Option<&str>) -> Result<Page> {
        self.new_page_in(url, false)
    }

    /// [`Browser::new_page`] in a window of its own: in a user's browser
    /// the agent works beside their tabs, not among them.
    pub fn new_page_in(&self, url: Option<&str>, new_window: bool) -> Result<Page> {
        self.new_page_with(url, new_window, None)
    }

    /// A tab in a window of its own; `behind`: opened without taking the
    /// keyboard from the window that has it (a browser that can't, the
    /// headless shell, opens it as usual).
    pub fn new_window(&self, url: Option<&str>, behind: bool) -> Result<Page> {
        self.new_window_in(url, behind, None)
    }

    /// [`Browser::new_window`] in a browser context (`None`: the default one).
    pub fn new_window_in(&self, url: Option<&str>, behind: bool, context: Option<&str>) -> Result<Page> {
        if behind {
            match self.new_page_opts(url, true, true, context) {
                Err(e) if format!("{e:#}").contains("Target.createTarget") => {
                    crate::timing::log(&format!(
                        "[browser] a window behind the others was refused ({e:#}); opening it in front"
                    ));
                }
                other => return other,
            }
        }
        self.new_page_with(url, true, context)
    }

    /// A new browser context: its own cookies, storage and cache, as a
    /// fresh incognito profile has. `params`: the settings of its network
    /// ([`crate::domains`]), or nothing.
    pub fn create_context(&self, params: Value) -> Result<String> {
        let r = self.block_on(self.client.send("Target.createBrowserContext", params, None, CMD_TIMEOUT))?;
        r.get("browserContextId")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| anyhow::anyhow!("createBrowserContext: no browserContextId"))
    }

    /// Every cookie of a browser context (the default one without
    /// `context`). Asked of the browser itself: a page's session may not
    /// name a context.
    pub fn context_cookies(&self, context: Option<&str>) -> Result<Value> {
        let params = match context {
            Some(c) => json!({ "browserContextId": c }),
            None => json!({}),
        };
        self.block_on(self.client.send("Storage.getCookies", params, None, CMD_TIMEOUT))
    }

    /// Close a context made by [`Browser::create_context`] and its tabs.
    pub fn dispose_context(&self, id: &str) -> Result<()> {
        self.block_on(self.client.send(
            "Target.disposeBrowserContext",
            json!({ "browserContextId": id }),
            None,
            CMD_TIMEOUT,
        ))
        .map(|_| ())
    }

    /// A tab, in a window of its own or not, in a context or the default one.
    pub fn new_page_with(&self, url: Option<&str>, new_window: bool, context: Option<&str>) -> Result<Page> {
        self.new_page_opts(url, new_window, false, context)
    }

    /// A tab in the background, in a context or the default one.
    pub fn new_background_page(&self, context: Option<&str>) -> Result<Page> {
        self.new_page_opts(None, false, true, context)
    }

    fn new_page_opts(
        &self,
        url: Option<&str>,
        new_window: bool,
        background: bool,
        context: Option<&str>,
    ) -> Result<Page> {
        let mut params = json!({ "url": url.unwrap_or("about:blank") });
        if new_window {
            params["newWindow"] = json!(true);
        }
        if background {
            params["background"] = json!(true);
        }
        if let Some(context) = context {
            params["browserContextId"] = json!(context);
        }
        self.block_on(async {
            let target = self
                .client
                .send("Target.createTarget", params, None, CMD_TIMEOUT)
                .await
                .context("Target.createTarget")?;
            let target_id = target.get("targetId").and_then(Value::as_str).ok_or_else(no_target_id)?.to_string();
            let session = self
                .client
                .send("Target.attachToTarget", json!({ "targetId": target_id, "flatten": true }), None, CMD_TIMEOUT)
                .await
                .context("Target.attachToTarget")?;
            let session_id = session
                .get("sessionId")
                .and_then(Value::as_str)
                .ok_or_else(|| anyhow::anyhow!("attachToTarget: no sessionId"))?
                .to_string();
            self.shared.register(&session_id, &target_id, context.unwrap_or(""));
            let page = Page::new(
                self.handle.clone(),
                self.client.clone(),
                session_id.clone(),
                target_id,
                Arc::clone(&self.shared),
            );
            page.enable().await?;
            events::arm_dialog(&self.client, &self.shared, &session_id).await;
            Ok(page)
        })
    }

    /// The browser's user agent (`Browser.getVersion`): an Electron app's
    /// says `Electron/<version>` unless the app set its own.
    pub fn user_agent(&self) -> Result<String> {
        let v = self.block_on(self.client.send("Browser.getVersion", json!({}), None, CMD_TIMEOUT))?;
        Ok(v.get("userAgent").and_then(Value::as_str).unwrap_or_default().to_string())
    }

    /// The browser's product and full version (`Browser.getVersion`'s
    /// `product`, `Chrome/153.0.8010.12`): the user agent's is cut to the
    /// major version.
    pub fn product(&self) -> Result<String> {
        let v = self.block_on(self.client.send("Browser.getVersion", json!({}), None, CMD_TIMEOUT))?;
        Ok(v.get("product").and_then(Value::as_str).unwrap_or_default().to_string())
    }

    /// The runtime this browser's connection runs on, for launching
    /// another browser from the same thread (`cdp --list` over a pipe).
    pub fn handle(&self) -> &tokio::runtime::Handle {
        &self.handle
    }

    /// A target's type now (`page`, `webview`, …): it can change after the
    /// target is created.
    pub fn target_type(&self, target_id: &str) -> Option<String> {
        self.block_on(self.client.send("Target.getTargetInfo", json!({ "targetId": target_id }), None, CMD_TIMEOUT))
            .ok()?
            .pointer("/targetInfo/type")
            .and_then(Value::as_str)
            .map(str::to_string)
    }

    /// Each page (and `<webview>`) target's URL and title, by target id.
    pub fn target_infos(&self) -> Result<std::collections::HashMap<String, (String, String)>> {
        self.block_on(async {
            let targets = self.client.send("Target.getTargets", json!({}), None, CMD_TIMEOUT).await?;
            let text = |t: &Value, key: &str| t.get(key).and_then(Value::as_str).unwrap_or_default().to_string();
            Ok(targets
                .get("targetInfos")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter(|t| matches!(t.get("type").and_then(Value::as_str), Some("page" | "webview")))
                .map(|t| (text(t, "targetId"), (bare(&text(t, "url")).into_owned(), text(t, "title"))))
                .collect())
        })
    }

    /// The browser's page targets, in the order it lists them: (target id,
    /// url, title). Its DevTools windows are left out.
    pub fn page_rows(&self) -> Result<Vec<(String, String, String)>> {
        self.block_on(async {
            let targets = self.client.send("Target.getTargets", json!({}), None, CMD_TIMEOUT).await?;
            let text = |t: &Value, key: &str| t.get(key).and_then(Value::as_str).unwrap_or_default().to_string();
            Ok(targets
                .get("targetInfos")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter(|t| t.get("type").and_then(Value::as_str) == Some("page"))
                .map(|t| (text(t, "targetId"), bare(&text(t, "url")).into_owned(), text(t, "title")))
                .filter(|(_, url, _)| !url.starts_with("devtools://"))
                .collect())
        })
    }

    /// What each tab shows the person at the browser, asked of the tab's
    /// document in a session of its own, opened and closed again here, so
    /// that a tab navigera doesn't work in is only looked at. A tab that
    /// doesn't answer within `wait` (a frozen background tab, one held by
    /// an `alert`) is left out.
    pub fn tab_views(&self, targets: &[String], wait: Duration) -> std::collections::HashMap<String, TabView> {
        let views = self.block_on(futures_util::future::join_all(targets.iter().map(|target| async move {
            let attached = self
                .client
                .send("Target.attachToTarget", json!({ "targetId": target, "flatten": true }), None, wait)
                .await
                .ok()?;
            let session = attached.get("sessionId").and_then(Value::as_str)?.to_string();
            let answer = self
                .client
                .send(
                    "Runtime.evaluate",
                    json!({ "expression": TAB_VIEW_JS, "returnByValue": true }),
                    Some(&session),
                    wait,
                )
                .await;
            let _ = self.client.send("Target.detachFromTarget", json!({ "sessionId": session }), None, wait).await;
            let value = answer.ok()?.pointer("/result/value").cloned()?;
            Some((target.clone(), TabView::from_answer(&value)))
        })));
        views.into_iter().flatten().collect()
    }

    /// List open tab targets: (target_id, url). In an Electron app, its
    /// `<webview>`s too (marked in [`Shared::embedded`]).
    pub fn tab_targets(&self) -> Result<Vec<(String, String)>> {
        let app = self.shared.adopt_windows.load(std::sync::atomic::Ordering::Relaxed);
        self.block_on(async {
            let targets = self.client.send("Target.getTargets", json!({}), None, CMD_TIMEOUT).await?;
            let mut out = Vec::new();
            if let Some(list) = targets.get("targetInfos").and_then(Value::as_array) {
                for t in list {
                    let kind = t.get("type").and_then(Value::as_str);
                    let webview = app && kind == Some("webview");
                    if kind != Some("page") && !webview {
                        continue;
                    }
                    let id = t.get("targetId").and_then(Value::as_str).unwrap_or("");
                    let url = t.get("url").and_then(Value::as_str).unwrap_or("");
                    if webview {
                        self.shared.embedded.lock().unwrap().insert(id.to_string());
                    }
                    out.push((id.to_string(), url.to_string()));
                }
            }
            Ok(out)
        })
    }

    /// On a shared browser's host: close the browser as soon as no client
    /// uses it. Returns how many other clients use it now.
    pub fn close_host_if_unused(&self) -> Result<usize> {
        let r = self.block_on(self.client.send(crate::shared::CLOSE_IF_UNUSED, json!({}), None, CMD_TIMEOUT))?;
        Ok(r.get("others").and_then(Value::as_u64).unwrap_or(0) as usize)
    }

    /// The pid of the browser's own process, where it says.
    pub fn browser_pid(&self) -> Option<u32> {
        let ask = self.client.send("SystemInfo.getProcessInfo", json!({}), None, Duration::from_secs(2));
        let said = self.block_on(ask).ok()?;
        let of = |p: &&Value| p["type"] == "browser";
        said["processInfo"].as_array()?.iter().find(of)?["id"].as_u64()?.try_into().ok()
    }

    /// `Browser.close`: the browser shuts down gracefully (profile saved).
    /// The reply may never come: the connection drops as it exits.
    pub fn close_remote(&self) -> Result<()> {
        let _ = self.block_on(self.client.send("Browser.close", json!({}), None, Duration::from_secs(5)));
        Ok(())
    }

    /// Bring a tab to the front, as best it can be: on a busy macOS machine
    /// the browser sometimes takes the whole command timeout to answer (the
    /// window it activates never comes forward), and a `reset` or
    /// `tab-select` failed with it. A few seconds, then on without it: the
    /// tab is the one the session acts on either way.
    pub fn activate_target(&self, target_id: &str) -> Result<()> {
        self.shared.login_windows.to_front(target_id);
        self.block_on(async {
            match self
                .client
                .send("Target.activateTarget", json!({ "targetId": target_id }), None, Duration::from_secs(3))
                .await
            {
                Err(e) if format!("{e:#}").contains(super::client::NO_ANSWER) => {
                    eprintln!("[browser] activating tab {target_id} took over 3 s; going on");
                    Ok(())
                }
                other => other.map(|_| ()),
            }
        })
    }

    pub fn close_target(&self, target_id: &str) -> Result<()> {
        self.block_on(async {
            self.client.send("Target.closeTarget", json!({ "targetId": target_id }), None, CMD_TIMEOUT).await?;
            Ok(())
        })
    }

    /// If the browser process has exited (crashed, killed), how.
    /// Exit status plus the browser's last stderr lines, for errors when
    /// the browser died (at launch or mid-session).
    pub fn death_report(&self) -> String {
        // The pipe closes as soon as the browser dies, often before the drain
        // thread has read its last lines, and those say why ("No usable
        // sandbox!", which the launch fallback looks for). Wait for the end
        // of the stream while the browser is dying; a browser still running
        // after 50 ms is not dying, and its error needs no stderr.
        if let Some(stderr) = &self.stderr {
            let started = std::time::Instant::now();
            while !stderr.closed() && started.elapsed() < Duration::from_millis(300) {
                if started.elapsed() > Duration::from_millis(50) && self.exit_status().is_none() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        let status = self.exit_status().unwrap_or_else(|| "no exit status yet".into());
        let tail = self.stderr.as_ref().map(|s| s.tail()).filter(|t| !t.is_empty());
        let fatal = self.stderr.as_ref().and_then(|s| s.first_fatal());
        let fatal = fatal.filter(|f| !tail.as_ref().is_some_and(|t| t.contains(f.as_str())));
        let mut report = format!("exited: {status}");
        if let Some(fatal) = fatal {
            report.push_str(&format!("; it logged: {fatal}"));
        }
        if let Some(tail) = tail {
            report.push_str(&format!("; its stderr ends with:\n{tail}"));
        }
        report
    }

    pub fn exit_status(&self) -> Option<String> {
        let mut slot = self.child.lock().ok()?;
        slot.as_mut()?.over().map(|status| status.to_string())
    }

    /// Shut the browser down: kill it, delete its profile, reap it.
    ///
    /// The profile is a throwaway temp dir, so Chrome's graceful shutdown
    /// (flushing prefs, history, caches) saves nothing we keep — it only
    /// costs time: navigera used to send `Browser.close` and wait up to
    /// 500 ms for the process to exit, which every session and cold start
    /// paid. go-rod (leakless) and chromiumoxide (kill-on-drop) don't wait
    /// for it either. Renderer and helper processes exit on their own once
    /// the browser process is gone.
    ///
    /// On Unix nothing here waits for the kernel to tear the killed browser
    /// down (~20 ms for Chrome): SIGKILL can't be ignored, the profile is
    /// deleted meanwhile (unlinking files a dying process still holds is
    /// fine, and a removed directory takes no new entries), and the zombie
    /// is reaped on a background thread — or by init once we exit. Only if
    /// the delete fails (a file appeared mid-walk) do we wait and retry.
    /// Windows can't delete files a process still holds open, so there the
    /// browser is reaped first.
    pub fn close(&self) {
        let started = std::time::Instant::now();
        self.client.shutdown();
        if let Some(node) = self.node_client.lock().ok().and_then(|mut slot| slot.take()) {
            node.shutdown();
        }
        let profile = self.profile_dir.lock().ok().and_then(|mut slot| slot.take());
        let Some(mut child) = self.child.lock().ok().and_then(|mut slot| slot.take()) else {
            drop(profile);
            crate::timing::record("close", started);
            return;
        };
        child.end();
        let deleted = cfg!(unix) && profile.as_ref().is_none_or(Profile::delete);
        if deleted {
            std::thread::spawn(move || drop(child));
        } else {
            drop(child);
        }
        // Deletes the profile if it is still there (a no-op otherwise).
        drop(profile);
        crate::timing::record("close", started);
    }
}

/// A browser whose start failed never gets to [`Browser::close`]. It is
/// closed all the same, the connection first: ended before that, it would
/// be reported as lost.
impl Drop for Browser {
    fn drop(&mut self) {
        if self.child.get_mut().is_ok_and(|child| child.is_some()) {
            self.close();
        }
    }
}

/// Where a program is told to put its temporary files.
const TEMP_VARS: &[&str] = if cfg!(windows) { &["TMP", "TEMP"] } else { &["TMPDIR"] };

/// Environment for `lightpanda serve`: no usage telemetry.
const LIGHTPANDA_ENV: &[(&str, &str)] = &[("LIGHTPANDA_DISABLE_TELEMETRY", "1")];

/// The environment a CDP server engine's `serve` runs with.
fn serve_env(server: CdpServer) -> &'static [(&'static str, &'static str)] {
    match server {
        CdpServer::Lightpanda => LIGHTPANDA_ENV,
        CdpServer::Obscura | CdpServer::Moli => &[],
    }
}

/// A CDP server engine's `serve` arguments, on 127.0.0.1:`port`.
fn serve_args(server: CdpServer, port: u16) -> Vec<String> {
    match server {
        CdpServer::Lightpanda => lightpanda_serve_args(port),
        CdpServer::Obscura => obscura_serve_args(port),
        CdpServer::Moli => moli_serve_args(port),
    }
}

/// `obscura serve` arguments. Obscura refuses loopback and private
/// addresses unless told (an SSRF guard for a server others reach): a
/// local dev server is what agents test, and Chrome loads it.
fn obscura_serve_args(port: u16) -> Vec<String> {
    let port = port.to_string();
    ["serve", "--host", "127.0.0.1", "--port", &port, "--allow-private-network"].iter().map(|s| s.to_string()).collect()
}

/// `moli serve` arguments. Without `--layout` Moli answers geometry from a
/// fixed compatibility layout and paints nothing: clicks would land on
/// made-up boxes and screenshots would fail. `--realtime` (Moli 1.1.28+)
/// keeps geometry current without a screenshot, so a script-added element
/// has a box and `innerText` at the next read and boxes follow a scroll;
/// it takes precedence over `--layout`, which stays for the first layout.
/// Moli before 1.1.28 rejects the unknown flag, so 1.1.28 is the floor for
/// live layout — older Moli still works, via the fallback below and the
/// 1x1 refresh. Whether the engine's layout is live is still probed, not
/// assumed.
fn moli_serve_args(port: u16) -> Vec<String> {
    let port = port.to_string();
    ["serve", "--host", "127.0.0.1", "--port", &port, "--layout", "--realtime"].iter().map(|s| s.to_string()).collect()
}

/// The same launch without `--realtime`: what old Moli runs after it
/// rejects the flag (see `launch_server`).
fn moli_serve_args_layout_only(port: u16) -> Vec<String> {
    moli_serve_args(port).into_iter().filter(|a| a != "--realtime").collect()
}

/// clap's rejection of an unknown `--realtime` flag, as Moli before 1.1.28
/// prints it: `error: unexpected argument '--realtime' found`.
fn rejects_realtime(said: &str) -> bool {
    said.contains("unexpected argument '--realtime'")
}

/// Moli's version (`moli 1.1.27` -> `1.1.27`); best effort, empty when the
/// binary cannot say.
fn moli_version(bin: &str) -> String {
    std::process::Command::new(bin)
        .arg("--version")
        .output()
        .ok()
        .and_then(|o| {
            String::from_utf8(o.stdout)
                .ok()
                .and_then(|s| s.split_whitespace().last().map(|v| v.trim_start_matches('v').to_string()))
        })
        .unwrap_or_default()
}

/// `lightpanda serve` arguments. `serve` loads no sub-resources by default:
/// iframes (card and support widgets) would be empty documents, and without
/// stylesheets `display:none` content would count as visible.
fn lightpanda_serve_args(port: u16) -> Vec<String> {
    let port = port.to_string();
    ["serve", "--host", "127.0.0.1", "--port", &port, "--load-resources", "iframe", "--load-resources", "stylesheet"]
        .iter()
        .map(|s| s.to_string())
        .collect()
}

/// The endpoint answered `Target.createTarget` without a tab: it speaks
/// WebSocket but is not a browser's own DevTools endpoint (a page's or a
/// worker's `/devtools/page/...` URL, a relay that answers for the browser).
fn no_target_id() -> anyhow::Error {
    anyhow::anyhow!(
        "the endpoint opened no tab (its createTarget answer has no targetId): it is not a browser's \
         DevTools endpoint. Attach to the browser's own WebSocket URL (`webSocketDebuggerUrl` of its \
         /json/version, a path starting /devtools/browser/), not a page's"
    )
}

/// The child's exit status once it has exited, polling for up to `wait`.
fn wait_exit(child: &mut Owned, wait: Duration) -> Option<std::process::ExitStatus> {
    let deadline = std::time::Instant::now() + wait;
    loop {
        if let Some(status) = child.over() {
            return Some(status);
        }
        if std::time::Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cdp::client::Codec;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// A browser that says its address and then stands still is waited for: on
    /// a busy Windows machine one took no connection for over 15 s, and `show`
    /// failed.
    #[test]
    #[cfg(unix)]
    fn a_browser_that_stands_still_after_its_start_is_waited_for() {
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("ws://{}/devtools/browser/it", port.local_addr().unwrap());
        let temp = tempfile::tempdir().unwrap();
        let exe = temp.path().join("chrome").display().to_string();
        // Written by another process: a program that any of this one's threads
        // has open for writing can't be started.
        let script = format!("#!/bin/sh\necho 'DevTools listening on {address}' >&2\nexec sleep 60\n");
        let write = ["-c", "printf %s \"$2\" > \"$1\" && chmod 755 \"$1\"", "sh", &exe, &script];
        assert!(std::process::Command::new("sh").args(write).status().unwrap().success());
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(16));
            // It answers, and hangs up: nothing to close.
            drop(tokio_tungstenite::tungstenite::accept(port.accept().unwrap().0).unwrap());
        });
        let opts = LaunchOptions {
            exe,
            headless: false,
            chrome_flags: Vec::new(),
            debugging_port: None,
            pipe: false,
            pipe_codec: Codec::Json,
        };
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let browser = Browser::launch(runtime.handle(), &opts).map(|browser| browser.ws_url.clone());
        assert_eq!(browser.map_err(|e| format!("{e:#}")), Ok(address));
    }

    /// A server that ends because another program has its port, or had it for
    /// a moment, gets another one, twice at most; one that ends by itself
    /// doesn't.
    #[test]
    fn a_server_whose_port_was_taken_is_started_on_another() {
        let temp = tempfile::tempdir().unwrap();
        for (taken, held, starts) in [(0, true, 1), (1, true, 2), (9, true, 3), (1, false, 2), (9, false, 3)] {
            let mut ports = Vec::new();
            let seen = std::cell::RefCell::new(&mut ports);
            let args = |port: u16| {
                let mut seen = seen.borrow_mut();
                seen.push(port);
                let mut says = "it ends by itself";
                if seen.len() <= taken && held {
                    // Takes the port, and closes each connection to it.
                    let other = std::net::TcpListener::bind(("127.0.0.1", port)).unwrap();
                    std::thread::spawn(move || other.incoming().for_each(drop));
                } else if seen.len() <= taken {
                    // The port is free again by the time anyone looks.
                    says = "address already in use";
                }
                [if cfg!(windows) { "/C" } else { "-c" }.to_string(), format!("echo {says}&& exit 1")].to_vec()
            };
            let program = if cfg!(windows) { "cmd" } else { "sh" };
            let e = serve_on_a_free_port(program, args, CdpServer::Lightpanda, temp.path()).err().unwrap();
            assert!(format!("{e:#}").contains("before listening on 127.0.0.1:"), "{e:#}");
            assert_eq!(ports.len(), starts, "taken {taken}, held {held}: {ports:?}");
            ports.dedup();
            assert_eq!(ports.len(), starts, "the same port again: {ports:?}");
        }
    }

    #[test]
    fn a_taken_port_is_read_from_what_each_server_says() {
        for said in [
            // Lightpanda 1.0.10, Moli 1.1.35, Obscura 0.2.9.
            r#"$scope=app $level=fatal $msg="address already in use" host=127.0.0.1 port=54425 hint="Another process""#,
            "Error: protocol server failed: failed to bind protocol server to 127.0.0.1:60999: Address already in use (os error 98)",
            "Error: bind 127.0.0.1:50081: Address already in use (os error 98)",
            // Windows, in German.
            "Error: bind 127.0.0.1:50081: Normalerweise darf jede Socketadresse nur jeweils einmal verwendet werden. (os error 10048)",
        ] {
            assert!(says_in_use(said), "{said}");
        }
        for said in ["", "error: unexpected argument '--realtime' found", "Permission denied (os error 13)"] {
            assert!(!says_in_use(said), "{said}");
        }
    }

    /// The browser says that a tab is held right after it says that it is
    /// there. A session that looks in between waits for that word: with a
    /// second CDP session the tab would run each init script twice.
    #[test]
    fn a_tab_taken_in_early_waits_for_the_word_that_it_is_held() {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let (ours, theirs) = tokio::io::duplex(1 << 16);
        let asked = Arc::new(Mutex::new(Vec::<String>::new()));
        let heard = Arc::clone(&asked);
        // A browser that answers everything, and sends its word on the tab
        // with the answer about it.
        runtime.spawn(async move {
            let (mut read, mut write) = tokio::io::split(theirs);
            let (mut all, mut chunk) = (Vec::new(), [0; 4096]);
            while let Ok(n @ 1..) = read.read(&mut chunk).await {
                all.extend_from_slice(&chunk[..n]);
                while let Some(end) = all.iter().position(|b| *b == 0) {
                    let command: Value = serde_json::from_slice(&all[..end]).unwrap();
                    all.drain(..=end);
                    let method = command["method"].as_str().unwrap().to_string();
                    let mut says = vec![json!({ "id": command["id"], "result": { "sessionId": "second" } })];
                    if method == "Target.getTargetInfo" && !heard.lock().unwrap().contains(&method) {
                        let tab = json!({ "targetId": "new", "type": "page", "openerId": "tab" });
                        let held = json!({ "sessionId": "first", "targetInfo": tab, "waitingForDebugger": true });
                        says.insert(0, json!({ "method": "Target.attachedToTarget", "params": held }));
                    }
                    heard.lock().unwrap().push(method);
                    for message in says {
                        write.write_all(format!("{message}\0").as_bytes()).await.unwrap();
                    }
                }
            }
        });
        let (read, write) = tokio::io::split(ours);
        let client = runtime.block_on(async { CdpClient::connect_framed(read, write, Codec::Json) });
        let mut browser = Browser::finish(runtime.handle(), client, None, None, String::new());
        browser.on_host = true;
        browser.shared.register("opener", "tab", "mine");
        browser.new_tabs_get("mine", NewTab { init_scripts: vec!["one".into()], ..Default::default() });
        let (page, got) = browser.attach_opened("new", "mine").unwrap();
        assert_eq!((page.session_id(), got.is_some()), ("first", true));
        assert!(!asked.lock().unwrap().iter().any(|method| method == "Target.attachToTarget"));
    }

    /// A tab whose old document is gone and whose new one isn't there yet
    /// refuses a capture. That is over in a moment, so it is asked again; any
    /// other refusal is told at once.
    #[test]
    fn a_capture_refused_between_two_documents_is_asked_again() {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        for (refusal, times, asked, works) in [
            ("Not attached to an active page", 1, 2, true),
            ("Not attached to an active page", 9, 4, false),
            ("Unable to capture screenshot", 9, 1, false),
        ] {
            let (ours, theirs) = tokio::io::duplex(1 << 16);
            let captures = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let seen = Arc::clone(&captures);
            runtime.spawn(async move {
                let (mut read, mut write) = tokio::io::split(theirs);
                let (mut all, mut chunk) = (Vec::new(), [0; 4096]);
                while let Ok(n @ 1..) = read.read(&mut chunk).await {
                    all.extend_from_slice(&chunk[..n]);
                    while let Some(end) = all.iter().position(|b| *b == 0) {
                        let command: Value = serde_json::from_slice(&all[..end]).unwrap();
                        all.drain(..=end);
                        let mut says =
                            json!({ "id": command["id"], "result": { "sessionId": "first", "data": "aGk=" } });
                        if command["method"] == "Page.captureScreenshot"
                            && seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst) < times
                        {
                            says = json!({ "id": command["id"], "error": { "code": -32000, "message": refusal } });
                        }
                        write.write_all(format!("{says}\0").as_bytes()).await.unwrap();
                    }
                }
            });
            let (read, write) = tokio::io::split(ours);
            let client = runtime.block_on(async { CdpClient::connect_framed(read, write, Codec::Json) });
            let mut browser = Browser::finish(runtime.handle(), client, None, None, String::new());
            browser.on_host = true;
            browser.shared.register("opener", "tab", "mine");
            let (page, _) = browser.attach_opened("new", "mine").unwrap();
            // A clip: one capture at a time.
            let clip = json!({ "x": 0, "y": 0, "width": 1, "height": 1 });
            let shot = page.screenshot_clip(Duration::from_secs(5), false, None, Some(clip));
            assert_eq!(captures.load(std::sync::atomic::Ordering::SeqCst), asked, "{refusal}, {times}: {shot:?}");
            match shot {
                Ok(png) => assert!(works && png == b"hi"),
                Err(e) => assert!(!works && format!("{e:#}").contains(refusal), "{e:#}"),
            }
        }
    }

    #[test]
    fn a_chrome_family_browser_is_named_by_its_executable() {
        for (exe, name) in [
            ("/opt/google/chrome/chrome", "Chrome"),
            ("/home/u/.cache/navigera/chrome-headless-shell-linux64/chrome-headless-shell", "Chrome"),
            ("/usr/bin/microsoft-edge", "Edge"),
            ("/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge", "Edge"),
            ("/usr/bin/brave-browser", "Brave"),
            ("/usr/bin/chromium-browser", "Chromium"),
            ("/usr/bin/vivaldi-stable", "Vivaldi"),
            ("/usr/bin/opera", "Opera"),
        ] {
            assert_eq!(chromium_name(exe), name, "{exe}");
        }
    }

    #[test]
    fn the_users_tab_is_the_focused_one_else_the_one_shown_last() {
        let view = |visible, focused, shown_at| TabView { visible, focused, shown_at };
        // The window with the keyboard wins, even over a tab shown later.
        let tabs = [("a", view(true, false, 900.0)), ("b", view(true, true, 100.0)), ("c", view(false, false, 950.0))];
        assert_eq!(TabView::current(tabs.iter().map(|(k, v)| (*k, v))), Some("b"));
        // A tab off screen that says it has focus (navigera typed in it)
        // is not the one the person looks at.
        let tabs = [("a", view(true, false, 100.0)), ("d", view(false, true, 950.0))];
        assert_eq!(TabView::current(tabs.iter().map(|(k, v)| (*k, v))), Some("a"));
        // They type in a terminal: no tab has focus; of the tabs on screen
        // (one per window), the one that came on screen last.
        let tabs = [("a", view(true, false, 900.0)), ("b", view(true, false, 100.0)), ("c", view(false, false, 950.0))];
        assert_eq!(TabView::current(tabs.iter().map(|(k, v)| (*k, v))), Some("a"));
        // Every window minimized: the tab seen last.
        let tabs = [("a", view(false, false, 900.0)), ("c", view(false, false, 950.0))];
        assert_eq!(TabView::current(tabs.iter().map(|(k, v)| (*k, v))), Some("c"));
        assert_eq!(TabView::current(std::iter::empty::<(&str, &TabView)>()), None);
        let answer = serde_json::json!([true, false, 1.5e12]);
        assert_eq!(TabView::from_answer(&answer), view(true, false, 1.5e12));
    }

    #[test]
    fn lightpanda_serve_loads_iframes_and_stylesheets_without_telemetry() {
        let args = lightpanda_serve_args(9333);
        assert_eq!(&args[..5], ["serve", "--host", "127.0.0.1", "--port", "9333"]);
        let loads: Vec<&str> = args.windows(2).filter(|w| w[0] == "--load-resources").map(|w| w[1].as_str()).collect();
        assert_eq!(loads, ["iframe", "stylesheet"]);
        assert!(!args.iter().any(|a| a.contains("xvfb")), "serve is headless: {args:?}");
        assert_eq!(LIGHTPANDA_ENV, [("LIGHTPANDA_DISABLE_TELEMETRY", "1")]);
        assert_eq!(serve_args(CdpServer::Lightpanda, 9333), args);
    }

    #[test]
    fn obscura_reaches_local_servers_and_moli_lays_pages_out() {
        let args = serve_args(CdpServer::Obscura, 9334);
        assert_eq!(&args[..5], ["serve", "--host", "127.0.0.1", "--port", "9334"]);
        assert!(args.iter().any(|a| a == "--allow-private-network"), "{args:?}");
        let args = serve_args(CdpServer::Moli, 9335);
        assert_eq!(&args[..5], ["serve", "--host", "127.0.0.1", "--port", "9335"]);
        assert!(args.iter().any(|a| a == "--layout"), "{args:?}");
        assert!(args.iter().any(|a| a == "--realtime"), "{args:?}");
        assert!(serve_env(CdpServer::Obscura).is_empty() && serve_env(CdpServer::Moli).is_empty());
        let layout_only = moli_serve_args_layout_only(9335);
        assert!(layout_only.iter().any(|a| a == "--layout"), "{layout_only:?}");
        assert!(!layout_only.iter().any(|a| a == "--realtime"), "{layout_only:?}");
    }

    #[test]
    fn rejects_realtime_spots_clap() {
        assert!(rejects_realtime(
            "error: unexpected argument '--realtime' found\n\nUsage: moli serve --host <HOST> --port <PORT> --layout"
        ));
        assert!(!rejects_realtime("error: something else went wrong"));
        assert!(!rejects_realtime(""));
    }

    fn fake_engine(name: &str, unix_script: &str, windows_script: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("navigera-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        #[cfg(unix)]
        {
            let _ = windows_script;
            let bin = dir.join("fake-moli");
            crate::proc::write_script(&bin, unix_script);
            bin
        }
        #[cfg(windows)]
        {
            let _ = unix_script;
            // Windows cannot execute a shebang script (os error 193);
            // a .bat file runs through cmd.exe.
            let bin = dir.join("fake-moli.bat");
            std::fs::write(&bin, windows_script).unwrap();
            bin
        }
    }

    #[test]
    fn a_server_that_exits_before_listening_fails_at_once() {
        let bin = fake_engine(
            "fake-engine-exits",
            "#!/bin/sh\necho \"fake engine: cannot start in <$TMPDIR>\" >&2\nexit 2\n",
            "@echo off\r\necho fake engine: cannot start in ^<%TEMP%^> 1>&2\r\nexit /b 2\r\n",
        );
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let started = std::time::Instant::now();
        let err = match Browser::launch_server(rt.handle(), CdpServer::Moli, bin.to_str().unwrap()) {
            Ok(_) => panic!("launch_server should have failed"),
            Err(e) => e,
        };
        // Fail-fast means seconds, not the 60 s wait: 5 s leaves margin
        // for a slow Windows runner (cmd.exe spawn measured 2.02 s).
        assert!(started.elapsed() < std::time::Duration::from_secs(5), "took {:?}", started.elapsed());
        let msg = format!("{err:#}");
        let temp = msg.split("fake engine: cannot start in <").nth(1).and_then(|m| m.split('>').next());
        let temp = std::path::Path::new(temp.unwrap_or_else(|| panic!("{msg}")));
        assert!(
            temp.display().to_string().contains(super::super::profile::PREFIX),
            "a temp directory of its own: {msg}"
        );
        assert!(!temp.exists(), "left behind: {}", temp.display());
        // ExitStatus displays as "exit status: 2" on Unix, "exit code: 2"
        // on Windows.
        assert!(msg.contains("exit status: 2") || msg.contains("exit code: 2"), "{msg}");
    }

    #[test]
    fn old_moli_falls_back_to_layout_only() {
        // First spawn prints clap's rejection and exits 2; the relaunch
        // (no --realtime) prints a different error and exits 2. The launch
        // must fail fast on the layout-only command line, proving the
        // relaunch ran.
        let bin = fake_engine(
            "fake-engine-fallback",
            "#!/bin/sh\ncase \"$*\" in\n  *--realtime*) echo \"error: unexpected argument '--realtime' found\" >&2; exit 2;;\n  *) echo 'fake engine: layout-only run also failed (test)' >&2; exit 2;;\nesac\n",
            "@echo off\r\necho %* | findstr /C:\"--realtime\" >nul\r\nif %errorlevel%==0 (\r\n  echo error: unexpected argument '--realtime' found 1>&2\r\n  exit /b 2\r\n)\r\necho fake engine: layout-only run also failed (test) 1>&2\r\nexit /b 2\r\n",
        );
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let started = std::time::Instant::now();
        let err = match Browser::launch_server(rt.handle(), CdpServer::Moli, bin.to_str().unwrap()) {
            Ok(_) => panic!("launch_server should have failed"),
            Err(e) => e,
        };
        assert!(started.elapsed() < std::time::Duration::from_secs(5), "took {:?}", started.elapsed());
        let msg = format!("{err:#}");
        assert!(msg.contains("--layout"), "{msg}");
        assert!(!msg.contains("--realtime"), "{msg}");
        assert!(msg.contains("layout-only run also failed"), "{msg}");
    }
}
