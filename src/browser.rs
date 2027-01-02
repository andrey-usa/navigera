//! Browser sessions on the from-scratch CDP engine (`crate::cdp`).
//!
//! `BrowserSession` is the unit the CLI drives: one browser, a tab list with
//! an active tab, navigation with retry, and the script/text helpers the
//! agent needs. The wire protocol in `navigera.rs` is unchanged.

use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use serde::de::DeserializeOwned;

use crate::cdp::client::Codec;
use crate::cdp::{
    self, AxOptions, Browser, DialogPolicy, LaunchOptions, Page, Target, DEFAULT_ELEMENT_WAIT, SIDE_EFFECTS_CHECKED,
    SIDE_EFFECTS_RUN,
};
use crate::domains::{DomainPolicy, Hold};
use crate::proxy::Way;
use crate::relay::Relay;
use crate::signin::{Asks, Login};

/// Tokio runtime for the CDP engine: 2 workers is plenty for a sequential
/// CLI, and keeps RSS/CPU far below a default multi-thread runtime.
fn engine_runtime() -> Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .thread_name("cdp-engine")
        .build()
        .context("build CDP engine runtime")
}

/// Chromium launch flags.
///
/// Beyond the basics, this is the standard automation set CDP drivers ship
/// by default: no
/// background networking, component updates, crash reporter, sync, metrics
/// or Translate competing with the page for CPU, and no throttling of
/// background tabs. `--no-startup-window` skips Chrome's initial tab (the
/// session opens its own), saving a renderer process per launch. Site
/// isolation is relaxed as go-rod does, so cross-site iframes share a
/// renderer instead of each spawning one; the throwaway profile holds no
/// one's cookies. Chrome honours only the last `--disable-features` /
/// `--enable-features` flag, so each list is a single flag.
///
/// `--disable-field-trial-config`: Chromium and Chrome for Testing builds
/// otherwise turn on the experiments of Chrome's field trial testing
/// config, which cost about 19 MiB per page here (8 pages: 894 -> 716 MiB
/// in all) and make the browser differ from build to build. Playwright and
/// Puppeteer pass it too; official Chrome builds ignore that config.
///
/// The renderer sandbox stays on: an agent opens pages nobody vetted, and the
/// sandbox is what contains a renderer exploit. `--no-sandbox` is added only
/// where Chrome cannot have one (see [`chrome_flags`]).
const CHROME_FLAGS: &[&str] = &[
    "--disable-dev-shm-usage",
    "--disable-field-trial-config",
    "--disable-blink-features=AutomationControlled",
    "--no-first-run",
    "--no-default-browser-check",
    "--no-startup-window",
    "--disable-default-apps",
    "--disable-infobars",
    // Two things a visible window puts over the page, which nobody is
    // there to dismiss: the search engine choice a fresh profile is asked
    // for, and the "restore pages?" bubble of a profile whose last browser
    // was killed. No effect on a headless launch (start and first page
    // 322 ms with and without, 12 runs each).
    "--disable-search-engine-choice-screen",
    "--hide-crash-restore-bubble",
    "--window-size=1440,900",
    "--disable-background-networking",
    "--disable-background-timer-throttling",
    "--disable-backgrounding-occluded-windows",
    "--disable-renderer-backgrounding",
    "--disable-breakpad",
    "--disable-client-side-phishing-detection",
    "--disable-component-extensions-with-background-pages",
    "--disable-component-update",
    "--disable-extensions",
    "--disable-hang-monitor",
    "--disable-ipc-flooding-protection",
    "--disable-popup-blocking",
    "--disable-prompt-on-repost",
    "--disable-sync",
    "--metrics-recording-only",
    "--password-store=basic",
    "--use-mock-keychain",
    "--force-color-profile=srgb",
    "--disable-site-isolation-trials",
    // Not `OptimizationHints`: disabling it makes Chrome 151 segfault on the
    // first page (bisected in chrome-bisect run 37464048004; every other
    // feature here is fine there). Its hint fetches are network work that
    // `--disable-background-networking` already stops.
    // NetworkTimeServiceQuerying, PreconnectToSearch: the browser asked
    // Google for the time and opened a connection to the search engine at
    // every start, whatever page was asked for.
    // OptimizationGuideManifestBroker: at every start the browser asked
    // Google's update server for the list of on-device AI models, a
    // request `--disable-component-update` does not stop (it only tells
    // the server not to answer with an update). Nothing is lost: with
    // component updates off no model was ever downloaded. Chrome 154 to
    // 156 have no switch for it and still ask.
    "--disable-features=Translate,TranslateUI,MediaRouter,DialMediaRouteProvider,AutofillServerCommunication,CertificateTransparencyComponentUpdater,InterestFeedContentSuggestions,site-per-process,NetworkTimeServiceQuerying,PreconnectToSearch,OptimizationGuideManifestBroker",
    ENABLE_FEATURES,
];

/// WebMCP: the tools a page registers on `document.modelContext`
/// (`webmcp-list`, `webmcp-call`); a Chrome without it ignores the name.
///
/// `NetworkServiceInProcess2` (Chromium's name for `kNetworkServiceInProcess`;
/// the `NetworkServiceInProcess` passed before did nothing): the network
/// service runs in the browser process instead of a utility process of its
/// own: one process fewer per browser, and after a start, a goto and an
/// `ax` the browser's PSS 280.4 -> 262.5 MiB (Chrome 153) and 181.0 ->
/// 171.1 MiB (chrome-headless-shell 158), Linux, medians of 16 interleaved,
/// no range overlapping; the times overlap. Not on macOS, the one desktop where Chrome sandboxes that
/// process by default (`IsNetworkSandboxEnabled`): there it stays apart.
/// On Linux and Windows the sandbox is a feature that is off unless a
/// field trial turns it on, and navigera's fresh profiles fetch none; there
/// the process runs with `--service-sandbox-type=none`, Edge's too (Chrome
/// 155-159, chrome-headless-shell 158 and Edge 157 on CI's Linux and
/// Windows; `tests/network_service.rs` asks the browser on every run). An administrator can
/// turn it on there with the `NetworkServiceSandboxEnabled` policy, which
/// Chrome applies only to a network service in a process of its own: when a
/// policy asks for it, the feature is left out ([`network_sandbox_by_policy`]).
#[cfg(target_os = "macos")]
const ENABLE_FEATURES: &str = "--enable-features=WebMCP";
#[cfg(not(target_os = "macos"))]
const ENABLE_FEATURES: &str = "--enable-features=NetworkServiceInProcess2,WebMCP";

/// The policy that sandboxes Chrome's network service, and the largest
/// policy file read for it (a policy file is a few hundred bytes).
#[cfg(any(test, not(target_os = "macos")))]
const NETWORK_SANDBOX_POLICY: &str = "NetworkServiceSandboxEnabled";
#[cfg(any(test, all(unix, not(target_os = "macos"))))]
const POLICY_FILE_MAX: u64 = 1 << 20;

/// Managed policy directories of the Chromium browsers navigera may launch
/// on Linux (Chromium's `policy_paths.cc`; Edge's and Brave's own).
#[cfg(all(unix, not(target_os = "macos")))]
const POLICY_DIRS: &[&str] = &[
    "/etc/opt/chrome/policies/managed",
    "/etc/opt/chrome_for_testing/policies/managed",
    "/etc/chromium/policies/managed",
    "/etc/opt/edge/policies/managed",
    "/etc/brave/policies/managed",
];

/// Policy keys of the same browsers on Windows, read under both
/// HKEY_LOCAL_MACHINE and HKEY_CURRENT_USER.
#[cfg(windows)]
const POLICY_KEYS: &[&str] = &[
    r"SOFTWARE\Policies\Google\Chrome",
    r"SOFTWARE\Policies\Google\Chrome for Testing",
    r"SOFTWARE\Policies\Chromium",
    r"SOFTWARE\Policies\Microsoft\Edge",
    r"SOFTWARE\Policies\BraveSoftware\Brave",
];

/// Whether an administrator's policy asks a Chromium browser on this machine
/// to sandbox its network service. Any one of them saying so counts, whichever
/// browser is launched: the cost of a wrong yes is the ~10 MiB the feature
/// saves, the cost of a wrong no is the sandbox the administrator asked for.
fn network_sandbox_by_policy() -> bool {
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let dirs: Vec<&Path> = POLICY_DIRS.iter().map(Path::new).collect();
        policy_files_ask_for_network_sandbox(&dirs)
    }
    #[cfg(windows)]
    {
        registry_asks_for_network_sandbox(POLICY_KEYS)
    }
    #[cfg(not(any(all(unix, not(target_os = "macos")), windows)))]
    {
        false
    }
}

/// Whether a JSON policy file in one of `dirs` sets the network sandbox
/// policy to true (Chrome reads every file in a managed directory).
#[cfg(any(test, all(unix, not(target_os = "macos"))))]
fn policy_files_ask_for_network_sandbox(dirs: &[&Path]) -> bool {
    dirs.iter().filter_map(|dir| std::fs::read_dir(dir).ok()).flatten().flatten().any(|entry| {
        let path = entry.path();
        std::fs::metadata(&path).is_ok_and(|m| m.is_file() && m.len() <= POLICY_FILE_MAX)
            && std::fs::read(&path)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
                .is_some_and(|policy| policy.get(NETWORK_SANDBOX_POLICY) == Some(&serde_json::Value::Bool(true)))
    })
}

/// Whether one of `keys`, under HKEY_LOCAL_MACHINE or HKEY_CURRENT_USER,
/// holds the network sandbox policy as a nonzero DWORD.
#[cfg(windows)]
fn registry_asks_for_network_sandbox(keys: &[&str]) -> bool {
    use std::ffi::c_void;
    #[link(name = "advapi32")]
    extern "system" {
        fn RegGetValueW(
            key: *mut c_void,
            sub_key: *const u16,
            value: *const u16,
            flags: u32,
            kind: *mut u32,
            data: *mut c_void,
            size: *mut u32,
        ) -> i32;
    }
    const RRF_RT_REG_DWORD: u32 = 0x10;
    // The predefined HKEY_CURRENT_USER and HKEY_LOCAL_MACHINE, sign-extended
    // as Windows defines them.
    let roots = [0x8000_0002u32 as i32 as isize as *mut c_void, 0x8000_0001u32 as i32 as isize as *mut c_void];
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let value = wide(NETWORK_SANDBOX_POLICY);
    keys.iter().map(|key| wide(key)).any(|key| {
        roots.iter().any(|&root| {
            let mut data = 0u32;
            let mut size = std::mem::size_of::<u32>() as u32;
            // SAFETY: `key` and `value` are NUL-terminated UTF-16 that live past
            // the call; `data` is the 4 bytes `size` says it is, and
            // RRF_RT_REG_DWORD makes the call fail instead of writing a value of
            // any other type or length.
            let status = unsafe {
                RegGetValueW(
                    root,
                    key.as_ptr(),
                    value.as_ptr(),
                    RRF_RT_REG_DWORD,
                    std::ptr::null_mut(),
                    (&mut data as *mut u32).cast(),
                    &mut size,
                )
            };
            status == 0 && data != 0
        })
    })
}

/// `flag` (an `--enable-features=` list) without the feature `name`.
fn without_feature(flag: &str, name: &str) -> String {
    match flag.strip_prefix("--enable-features=") {
        Some(list) => {
            let kept: Vec<&str> = list.split(',').filter(|f| *f != name).collect();
            format!("--enable-features={}", kept.join(","))
        }
        None => flag.to_string(),
    }
}

/// [`CHROME_FLAGS`] adjusted by two diagnostic knobs, for bisecting a
/// browser-version-specific failure in CI without a rebuild:
/// `NAVIGERA_DROP_FLAGS` (comma-separated prefixes to remove) and
/// `NAVIGERA_EXTRA_FLAGS` (space-separated flags to add).
pub(crate) fn chrome_flags() -> Vec<String> {
    let drop: Vec<String> = std::env::var("NAVIGERA_DROP_FLAGS")
        .map(|v| v.split(',').map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect())
        .unwrap_or_default();
    let mut flags: Vec<String> = CHROME_FLAGS
        .iter()
        .filter(|f| !drop.iter().any(|d| f.starts_with(d.as_str())))
        .map(|f| f.to_string())
        .collect();
    if !cfg!(target_os = "macos") && network_sandbox_by_policy() {
        for flag in &mut flags {
            *flag = without_feature(flag, "NetworkServiceInProcess2");
        }
    }
    if no_sandbox_wanted(crate::proc::running_as_root(), std::env::var("NAVIGERA_NO_SANDBOX").ok().as_deref()) {
        flags.push(NO_SANDBOX.into());
    }
    if let Ok(extra) = std::env::var("NAVIGERA_EXTRA_FLAGS") {
        flags.extend(extra.split_whitespace().map(str::to_string));
    }
    merge_feature_flags(flags)
}

/// What a headless launch turns off besides [`CHROME_FLAGS`]: the address
/// bar's popups. A headless browser shows no address bar, yet each of its
/// windows (one per browser context, so one per `reset`) loaded Chrome's
/// WebUI omnibox popup and its AI-mode page into a renderer of their own,
/// about 100 MiB and a page load each. Without them, 24 TodoMVC scenarios
/// through bitti (a context each) took 7.9 -> 6.8 s, 17.8 -> 11.3 s of CPU
/// and a browser peak of 890 -> 750 MiB (medians of 5). A visible browser
/// keeps them: its address bar is there for the user.
///
/// `AimEnabled` is the address bar's AI mode itself: with it on, the
/// browser asked the search engine at every start, and again when its
/// account list arrived, whether the user may use AI mode
/// (`www.google.com/async/folae`).
const HEADLESS_DISABLED_FEATURES: &str = "--disable-features=WebUIOmniboxPopup,WebUIOmniboxAimPopup,AimEnabled";

/// What a browser for sessions with a list (`--allow-domains`) is launched
/// with besides. WebRTC picks its own connections: it asks neither the
/// Fetch stage nor the context's proxy settings that close the rest (see
/// [`crate::domains`]), and Chrome has no such setting per context. Without
/// UDP it can only connect as a proxy would let it. The same setting twice:
/// full Chrome knows the first name, chrome-headless-shell the second.
const LISTED_FLAGS: &[&str] = &[
    "--webrtc-ip-handling-policy=disable_non_proxied_udp",
    "--force-webrtc-ip-handling-policy=disable_non_proxied_udp",
];

/// [`chrome_flags`] for a launch of navigera's own, headless or not;
/// `listed`: for sessions with a list. Its flags come first, so that
/// `NAVIGERA_EXTRA_FLAGS` can still set them otherwise.
pub(crate) fn launch_flags(headless: bool, listed: bool) -> Vec<String> {
    let mut flags = chrome_flags();
    if listed {
        flags.splice(0..0, LISTED_FLAGS.iter().map(|f| f.to_string()));
    }
    if headless {
        flags.push(HEADLESS_DISABLED_FEATURES.into());
        flags = merge_feature_flags(flags);
    }
    flags
}

/// One `--enable-features` and one `--disable-features` holding every
/// feature the flags name: Chrome keeps only the last of each, so a feature
/// added through `NAVIGERA_EXTRA_FLAGS` would otherwise drop navigera's own.
pub(crate) fn merge_feature_flags(flags: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(flags.len());
    let mut lists: Vec<(&str, usize, Vec<String>)> = Vec::new();
    for flag in flags {
        let Some((prefix, list)) = ["--enable-features=", "--disable-features="]
            .iter()
            .find_map(|p| flag.strip_prefix(p).map(|rest| (*p, rest.to_string())))
        else {
            out.push(flag);
            continue;
        };
        let names = list.split(',').map(str::trim).filter(|n| !n.is_empty()).map(str::to_string);
        match lists.iter_mut().find(|(p, ..)| *p == prefix) {
            Some((_, _, all)) => {
                for n in names {
                    if !all.contains(&n) {
                        all.push(n);
                    }
                }
            }
            None => {
                lists.push((prefix, out.len(), names.collect()));
                out.push(String::new());
            }
        }
    }
    for (prefix, at, names) in lists {
        out[at] = format!("{prefix}{}", names.join(","));
    }
    out
}

const NO_SANDBOX: &str = "--no-sandbox";

/// How long a `wait` watches in the page before it looks again from here
/// (a navigation, cross-origin frames, the budget).
const WATCH: Duration = Duration::from_millis(300);
/// [`WATCH`] on an engine that keeps its first layout until a screenshot:
/// one poll, laid out again before each (see `Page::fresh_layout`).
const WATCH_KEPT_LAYOUT: Duration = Duration::from_millis(100);

/// How long a `wait` that gave up has waited: its own limit, of which the
/// next page's site may have taken a part before `wait`, the look at the
/// page. Less only where its caller's time was over before.
fn waited(limit_ms: Option<f64>, wait: Duration) -> Duration {
    let limit = limit_ms.map(|ms| Duration::from_secs_f64(ms / 1000.0));
    let began = crate::cdp::BEGAN.get().map(|began| began.elapsed());
    limit.zip(began).map_or(wait, |(limit, took)| limit.min(took).max(wait))
}

/// What a `wait` that gave up says: what never came or, for the end of
/// something (`--gone`), what is still there.
/// `why`: what kept the page from answering, if anything is known.
fn gave_up(what: &str, place: &str, wait: Duration, why: Option<String>) -> String {
    let ms = wait.as_millis();
    let said = match what.strip_suffix(" gone") {
        Some(thing) if !what.contains(" and ") => format!("{thing}{place} still there after {ms} ms"),
        _ => format!("{what}{place} not seen within {ms} ms"),
    };
    match why {
        Some(why) => format!("wait: {said}: {why}"),
        None => format!("wait: {said} (wait longer with --timeout-ms)"),
    }
}

/// `--natural`: the browser looks like the browser it is, not like an
/// automated one. Set once per process, before the browser starts.
static NATURAL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Turn natural mode on for the browsers this process starts.
pub fn set_natural(on: bool) {
    NATURAL.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// Whether browsers started here run in natural mode (`--natural`, or
/// `NAVIGERA_NATURAL=1`).
pub fn natural() -> bool {
    NATURAL.load(std::sync::atomic::Ordering::Relaxed)
        || std::env::var("NAVIGERA_NATURAL").is_ok_and(|v| !v.trim().is_empty() && v.trim() != "0")
}

/// How long element ops wait for their element when the op names no
/// timeout of its own: `--wait-ms` (on `start`, `serve`, `mcp` or a single
/// command), else `NAVIGERA_WAIT_MS`, else [`DEFAULT_ELEMENT_WAIT`]. A test
/// suite against a slow app sets it once instead of on every step.
static ELEMENT_WAIT_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Set the element wait for this process (`None` leaves it as it is).
pub fn set_element_wait(ms: Option<f64>) {
    if let Some(ms) = ms.filter(|ms| ms.is_finite() && *ms > 0.0) {
        ELEMENT_WAIT_MS.store(ms as u64, std::sync::atomic::Ordering::Relaxed);
    }
}

/// The element wait in force (see [`set_element_wait`]).
pub fn element_wait() -> Duration {
    let ms = ELEMENT_WAIT_MS.load(std::sync::atomic::Ordering::Relaxed);
    if ms > 0 {
        return Duration::from_millis(ms);
    }
    std::env::var("NAVIGERA_WAIT_MS")
        .ok()
        .and_then(|v| v.trim().parse::<f64>().ok())
        .filter(|ms| ms.is_finite() && *ms > 0.0)
        .map(|ms| Duration::from_millis(ms as u64))
        .unwrap_or(DEFAULT_ELEMENT_WAIT)
}

/// Where downloads are saved: `--download-dir`, else
/// `NAVIGERA_DOWNLOAD_DIR`, else a directory of this process's own under
/// the system temp directory.
static DOWNLOAD_DIR: std::sync::Mutex<Option<std::path::PathBuf>> = std::sync::Mutex::new(None);

/// Set the download directory for the browsers this process starts.
pub fn set_download_dir(dir: Option<&str>) {
    if let Some(dir) = dir.filter(|d| !d.trim().is_empty()) {
        *DOWNLOAD_DIR.lock().unwrap() = Some(std::path::PathBuf::from(dir));
    }
}

/// The download directory in force (absolute). One that was asked for is
/// created if missing. The default is this process's `downloads-<pid>` in a
/// temp directory only this user can enter: what a signed-in session
/// downloads is theirs. The browser makes it with the first download, so a
/// session that downloads nothing leaves none.
pub fn download_dir() -> Result<std::path::PathBuf> {
    let chosen = DOWNLOAD_DIR
        .lock()
        .unwrap()
        .clone()
        .or_else(|| std::env::var_os("NAVIGERA_DOWNLOAD_DIR").filter(|v| !v.is_empty()).map(Into::into));
    let dir = match chosen {
        Some(dir) => {
            std::fs::create_dir_all(&dir).with_context(|| format!("download directory {}", dir.display()))?;
            dir
        }
        None => crate::session::private_temp_dir()
            .context("download directory")?
            .join(format!("downloads-{}", std::process::id())),
    };
    // Not `canonicalize`: on Windows it gives a `\\?\C:\…` path, and Chrome
    // cancels every download into one of those.
    Ok(std::path::absolute(&dir).unwrap_or(dir))
}

/// What a headless Chrome shows a page that a windowed one does not, put
/// right for natural mode: the user agent says `HeadlessChrome` (in
/// `navigator.userAgent`, in workers, in every request's header), and the
/// screen is 800x600 behind a larger window. The user agent becomes the one
/// the same Chrome sends with a window -- its major version, the reduced form
/// Chrome sends -- and the screen 1920x1080. Navigator's `webdriver` flag
/// is off in every mode (`--disable-blink-features=AutomationControlled`),
/// and nothing here passes `--enable-automation`. A windowed browser needs
/// none of this. chrome-headless-shell is refused: it is a different
/// program, and its client hints, plugins and `window.chrome` say headless
/// whatever the flags.
pub fn natural_flags(exe: &str, headless: bool) -> Result<Vec<String>> {
    if !headless {
        return Ok(Vec::new());
    }
    let stem = Path::new(exe).file_stem().map(|s| s.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    if matches!(stem.as_str(), "chrome-headless-shell" | "headless_shell") {
        bail!(
            "--natural needs the full Chrome: {exe} is chrome-headless-shell, which tells a page it is headless \
             whatever navigera does; point --chromium or $CHROME_BIN at Chrome"
        );
    }
    let mut flags = vec!["--screen-info={1920x1080}".to_string()];
    match chrome_major(exe) {
        Some(major) => flags.push(format!("--user-agent={}", windowed_user_agent(exe, major))),
        None => crate::timing::log(&format!("[browser] natural: no version from {exe}; user agent left as is")),
    }
    Ok(flags)
}

/// The user agent Chrome `major` sends with a window on this platform.
fn windowed_user_agent(exe: &str, major: u32) -> String {
    let platform = if cfg!(windows) {
        "Windows NT 10.0; Win64; x64"
    } else if cfg!(target_os = "macos") {
        "Macintosh; Intel Mac OS X 10_15_7"
    } else {
        "X11; Linux x86_64"
    };
    let edge = if is_edge(exe) { format!(" Edg/{major}.0.0.0") } else { String::new() };
    format!("Mozilla/5.0 ({platform}) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{major}.0.0.0 Safari/537.36{edge}")
}

/// Whether `exe` is Microsoft Edge (`msedge.exe`, `microsoft-edge`, the
/// macOS app's `Microsoft Edge`).
fn is_edge(exe: &str) -> bool {
    Path::new(exe).file_name().is_some_and(|f| f.to_string_lossy().to_ascii_lowercase().contains("edge"))
}

/// The major version of a Chrome-family executable: from the version
/// directory beside it on Windows (where `--version` opens a window instead
/// of printing), else from `--version`, which costs a launch about 30 ms, so
/// the answer is noted in the session directory against the binary's path,
/// size and modification time (an update asks again).
pub fn chrome_major(exe: &str) -> Option<u32> {
    let parse = |text: &str| -> Option<u32> {
        text.split(|c: char| c.is_whitespace() || c == '/')
            .find(|w| {
                w.split('.').count() == 4
                    && w.split('.').all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
            })
            .and_then(|w| w.split('.').next()?.parse().ok())
    };
    if cfg!(windows) {
        let dir = Path::new(exe).parent()?;
        return std::fs::read_dir(dir)
            .ok()?
            .filter_map(|e| e.ok())
            .filter_map(|e| {
                // `141.0.7390.37\` in an install, `141.0.7390.37.manifest`
                // in a Chrome for Testing archive.
                let name = e.file_name().to_string_lossy().into_owned();
                parse(name.strip_suffix(".manifest").unwrap_or(&name))
            })
            .max();
    }
    let note = exe_note(exe, "chrome-version", false);
    if let Some(major) = note.as_ref().and_then(|n| std::fs::read_to_string(n).ok()).and_then(|t| t.trim().parse().ok())
    {
        return Some(major);
    }
    let out = std::process::Command::new(exe)
        .arg("--version")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    let major = parse(&String::from_utf8_lossy(&out.stdout))?;
    if let Some(note) = note {
        let _ = std::fs::write(note, major.to_string());
    }
    Some(major)
}

/// The window a user would look at: the largest the app shows. Which ones
/// it shows, its main process says (`BrowserWindow.isVisible()`); without
/// it, the largest window, since a page's own `visibilityState` is wrong
/// both ways (a `show: false` window says visible on its first load, a
/// shown one under Xvfb says hidden) and only breaks a tie. None when
/// every window is hidden (or there are none), or, with `all_known`, while
/// any window can't say yet (its page has no context).
fn best_window(pages: &[crate::cdp::Page], browser: &Browser, timeout: Duration, all_known: bool) -> Option<usize> {
    // A window made with `show: false` says it is visible on its first
    // load (Electron's paintWhenInitiallyHidden): the main process knows.
    let windows = window_visibility(browser, timeout);
    let embedded = browser.shared().embedded.lock().unwrap().clone();
    let mut best: Option<(usize, (f64, bool))> = None;
    for (i, page) in pages.iter().enumerate() {
        // A `<webview>` is part of a window, not one.
        if embedded.contains(page.target_id()) {
            continue;
        }
        let Some((says_hidden, area, url)) = page.window_shown(timeout) else {
            if all_known {
                return None;
            }
            continue;
        };
        if hidden_by_main(&url, windows.as_deref()) == Some(true) {
            continue;
        }
        let rank = (area, !says_hidden);
        if best.is_none_or(|(_, r)| rank.0 > r.0 || (rank.0 == r.0 && rank.1 && !r.1)) {
            best = Some((i, rank));
        }
    }
    best.map(|(i, _)| i)
}

/// Each window of an Electron app as its main process sees it: (URL,
/// `isVisible()`), when its inspector answers.
fn window_visibility(browser: &Browser, timeout: Duration) -> Option<Vec<(String, bool)>> {
    if !browser.has_main_process() {
        return None;
    }
    let windows = browser
        .eval_main(
            "({ BrowserWindow }) => BrowserWindow.getAllWindows().filter((w) => !w.isDestroyed()).map((w) => [w.webContents.getURL(), w.isVisible()])",
            timeout,
        )
        .ok()?;
    Some(windows.as_array()?.iter().filter_map(|w| Some((w[0].as_str()?.to_string(), w[1].as_bool()?))).collect())
}

/// Whether the main process says the window at `url` is hidden: only when
/// it knows a window there and none of them is visible (a window still
/// loading has another URL on each side, and its own word counts).
fn hidden_by_main(url: &str, windows: Option<&[(String, bool)]>) -> Option<bool> {
    let mut at = windows?.iter().filter(|(u, _)| u == url).peekable();
    at.peek()?;
    Some(at.all(|(_, visible)| !visible))
}

/// What `start --electron <app>` runs: an executable as it is, or for an
/// app's directory or main script, the Electron binary its `node_modules`
/// holds (the `electron` npm package's `dist/`, looked for from the app
/// upward), with the app as its first argument.
pub fn resolve_electron(app: &str, args: &[String]) -> Result<(String, Vec<String>)> {
    let path = std::path::Path::new(app);
    let script = path.extension().and_then(|e| e.to_str()).is_some_and(|e| matches!(e, "js" | "cjs" | "mjs"));
    if path.is_file() && !script {
        return Ok((app.to_string(), args.to_vec()));
    }
    if !path.exists() {
        // A packaged app's command, found on PATH.
        let bare = path.components().count() == 1;
        let on_path = bare.then(|| std::env::var_os("PATH")).flatten().and_then(|paths| {
            std::env::split_paths(&paths)
                .flat_map(|dir| [dir.join(app), dir.join(format!("{app}.exe"))])
                .find(|candidate| candidate.is_file())
        });
        if let Some(exe) = on_path {
            return Ok((exe.display().to_string(), args.to_vec()));
        }
        bail!(
            "--electron {app}: no such file or directory (give the app's directory, its main script, or an executable)"
        );
    }
    // A packaged macOS app (`Foo.app`) runs its bundle's executable.
    if path.is_dir() && path.extension().is_some_and(|e| e == "app") {
        let macos = path.join("Contents").join("MacOS");
        let named = path.file_stem().map(|stem| macos.join(stem)).filter(|exe| exe.is_file());
        let only = || {
            let files: Vec<_> =
                std::fs::read_dir(&macos).ok()?.flatten().map(|e| e.path()).filter(|p| p.is_file()).collect();
            if files.len() == 1 {
                files.into_iter().next()
            } else {
                None
            }
        };
        if let Some(exe) = named.or_else(only) {
            return Ok((exe.display().to_string(), args.to_vec()));
        }
        bail!("--electron {app}: no executable found in {}; pass it to --electron", macos.display());
    }
    let start =
        if path.is_dir() { path.to_path_buf() } else { path.parent().map(|p| p.to_path_buf()).unwrap_or_default() };
    let start = std::fs::canonicalize(&start).unwrap_or(start);
    let binary = if cfg!(target_os = "macos") {
        "Electron.app/Contents/MacOS/Electron"
    } else if cfg!(windows) {
        "electron.exe"
    } else {
        "electron"
    };
    let found = start
        .ancestors()
        .map(|dir| dir.join("node_modules").join("electron").join("dist").join(binary))
        .find(|candidate| candidate.is_file());
    let Some(exe) = found else {
        bail!(
            "--electron {app}: no Electron found in node_modules from {} upward; run `npm install electron` in the app, or pass the Electron binary (or a packaged app) to --electron and the app with --electron-arg",
            start.display()
        );
    };
    let mut all = vec![app.to_string()];
    all.extend(args.iter().cloned());
    Ok((exe.display().to_string(), all))
}

/// Chrome refuses to start its sandbox as root (containers, CI images);
/// `NAVIGERA_NO_SANDBOX=1` turns it off explicitly.
pub(crate) fn no_sandbox_wanted(root: bool, env: Option<&str>) -> bool {
    root || env.is_some_and(|v| !v.trim().is_empty() && v.trim() != "0")
}

pub(crate) const NO_SANDBOX_WARNING: &str =
    "navigera: this machine can't give Chrome its sandbox, so it runs without one \
     (pages are not isolated from your account). Fix: enable unprivileged user \
     namespaces or Chrome's setuid helper; NAVIGERA_NO_SANDBOX=1 silences this.";

/// Where navigera notes that `exe` could not have a sandbox on this machine.
///
/// Without the note every launch pays for one that fails first (about
/// 350 ms on a GitHub runner with Chrome for Testing). It sits in the
/// private session directory and is keyed by the binary's path, size and
/// modification time and by the boot, so a Chrome update or a reboot (after
/// which the machine may allow a sandbox) brings the attempt back.
pub(crate) fn no_sandbox_note(exe: &str) -> Option<std::path::PathBuf> {
    exe_note(exe, "no-sandbox", true)
}

/// A note about `exe` in the private session directory, named `what` and
/// keyed by the binary's path, size and modification time (and the boot,
/// when `per_boot`).
fn exe_note(exe: &str, what: &str, per_boot: bool) -> Option<std::path::PathBuf> {
    let meta = std::fs::metadata(exe).ok()?;
    let modified = meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_nanos();
    let path = std::fs::canonicalize(exe).unwrap_or_else(|_| exe.into());
    let boot = if per_boot {
        std::fs::read_to_string("/proc/sys/kernel/random/boot_id").unwrap_or_default()
    } else {
        String::new()
    };
    let key = format!("{}\n{}\n{modified}\n{}", path.display(), meta.len(), boot.trim());
    // FNV-1a: the same across builds, which std's hasher does not promise.
    let hash = key.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3));
    Some(crate::session::session_dir().ok()?.join(format!("{what}-{hash:016x}")))
}

/// Whether a launch failed because this machine can't give Chrome a
/// sandbox (no unprivileged user namespaces, a setuid helper that isn't
/// set up, an AppArmor policy that blocks the namespace).
pub(crate) fn sandbox_unavailable(error: &str) -> bool {
    [
        "No usable sandbox",
        "Failed to move to new namespace",
        "SUID sandbox helper binary",
        "setuid sandbox",
        "without --no-sandbox is not supported",
        "zygote_host_impl_linux",
        "unprivileged user namespaces",
        "suid_sandbox",
        "apparmor-userns",
    ]
    .iter()
    .any(|marker| error.contains(marker))
}

/// Common Chromium/Chrome/Edge install paths used when no override is given.
fn common_executables() -> Vec<String> {
    let mut paths = Vec::new();
    // Windows: Chrome first (what the tests and CI target), Edge (always
    // installed on Windows) as the fallback.
    let program_dirs: Vec<String> = ["ProgramFiles", "ProgramW6432", "ProgramFiles(x86)"]
        .iter()
        .filter_map(|var| std::env::var(var).ok())
        .collect();
    for p in &program_dirs {
        paths.push(format!("{p}\\Google\\Chrome\\Application\\chrome.exe"));
    }
    if let Ok(p) = std::env::var("LOCALAPPDATA") {
        paths.push(format!("{p}\\Google\\Chrome\\Application\\chrome.exe"));
    }
    for p in &program_dirs {
        paths.push(format!("{p}\\Microsoft\\Edge\\Application\\msedge.exe"));
    }
    paths.push("/usr/bin/google-chrome".into());
    paths.push("/usr/bin/google-chrome-stable".into());
    paths.push("/usr/bin/chromium".into());
    paths.push("/usr/bin/chromium-browser".into());
    paths.push("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome".into());
    paths.push("/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge".into());
    paths
}

/// Resolve which executable to launch, honoring (in order) an explicit CLI
/// override, `$NAVIGERA_CHROMIUM` / `$CHROME_BIN`, then for a headless
/// launch a chrome-headless-shell `navigera install-browser` put in place
/// (installed for this, and it starts 2-3x faster than full Chrome), the
/// common install paths, and a Chrome `install-browser` put in place.
pub fn resolve_executable(cli_override: Option<&str>) -> Option<String> {
    resolve_executable_for(cli_override, true)
}

/// [`resolve_executable`] for a headed or headless launch.
pub fn resolve_executable_for(cli_override: Option<&str>, headless: bool) -> Option<String> {
    if let Some(path) = cli_override {
        if !path.trim().is_empty() {
            return Some(path.to_string());
        }
    }
    for var in ["NAVIGERA_CHROMIUM", "CHROME_BIN"] {
        if let Ok(path) = std::env::var(var) {
            if !path.trim().is_empty() {
                return Some(path);
            }
        }
    }
    let shell = headless.then(|| crate::install::installed("chrome-headless-shell").into_iter().next()).flatten();
    shell
        .or_else(|| common_executables().into_iter().find(|p| Path::new(p).exists()))
        .or_else(|| crate::install::installed("chrome").into_iter().next())
}

/// The host and port of a DevTools HTTP server behind a `ws://` endpoint
/// (`ws://127.0.0.1:9222/devtools/browser/<id>`); none for a pipe, a
/// shared browser's socket or a `wss://` one.
fn devtools_http(ws: &str) -> Option<(String, u16)> {
    let rest = ws.strip_prefix("ws://")?;
    let hostport = rest.split_once('/').map_or(rest, |(hp, _)| hp);
    let (host, port) = hostport.rsplit_once(':')?;
    Some((host.trim_start_matches('[').trim_end_matches(']').to_string(), port.parse().ok()?))
}

/// A browser's protocol, from its DevTools HTTP server (`/json/protocol`).
fn read_protocol(host: &str, port: u16) -> Result<serde_json::Value> {
    let body = cdp::transport::http_get_body(host, port, "/json/protocol")
        .with_context(|| format!("reading /json/protocol from {host}:{port}"))?;
    let protocol: serde_json::Value =
        serde_json::from_str(&body).context("the browser's /json/protocol is not JSON")?;
    if !protocol["domains"].is_array() {
        bail!("the browser's /json/protocol lists no domains");
    }
    Ok(protocol)
}

/// A browser that is its own CDP server, started as `<binary> serve` rather
/// than with Chromium's flags: `--engine lightpanda`, `obscura` or `moli`.
/// navigera starts it on a free port, reads `/json/version` and drives it
/// over CDP like Chrome; what each engine lacks is told apart below, not
/// assumed from Lightpanda.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CdpServer {
    Lightpanda,
    Obscura,
    Moli,
}

impl CdpServer {
    /// The server `--engine` names, if it names one.
    pub fn from_engine(engine: &str) -> Option<Self> {
        match engine.trim().to_ascii_lowercase().as_str() {
            "lightpanda" | "panda" => Some(Self::Lightpanda),
            "obscura" => Some(Self::Obscura),
            "moli" => Some(Self::Moli),
            _ => None,
        }
    }

    /// The engine's name, as `status` and a session's engine check say it,
    /// and its binary's name on `PATH`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Lightpanda => "lightpanda",
            Self::Obscura => "obscura",
            Self::Moli => "moli",
        }
    }

    /// The variable that names the binary.
    pub fn bin_var(self) -> &'static str {
        match self {
            Self::Lightpanda => "LIGHTPANDA_BIN",
            Self::Obscura => "OBSCURA_BIN",
            Self::Moli => "MOLI_BIN",
        }
    }

    /// One context and one tab per process, no layout and no DOM snapshot:
    /// Lightpanda. Obscura and Moli open tabs and contexts, lay pages out
    /// and answer `DOMSnapshot`, so they take Chrome's paths.
    pub fn single_target(self) -> bool {
        matches!(self, Self::Lightpanda)
    }
}

/// True when `--engine` selects the Lightpanda CDP server instead of Chromium.
pub fn is_lightpanda(engine: &str) -> bool {
    CdpServer::from_engine(engine) == Some(CdpServer::Lightpanda)
}

/// True when `--engine` selects a browser that is its own CDP server
/// (Lightpanda, Obscura, Moli) rather than Chrome.
pub fn is_cdp_server(engine: &str) -> bool {
    CdpServer::from_engine(engine).is_some()
}

/// Resolve the binary of a CDP server engine for its `serve` launch.
///
/// Order: explicit `--chromium <path>` (kept as the generic binary override),
/// the engine's variable (`$LIGHTPANDA_BIN`, `$OBSCURA_BIN`, `$MOLI_BIN`),
/// then the engine's name on `PATH`.
fn resolve_server_bin(server: CdpServer, cli_override: Option<&str>) -> Result<String> {
    let (name, var) = (server.name(), server.bin_var());
    if let Some(path) = cli_override {
        if !path.trim().is_empty() {
            // `--chromium` doubles as the engine's override, so a Chromium
            // path that leaked in from $CHROME_BIN-style defaults would be
            // launched as `chrome serve --port …` and then time out waiting
            // for a /json/version that never comes. Fail fast instead.
            let file =
                Path::new(path).file_name().map(|f| f.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
            if ["chrome", "chromium", "msedge", "edge", "brave"].iter().any(|b| file.contains(b)) {
                bail!("--engine {name} was given a Chromium binary ({path}); pass the {name} binary via --chromium or ${var}");
            }
            return Ok(path.to_string());
        }
    }
    if let Ok(path) = std::env::var(var) {
        if !path.trim().is_empty() {
            return Ok(path);
        }
    }
    if let Some(path) = on_path(name) {
        return Ok(path);
    }
    bail!("{name} binary not found — install it or set --chromium <path> / ${var}")
}

/// `name` on `PATH` (no external `which` dependency).
fn on_path(name: &str) -> Option<String> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let file = if cfg!(windows) { format!("{name}.exe") } else { name.to_string() };
    std::env::split_paths(&path)
        .map(|dir| dir.join(&file))
        .find(|candidate| candidate.is_file())
        .map(|candidate| candidate.to_string_lossy().into_owned())
}

/// A browser navigera connects to instead of launching its own.
#[derive(Debug, Clone)]
pub enum AttachTarget {
    /// `--attach <chrome|beta|…|user-data-dir|ws://…|http://…|port>`.
    Running(String),
    /// `--profile <name|dir>`: the persistent navigera browser on that
    /// profile, started when it isn't running.
    Profile {
        name: String,
        executable: Option<String>,
        headless: bool,
        /// `--from`: seed the profile from this browser first (a copy).
        from: Option<String>,
        /// `--from-profile`: which of its profiles.
        from_profile: Option<String>,
    },
}

/// Launch Chrome (no page yet): the executable resolved, the launch flags
/// (natural mode's too), and a fallback to `--no-sandbox` where the sandbox
/// cannot start. Shared by a session's own browser and the shared-browser
/// host. `listed`: for sessions with a list ([`LISTED_FLAGS`]).
fn launch_chrome(
    handle: &tokio::runtime::Handle,
    headless: bool,
    listed: bool,
    executable: Option<&str>,
    transport: &str,
    pipe_codec: Codec,
) -> Result<(Browser, String)> {
    // Natural mode wants the full Chrome even headless:
    // chrome-headless-shell is a different program with tells of its
    // own.
    let Some(exe) = resolve_executable_for(executable, headless && !natural()) else {
        bail!(
            "no Chrome/Chromium/Edge found — run `navigera install-browser` (Google's chrome-headless-shell, into navigera's cache), install Chrome, or pass a browser with --chromium or $CHROME_BIN"
        );
    };
    crate::timing::log(&format!("[browser] executable {exe}"));
    let launch = |flags: Vec<String>| -> Result<Browser> {
        let browser = Browser::launch(
            handle,
            &LaunchOptions {
                exe: exe.clone(),
                headless,
                chrome_flags: flags.into_iter().map(crate::proxy::without_login).collect(),
                debugging_port: None,
                pipe: transport == "pipe",
                pipe_codec,
            },
        )?;
        // A browser that cannot start its sandbox dies before the
        // first target: probe it here so the fallback below sees it.
        if let Err(e) = browser.tab_targets() {
            let report = browser.death_report();
            // Reaped and its profile deleted before any retry, so a
            // fallback launch leaves no zombie or directory behind.
            browser.close();
            anyhow::bail!("{e:#} ({report})");
        }
        Ok(browser)
    };
    let mut flags = launch_flags(headless, listed);
    if natural() {
        flags.extend(natural_flags(&exe, headless)?);
    }
    let note = no_sandbox_note(&exe);
    if !flags.iter().any(|f| f == NO_SANDBOX) && note.as_ref().is_some_and(|n| n.exists()) {
        eprintln!("{NO_SANDBOX_WARNING}");
        flags.push(NO_SANDBOX.into());
    }
    let started = std::time::Instant::now();
    let browser = match launch(flags.clone()) {
        Ok(browser) => browser,
        Err(e) if !flags.iter().any(|f| f == NO_SANDBOX) && sandbox_unavailable(&format!("{e:#}")) => {
            // How long the browser took to refuse: Edge on GitHub's Ubuntu
            // runners takes seconds to reach the sandbox check that aborts it.
            crate::timing::log(&format!(
                "[browser] the launch with a sandbox failed after {:.1} s; again with {NO_SANDBOX}",
                started.elapsed().as_secs_f64()
            ));
            eprintln!("{NO_SANDBOX_WARNING}");
            if let Some(note) = &note {
                // The session directory is ours alone (0700, checked),
                // so nothing else can have planted a link here.
                let _ = std::fs::write(note, format!("{exe}\n"));
            }
            flags.push(NO_SANDBOX.into());
            launch(flags)?
        }
        Err(e) => return Err(e),
    };
    crate::timing::log(&format!(
        "[browser] engine=chrome launched {} via {exe} (headless={headless}) in {:.1} s",
        browser.ws_url(),
        started.elapsed().as_secs_f64()
    ));
    Ok((browser, exe))
}

/// The browser a shared-browser host keeps (see `crate::shared`): Chrome
/// launched as a session's own would be, with no page, on the default
/// transport (the private pipe on Linux/macOS).
pub fn launch_host(
    headless: bool,
    listed: bool,
    executable: Option<&str>,
) -> Result<(tokio::runtime::Runtime, Browser)> {
    let runtime = engine_runtime()?;
    let (browser, _) = launch_chrome(runtime.handle(), headless, listed, executable, DEFAULT_TRANSPORT, pipe_codec())?;
    Ok((runtime, browser))
}

/// How a strict list is held to in a Chrome of navigera's own, and the way
/// out through navigera ([`crate::relay`]) for a session that needs one.
fn hold(
    list: Option<&DomainPolicy>,
    runtime: &tokio::runtime::Handle,
) -> Result<(Hold, Option<std::sync::Arc<Relay>>)> {
    let flags = chrome_flags();
    let (proxies, hold) = match list {
        None => (crate::proxy::with_a_login(&flags), Hold::Network),
        Some(_) => match crate::proxy::of_browser(&flags, list) {
            Way::Straight => (None, Hold::Network),
            Way::Through(proxies) => (Some(proxies), Hold::Network),
            Way::Unknown(why) => (None, Hold::Requests(why)),
        },
    };
    let relay = proxies.map(|proxies| Relay::open(runtime, list, proxies)).transpose()?;
    Ok((hold, relay.map(std::sync::Arc::new)))
}

/// The network settings that a session's browser context is made with, if
/// it needs any: closed to `list`, or a way out of its own.
fn context_params(list: Option<&DomainPolicy>, relay: Option<&Relay>) -> Option<serde_json::Value> {
    relay.map(Relay::context_params).or_else(|| list.map(DomainPolicy::closed_context))
}

/// How it is held to in any other browser, whose network settings are not
/// navigera's to make: `whose` is the user's, a profile, an app, an engine.
fn hold_requests(whose: &str) -> Hold {
    Hold::Requests(format!("the network of {whose} can't be limited"))
}

/// The form of CDP messages on a browser's pipe: Chrome's CBOR, which a
/// browser writes several times faster than JSON text (a 60,000-element
/// page's DOM snapshot: ~30 ms of the browser's time against ~270), unless
/// `NAVIGERA_CDP_CBOR=0` asks for JSON, to compare against.
pub(crate) fn pipe_codec() -> Codec {
    if std::env::var("NAVIGERA_CDP_CBOR").is_ok_and(|v| v.trim() == "0") {
        Codec::Json
    } else {
        Codec::Cbor
    }
}

/// CDP transport when none is asked for. The pipe (fds 3/4) is Unix-only
/// here; Windows uses a DevTools WebSocket on a random localhost port, and
/// a kill-on-close job object stands in for the pipe's "Chrome exits with
/// its driver" guarantee (see `cdp::procjob`).
pub const DEFAULT_TRANSPORT: &str = if cfg!(unix) { "pipe" } else { "ws" };

/// How long a tab may take to say what it shows the user (see
/// `cdp::Browser::tab_views`): a frozen background tab never answers.
const TAB_VIEW_WAIT: Duration = Duration::from_millis(1000);

/// How long a click on a link/submit button or an Enter key waits for the
/// navigation it probably triggers to be requested (it can trail the input
/// event's CDP reply by a task or two). Ends early once it arrives.
const NAV_GRACE: Duration = Duration::from_millis(150);

/// How long `quit --close-browser` waits for a `--profile` browser to let
/// go of its profile: as long as `start` waits for one to come up.
const CLOSE_WAIT: Duration = Duration::from_secs(30);

/// A `--profile` browser on its way out: what of it was still there at the
/// last look, and when each part went (since it was asked to close).
struct Closing {
    /// The browser's process, where it is known.
    pid: Option<u32>,
    runs: Option<Duration>,
    /// Its DevTools port.
    answers: Option<Duration>,
    /// Its lock on the profile, see [`profile_held`].
    holds: Option<Duration>,
}

impl Closing {
    fn of(pid: Option<u32>) -> Self {
        let gone = pid.is_none().then_some(Duration::ZERO);
        Closing { pid, runs: gone, answers: None, holds: None }
    }

    /// Look again, `after` it was asked: true once nothing is left. A lock
    /// that Chrome left behind on Linux or macOS (it crashed on its way out)
    /// holds nothing once its process has ended; on Windows the file is
    /// there as long as something has it open.
    fn look(&mut self, after: Duration, runs: bool, answers: bool, lock: bool) -> bool {
        let holds = lock && (cfg!(windows) || self.pid.is_none() || runs);
        for (part, there) in [(&mut self.runs, runs), (&mut self.answers, answers), (&mut self.holds, holds)] {
            *part = if there { None } else { part.or(Some(after)) };
        }
        self.runs.is_some() && self.answers.is_some() && self.holds.is_some()
    }

    /// What is left, for the answer.
    fn left(&self) -> String {
        let mut left = Vec::new();
        match (self.pid, self.runs) {
            (Some(pid), None) => left.push(format!("its process {pid} still runs")),
            (Some(pid), Some(_)) => left.push(format!("its process {pid} has ended")),
            (None, _) => {}
        }
        if self.answers.is_none() {
            left.push("its DevTools port still answers".into());
        }
        if self.holds.is_none() {
            let lock = if cfg!(windows) { "lockfile" } else { "SingletonLock" };
            left.push(match self.pid.zip(self.runs) {
                Some(_) => format!("but another program has the profile's {lock} open (a virus scanner?)"),
                None => format!("the profile's {lock} is still there"),
            });
        }
        left.join(", ")
    }

    /// When each part went, for the session's log.
    fn times(&self) -> String {
        let at = |what: &str, t: Option<Duration>| match t {
            Some(t) => format!("{what} gone after {} ms", t.as_millis()),
            None => format!("{what} still there"),
        };
        let pid = self.pid.map_or("process unknown".into(), |pid| at(&format!("process {pid}"), self.runs));
        format!("{pid}, {}, {}", at("DevTools port", self.answers), at("lock", self.holds))
    }
}

/// True while a Chrome-family browser holds the user data directory `dir`:
/// its process singleton is there. On Linux and macOS that is the
/// `SingletonLock` symlink; on Windows the `lockfile` the browser process
/// opens with FILE_FLAG_DELETE_ON_CLOSE and holds until it ends
/// (`process_singleton_win.cc`). The DevTools port closes early in a
/// shutdown, before the profile is written down; on Windows the browser
/// process (where navigera runs the network service) also keeps its cookie
/// store locked until then, so a `--from` that copies the profile while the
/// lock is held fails with "in use", or copies it half written.
pub(crate) fn profile_held(dir: &std::path::Path) -> bool {
    let name = if cfg!(windows) { "lockfile" } else { "SingletonLock" };
    std::fs::symlink_metadata(dir.join(name)).is_ok()
}

/// The pid of the browser holding the user data directory `dir`, on Linux
/// and macOS: `SingletonLock` points at `<host>-<pid>`. Chrome removes it
/// before it writes the profile down at its exit (a copy right after it
/// went had no cookies: ci 45770033413), so a close is waited out by the
/// process. None on Windows, where the `lockfile` lasts as long as the
/// process does.
pub(crate) fn profile_browser_pid(dir: &std::path::Path) -> Option<u32> {
    if cfg!(windows) {
        return None;
    }
    let target = std::fs::read_link(dir.join("SingletonLock")).ok()?;
    target.to_str()?.rsplit_once('-')?.1.parse().ok()
}

/// A session's `clock`: the settings a new document starts it from, and
/// per tab (target id) the identifier of the script that does.
#[derive(Debug, Default, Clone)]
struct Clock {
    cfg: Option<serde_json::Value>,
    ids: std::collections::HashMap<String, String>,
}

/// A state read written without waiting (see
/// [`BrowserSession::post_url_title_and`]), and the tab it went to.
pub struct PostedRead {
    posted: cdp::client::Posted,
    target: String,
}

/// The site a page is on and its localStorage, as a storage state has them.
const STORAGE_HERE: &str = "() => { try { return { origin: location.origin, \
     localStorage: Object.entries(localStorage).map(([name, value]) => ({ name, value })) }; } \
     catch (e) { return null; } }";

/// What [`BrowserSession::storage_read_within`] found.
pub struct StorageRead {
    /// `{cookies, origins}`, as [`BrowserSession::storage_state`] gives it.
    pub state: serde_json::Value,
    /// Every origin a tab was read on, those with nothing stored included.
    pub read: Vec<String>,
    /// The tabs that did not answer in time or failed, each with why.
    pub unread: Vec<String>,
}

/// One browser + tab list, driven by the from-scratch CDP engine.
pub struct BrowserSession {
    browser: std::sync::Arc<Browser>,
    pages: Vec<Page>,
    active: usize,
    /// Executable that was launched (browser binary or `lightpanda`); kept so
    /// [`BrowserSession::close`] can run engine-specific cleanup.
    exe: String,
    /// True when the underlying engine is Lightpanda (one tab; popups are
    /// followed in place).
    lightpanda: bool,
    /// The engine's name as `status` says it: `chrome`, or the CDP server
    /// (`lightpanda`, `obscura`, `moli`).
    engine: &'static str,
    timeout_ms: f64,
    /// (tab target, navigation generation) whose load we stopped waiting
    /// for after a full navigation timeout (a page that streams forever,
    /// a hung server). Later ops don't wait on it again.
    abandoned: std::sync::Mutex<Option<(String, u64)>>,
    /// This session's network-quiet window for snapshots (`set
    /// network-quiet <ms>`); the default is [`DEFAULT_NETWORK_QUIET_MS`].
    network_quiet_ms: std::sync::Mutex<u64>,
    /// Connected to a browser navigera doesn't own (`--attach`,
    /// `--profile`): closing only disconnects.
    attached: bool,
    /// The target id of the session's only tab, once that tab was closed
    /// (by the page, or by the user in an attached browser). The tab stays
    /// in `pages`, since every op acts on one, until `tab-new` or `reset`
    /// replaces it.
    closed: Option<String>,
    /// The user data directory of a `--profile` browser, and the browser
    /// binary that runs it.
    profile_dir: Option<std::path::PathBuf>,
    profile_exe: Option<String>,
    /// Where this session's downloads go (`downloads --dir`), when not
    /// the process's download directory; kept across `reset`.
    downloads_dir: Option<std::path::PathBuf>,
    /// `set …` overrides (keyed by what they set): applied to every open
    /// tab and replayed on tabs opened later.
    overrides: std::collections::BTreeMap<&'static str, Vec<(&'static str, serde_json::Value)>>,
    /// The permissions `set geo` granted ([`Self::grant`]): granted again in
    /// the context `reset` makes, taken back by `set geo off`.
    granted: std::collections::BTreeSet<&'static str>,
    /// The `ua` override is a device's (`set device`), which a device
    /// without a user agent or `set device off` takes back
    /// ([`crate::emulate::device_ua_step`]); one from `set ua` stays.
    ua_by_device: bool,
    /// `passkey on`: the virtual authenticator every tab gets.
    passkeys: crate::passkey::Passkeys,
    /// The browser answered -32601 to `Network.emulateNetworkConditionsByRule`
    /// (Chromium before it had the call): the older call is used from then on.
    no_rule_call: std::sync::atomic::AtomicBool,
    /// `init-script` sources, run before the page's own scripts in every
    /// document of every tab; and per tab (target id) the identifiers to
    /// remove them by.
    init_scripts: Vec<String>,
    init_ids: std::collections::HashMap<String, Vec<String>>,
    /// The `clock` (see [`crate::clock`]), if installed: the script that
    /// starts it in a new document, and per tab the identifier to remove it by.
    clock: Clock,
    /// `screencast start`'s recording, following the active tab.
    screencast: std::sync::Mutex<Option<crate::screencast::Recording>>,
    /// The agent has steered the session since it started: an action, a
    /// navigation or a tab command (see [`BrowserSession::mark_steered`]).
    steered: std::sync::atomic::AtomicBool,
    /// Tabs of the session that are the user's, not navigera's: in a
    /// browser it attached to, a tab the agent was handed (`tab-select
    /// current`, a tab's own endpoint) and the popups those open. `quit`,
    /// `reset` and an idle shutdown leave them open.
    user_tabs: std::collections::HashSet<String>,
    /// `quit --keep-tabs`: navigera's own tabs stay open too.
    keep_tabs: std::sync::atomic::AtomicBool,
    /// `quit --keep-tabs` asked for it (`keep_tabs` also marks that
    /// navigera's tabs were already closed).
    keep_asked: std::sync::atomic::AtomicBool,
    /// The own tabs last written for other navigera sessions in the same
    /// browser (see [`BrowserSession::publish_own_tabs`]).
    published: std::sync::Mutex<Vec<String>>,
    /// The browser context `reset` made (its tabs are the session's).
    context: Option<String>,
    /// How far this session's list reaches (`--allow-domains`), if it has
    /// one: its contexts are closed to the list, or only its requests are
    /// checked.
    hold: Hold,
    /// The way out through navigera, where the session needs one.
    relay: Option<std::sync::Arc<Relay>>,
    /// False for a session `fork` made: closing it closes its context, not
    /// the browser.
    owner: bool,
    /// In its own context on the browser a shared-browser host keeps (see
    /// `crate::shared`): closing it closes its context.
    shared: bool,
    /// Owns the tokio runtime; declared LAST so it drops last, after the
    /// browser/client/pages that use it.
    _runtime: std::sync::Arc<tokio::runtime::Runtime>,
}

/// The snapshot network-quiet window (ms) before `set network-quiet`
/// changes it: long enough for a list that arrives in chained fetches
/// (a second fetch starting up to ~400 ms after the first lands) to
/// finish, short enough to cost nothing on a page that is already quiet.
/// A 250 ms window reads such a list early (measured: a 300–400 ms gap
/// returns only the first half), so it is opt-in per session, not the
/// default.
const DEFAULT_NETWORK_QUIET_MS: u64 = 500;

/// The shared browser a session was joining died meanwhile (see
/// [`BrowserSession::launch_shared`]).
fn died_while_joining(e: &anyhow::Error) -> bool {
    e.chain().any(|c| c.downcast_ref::<crate::cdp::NeverReached>().is_some())
        || format!("{e:#}").contains(crate::cdp::CONNECTION_CLOSED)
}

impl BrowserSession {
    /// Launch a headless CDP browser ready for navigation.
    ///
    /// `engine` is `chrome` (Chromium/Chrome/Edge) or `lightpanda` (a
    /// Lightpanda CDP server, started directly as `lightpanda serve`).
    pub fn launch(engine: &str, headless: bool, executable: Option<&str>, nav_timeout_ms: f64) -> Result<Self> {
        Self::launch_with(engine, headless, executable, nav_timeout_ms, None, None)
    }

    /// [`BrowserSession::launch`] with an explicit CDP transport: `pipe`
    /// (default) or `ws` (a DevTools port, e.g. to attach Chrome DevTools).
    /// `only`: a strict list, which the session is closed to at the network
    /// from its first page on, where the browser can be ([`hold`]);
    /// [`BrowserSession::set_allow_domains`] adds the check of its requests.
    pub fn launch_with(
        engine: &str,
        headless: bool,
        executable: Option<&str>,
        nav_timeout_ms: f64,
        transport: Option<&str>,
        only: Option<&DomainPolicy>,
    ) -> Result<Self> {
        let transport = transport
            .map(str::to_string)
            .or_else(|| std::env::var("NAVIGERA_CDP_TRANSPORT").ok())
            .unwrap_or_else(|| DEFAULT_TRANSPORT.into());
        if !matches!(transport.as_str(), "pipe" | "ws") {
            bail!("--transport takes pipe|ws, got {transport:?}");
        }
        if transport == "pipe" && !cfg!(unix) {
            bail!("--transport pipe needs Linux/macOS; Windows uses ws (the default there)");
        }
        let launch_started = std::time::Instant::now();
        let server = CdpServer::from_engine(engine);
        let lightpanda = server == Some(CdpServer::Lightpanda);
        let runtime = engine_runtime()?;
        let handle = runtime.handle().clone();

        let (browser, exe) = if let Some(server) = server {
            // A CDP server, not a Chromium executable: start `<bin> serve`
            // directly and connect to its CDP endpoint. No Chromium flags,
            // no shim, no X server involved.
            let bin = resolve_server_bin(server, executable)?;
            let browser = Browser::launch_server(&handle, server, &bin)?;
            crate::timing::log(&format!("[browser] engine={} launched {} via {bin}", server.name(), browser.ws_url()));
            (browser, bin)
        } else {
            let launched = launch_chrome(&handle, headless, only.is_some(), executable, &transport, pipe_codec())?;
            if headless {
                launched.0.nobody_there(cfg!(target_os = "macos"));
            }
            launched
        };
        crate::timing::record("browser_up", launch_started);
        let (hold, relay) = match server {
            None => hold(only, &handle)?,
            Some(_) => (hold_requests("this engine"), None),
        };
        let page_started = std::time::Instant::now();
        let (context, page) = if lightpanda {
            (None, browser.new_page_lightpanda(Some("about:blank"))?)
        } else {
            let first = || -> Result<(Option<String>, Page)> {
                let params = context_params(only.filter(|_| hold == Hold::Network), relay.as_deref());
                let context = params.map(|params| browser.create_context(params)).transpose()?;
                let page = browser.new_page_with(Some("about:blank"), false, context.as_deref())?;
                Ok((context, page))
            };
            // The first command is where a browser that died at startup
            // (missing libraries, bad flag) shows up: say why.
            first().map_err(|e| e.context(format!("death: {}", browser.death_report())))?
        };
        crate::timing::record("first_page", page_started);
        if !lightpanda {
            // Best effort: a browser without the call just doesn't report
            // downloads (`downloads` then says there are none).
            if let Ok(dir) = download_dir() {
                let _ = browser.enable_downloads_in(Some(&dir), context.as_deref());
            }
        }
        crate::timing::record("launch_total", launch_started);
        Ok(Self {
            browser: std::sync::Arc::new(browser),
            pages: vec![page],
            active: 0,
            exe,
            lightpanda,
            engine: server.map_or("chrome", CdpServer::name),
            timeout_ms: nav_timeout_ms,
            abandoned: std::sync::Mutex::new(None),
            network_quiet_ms: std::sync::Mutex::new(DEFAULT_NETWORK_QUIET_MS),
            context,
            hold,
            relay,
            owner: true,
            shared: false,
            attached: false,
            closed: None,
            profile_dir: None,
            profile_exe: None,
            downloads_dir: None,
            overrides: Default::default(),
            granted: Default::default(),
            ua_by_device: false,
            passkeys: Default::default(),
            no_rule_call: Default::default(),
            init_scripts: Vec::new(),
            init_ids: Default::default(),
            clock: Default::default(),
            screencast: Default::default(),
            steered: Default::default(),
            user_tabs: Default::default(),
            keep_tabs: Default::default(),
            keep_asked: Default::default(),
            published: Default::default(),
            _runtime: std::sync::Arc::new(runtime),
        })
    }

    /// A session in a browser context of its own on the shared browser for
    /// this executable and mode (see `crate::shared`), started if none
    /// runs: tabs, cookies, storage, cache, downloads, permissions are the
    /// session's own. Closing it closes its context; the browser stays for
    /// the other sessions. `only` as in [`BrowserSession::launch_with`]:
    /// sessions with a list share a browser of theirs, each closed to its
    /// own list.
    pub fn launch_shared(
        headless: bool,
        executable: Option<&str>,
        nav_timeout_ms: f64,
        only: Option<&DomainPolicy>,
    ) -> Result<Self> {
        // A host whose browser has just died refuses the join (never
        // reached), or ends the connection in the middle of it, and takes
        // its files away: the next try starts a new host. Nothing of the
        // session is lost by another try, for it has only begun.
        let until = Instant::now() + Duration::from_secs(5);
        loop {
            match Self::launch_shared_once(headless, executable, nav_timeout_ms, only) {
                Err(e) if Instant::now() < until && died_while_joining(&e) => {
                    crate::timing::log(&format!("[browser] the shared browser died while joining it: {e:#}; again"));
                    std::thread::sleep(Duration::from_millis(50));
                }
                done => return done,
            }
        }
    }

    fn launch_shared_once(
        headless: bool,
        executable: Option<&str>,
        nav_timeout_ms: f64,
        only: Option<&DomainPolicy>,
    ) -> Result<Self> {
        let started = std::time::Instant::now();
        let Some(exe) = resolve_executable_for(executable, headless && !natural()) else {
            bail!(
                "no Chrome/Chromium/Edge found — run `navigera install-browser` (Google's chrome-headless-shell, into navigera's cache), install Chrome, or pass a browser with --chromium or $CHROME_BIN"
            );
        };
        // The session's log names its browser, as a launch's does.
        crate::timing::log(&format!("[browser] executable {exe} (shared browser)"));
        let spec = crate::shared::Spec { exe: exe.clone(), headless, natural: natural(), listed: only.is_some() };
        let runtime = engine_runtime()?;
        let handle = runtime.handle().clone();
        let (stream, lease, socket) = crate::shared::connect(&spec)?;
        crate::timing::record("shared_connect", started);
        let client = crate::shared::client(stream, &handle)?;
        let browser = Browser::on_host(&handle, client, format!("shared browser {}", socket.display()));
        let _ = browser.shared().engine.set(crate::cdp::chromium_name(&exe));
        // Other sessions' tabs are in this browser too: popups and closed
        // tabs count only when they are this session's (as for a fork).
        browser.shared().forked.store(true, std::sync::atomic::Ordering::Relaxed);
        if headless {
            browser.nobody_there(cfg!(target_os = "macos"));
        }
        let (hold, relay) = hold(only, &handle)?;
        let params = context_params(only.filter(|_| hold == Hold::Network), relay.as_deref());
        let context = browser
            .create_context(params.unwrap_or_else(|| serde_json::json!({})))
            .context("a browser context on the shared browser")?;
        if let Ok(dir) = download_dir() {
            let _ = browser.enable_downloads_in(Some(&dir), Some(&context));
        }
        let page = browser.new_page_with(Some("about:blank"), false, Some(&context))?;
        // The context exists: the host may count this session now.
        drop(lease);
        crate::timing::record("launch_total", started);
        Ok(Self {
            browser: std::sync::Arc::new(browser),
            pages: vec![page],
            active: 0,
            exe,
            lightpanda: false,
            engine: "chrome",
            timeout_ms: nav_timeout_ms,
            abandoned: std::sync::Mutex::new(None),
            network_quiet_ms: std::sync::Mutex::new(DEFAULT_NETWORK_QUIET_MS),
            context: Some(context),
            hold,
            relay,
            owner: false,
            shared: true,
            attached: false,
            closed: None,
            profile_dir: None,
            profile_exe: None,
            downloads_dir: None,
            overrides: Default::default(),
            granted: Default::default(),
            ua_by_device: false,
            passkeys: Default::default(),
            no_rule_call: Default::default(),
            init_scripts: Vec::new(),
            init_ids: Default::default(),
            clock: Default::default(),
            screencast: Default::default(),
            steered: Default::default(),
            user_tabs: Default::default(),
            keep_tabs: Default::default(),
            keep_asked: Default::default(),
            published: Default::default(),
            _runtime: std::sync::Arc::new(runtime),
        })
    }

    /// On the shared browser (see [`BrowserSession::launch_shared`])?
    pub fn is_shared(&self) -> bool {
        self.shared
    }

    /// How many sessions the shared browser has (its browser contexts).
    pub fn shared_sessions(&self) -> Option<usize> {
        self.shared.then(|| self.browser.context_count().ok()).flatten()
    }

    /// `quit --close-browser` on a shared browser: it closes once this
    /// session is gone, unless other sessions use it. Returns how many do.
    pub fn close_shared_if_unused(&self) -> Result<usize> {
        self.browser.close_host_if_unused()
    }

    /// Has the connection to the browser ended?
    pub fn browser_gone(&self) -> bool {
        self.browser.is_closed()
    }

    /// Requests this session issued whose effect on the browser cannot be
    /// certified absent: an op with none new across it changed nothing.
    pub fn effects_uncertain(&self) -> u64 {
        self.browser.effects_uncertain()
    }

    /// Work in a browser that is already running (`--attach`) or in the
    /// persistent `--profile` browser (started first if needed). The agent
    /// gets a window of its own; closing the session only disconnects —
    /// the browser, its profile and every window stay open.
    pub fn attach(target: &AttachTarget, nav_timeout_ms: f64) -> Result<Self> {
        Self::attach_in(target, nav_timeout_ms, false)
    }

    /// [`BrowserSession::attach`]; with `in_current_tab` (`start --attach
    /// --tab current`), in the tab the user is on instead of a window of the
    /// agent's own: the session starts there, and `quit` leaves it open.
    pub fn attach_in(target: &AttachTarget, nav_timeout_ms: f64, in_current_tab: bool) -> Result<Self> {
        let started = std::time::Instant::now();
        let runtime = engine_runtime()?;
        let handle = runtime.handle().clone();
        let profile_dir = match target {
            AttachTarget::Profile { name, .. } => Some(cdp::attach::profile_dir(name)?),
            AttachTarget::Running(_) => None,
        };
        let mut profile_exe = None;
        // A tab's own endpoint: work in that tab, not a new one.
        let adopt = match target {
            AttachTarget::Running(spec) => cdp::attach::page_endpoint(spec),
            AttachTarget::Profile { .. } => None,
        };
        let (ws_url, what) = match target {
            AttachTarget::Running(spec) => match &adopt {
                Some((http, _)) => (cdp::attach::resolve(http)?, format!("attach {}", cdp::attach::shown(spec))),
                None if spec == cdp::attach::AUTO => {
                    let (url, which) = cdp::attach::discover().map_err(|e| anyhow::anyhow!("--attach: {e:#}"))?;
                    eprintln!("navigera: attaching to {which}");
                    (url, format!("attach {which}"))
                }
                None => (cdp::attach::resolve(spec)?, format!("attach {}", cdp::attach::shown(spec))),
            },
            AttachTarget::Profile { name, executable, headless, from, from_profile } => {
                let dir = cdp::attach::profile_dir(name)?;
                let Some(exe) = resolve_executable_for(executable.as_deref(), *headless && !natural()) else {
                    bail!("no Chrome/Chromium/Edge found for --profile — run `navigera install-browser chrome`, install Chrome, or pass --chromium <path> or $CHROME_BIN");
                };
                let mut what = format!("profile {}", dir.display());
                if let Some(from) = from {
                    let copied = cdp::import::import_profile(from, from_profile.as_deref(), &dir, name)?;
                    eprintln!("navigera: {copied}");
                    what = format!("{what}, {copied}");
                }
                let extra = if natural() { natural_flags(&exe, *headless)? } else { Vec::new() };
                let url = cdp::attach::ensure_profile_browser(&exe, &dir, *headless, &extra)?;
                profile_exe = Some(exe);
                (url, what)
            }
        };
        // Chrome asks the user to Allow a connection to their own profile:
        // give them time to click.
        let browser = Browser::connect(&handle, &ws_url, Duration::from_secs(120))?;
        if let Some(exe) = &profile_exe {
            let _ = browser.shared().engine.set(crate::cdp::chromium_name(exe));
        }
        crate::timing::log(&format!("[browser] {what}: connected to {ws_url}"));
        crate::timing::record("browser_up", started);
        // An Electron app started with a DevTools port: it has no browser
        // tabs to open, its windows are the tabs (those it opens later too),
        // and the session goes on in the one it shows.
        let agent = browser.user_agent().unwrap_or_default();
        let electron = matches!(target, AttachTarget::Running(_)) && adopt.is_none() && agent.contains("Electron/");
        if agent.contains("HeadlessChrome") || matches!(target, AttachTarget::Profile { headless: true, .. }) {
            browser.nobody_there(agent.contains("Macintosh"));
        }
        let (pages, active, handed) = if electron {
            let _ = browser.shared().engine.set("Electron");
            browser.shared().adopt_windows.store(true, std::sync::atomic::Ordering::Relaxed);
            let mut pages = Vec::new();
            for (id, url) in browser.tab_targets()? {
                if url.starts_with("devtools://") {
                    continue;
                }
                match browser.attach_page(&id, "") {
                    Ok(page) => pages.push(page),
                    Err(e) => eprintln!("[browser] could not adopt window {id}: {e:#}"),
                }
            }
            if pages.is_empty() {
                bail!("the Electron app at {ws_url} has no window open to work in");
            }
            // Each window says what it shows once its page has a context.
            let until = std::time::Instant::now() + Duration::from_secs(3);
            let check = Duration::from_millis(1000);
            let active = loop {
                if let Some(i) = best_window(&pages, &browser, check, true) {
                    break i;
                }
                if std::time::Instant::now() >= until {
                    break best_window(&pages, &browser, check, false).unwrap_or(0);
                }
                std::thread::sleep(Duration::from_millis(100));
            };
            // Only these windows' creation events: one created meanwhile is
            // still to be adopted.
            let adopted: Vec<String> = pages.iter().map(|p| p.target_id().to_string()).collect();
            browser.shared().opened.lock().unwrap().retain(|(id, _)| !adopted.contains(id));
            (pages, active, None)
        } else {
            // The tab the user is on, when the agent is to work there.
            let current = match (&adopt, in_current_tab) {
                (Some((_, id)), _) => Some(id.clone()),
                (None, true) => {
                    let ids: Vec<String> = browser.page_rows()?.into_iter().map(|(id, _, _)| id).collect();
                    let views = browser.tab_views(&ids, TAB_VIEW_WAIT);
                    let current = cdp::TabView::current(views.iter().map(|(id, v)| (id.clone(), v)));
                    if current.is_none() {
                        eprintln!("navigera: no tab of yours is open; the agent works in a window of its own");
                    }
                    current
                }
                (None, false) => None,
            };
            let page = match &current {
                Some(id) => browser.attach_page(id, "").with_context(|| format!("no tab {id} in that browser"))?,
                // Beside the user's windows, and behind them: the window
                // that has their keyboard keeps it (a `--profile` browser
                // is navigera's own, and comes to the front).
                None => browser.new_window(Some("about:blank"), profile_dir.is_none())?,
            };
            (vec![page], 0, current)
        };

        // A `--profile` browser is navigera's: its downloads go where ours
        // do. The user's own browser (`--attach`) keeps its own setting;
        // navigera only listens.
        let dir = if profile_dir.is_some() { download_dir().ok() } else { None };
        let _ = browser.enable_downloads(dir.as_deref());
        crate::timing::record("launch_total", started);
        Ok(Self {
            browser: std::sync::Arc::new(browser),
            pages,
            active,
            exe: what,
            lightpanda: false,
            engine: "chrome",
            timeout_ms: nav_timeout_ms,
            abandoned: std::sync::Mutex::new(None),
            network_quiet_ms: std::sync::Mutex::new(DEFAULT_NETWORK_QUIET_MS),
            context: None,
            hold: hold_requests(if profile_dir.is_some() { "a profile's browser" } else { "your own browser" }),
            relay: None,
            owner: true,
            shared: false,
            attached: true,
            closed: None,
            profile_dir,
            profile_exe,
            downloads_dir: None,
            overrides: Default::default(),
            granted: Default::default(),
            ua_by_device: false,
            passkeys: Default::default(),
            no_rule_call: Default::default(),
            init_scripts: Vec::new(),
            init_ids: Default::default(),
            clock: Default::default(),
            screencast: Default::default(),
            steered: Default::default(),
            user_tabs: handed.into_iter().collect(),
            keep_tabs: Default::default(),
            keep_asked: Default::default(),
            published: Default::default(),
            _runtime: std::sync::Arc::new(runtime),
        })
    }

    /// An Electron app (`start --electron <app>`): navigera launches it
    /// with a DevTools port, waits for its first window and adopts its
    /// windows as tabs (new ones too); closing the session ends the app.
    /// `app` is an app's directory or main script (run with the Electron in
    /// its `node_modules`) or an executable: Electron itself, or a packaged
    /// app. `args` follow on the app's command line.
    pub fn launch_electron(app: &str, args: &[String], nav_timeout_ms: f64) -> Result<Self> {
        let started = std::time::Instant::now();
        let runtime = engine_runtime()?;
        let handle = runtime.handle().clone();
        let (exe, args) = resolve_electron(app, args)?;
        let no_sandbox =
            no_sandbox_wanted(crate::proc::running_as_root(), std::env::var("NAVIGERA_NO_SANDBOX").ok().as_deref());
        let browser = match Browser::launch_electron(&handle, &exe, &args, no_sandbox) {
            Ok(browser) => browser,
            // As for Chrome: where this machine can't give the app a
            // sandbox (Ubuntu 24.04's AppArmor policy, a setuid helper
            // that isn't set up), run it without one and say so.
            Err(e) if !no_sandbox && sandbox_unavailable(&format!("{e:#}")) => {
                eprintln!("{NO_SANDBOX_WARNING}");
                Browser::launch_electron(&handle, &exe, &args, true)?
            }
            Err(e) => return Err(e),
        };
        crate::timing::log(&format!("[browser] electron {exe} {args:?}"));
        eprintln!("navigera: Electron app {exe} {}", args.join(" "));
        crate::timing::record("browser_up", started);
        // The app opens its first window when it is ready, not at launch.
        let wait = Duration::from_millis(nav_timeout_ms.max(1000.0) as u64);
        let deadline = std::time::Instant::now() + wait;
        // Its windows, as they open: the session starts on one the app shows
        // (an app can open hidden helper windows, a dropdown or a tray menu,
        // first), waiting for one while only hidden ones are open.
        let check = Duration::from_millis(2000);
        let mut pages: Vec<crate::cdp::Page> = Vec::new();
        let mut tried = std::collections::HashSet::new();
        // An app opens its windows one after another: the choice waits until
        // no new one has come for a moment and each can say what it shows.
        let mut last_new = std::time::Instant::now();
        let active = loop {
            for (id, url) in browser.tab_targets().unwrap_or_default() {
                if url.starts_with("devtools://") || !tried.insert(id.clone()) {
                    continue;
                }
                last_new = std::time::Instant::now();
                match browser.attach_page(&id, "") {
                    Ok(page) => pages.push(page),
                    Err(e) => eprintln!("[browser] could not adopt window {id}: {e:#}"),
                }
            }
            let settled = last_new.elapsed() >= Duration::from_millis(250);
            if settled {
                if let Some(i) = best_window(&pages, &browser, check, true) {
                    break i;
                }
            }
            // Past the deadline, any shown window will do.
            if std::time::Instant::now() >= deadline {
                if let Some(i) = best_window(&pages, &browser, check, false) {
                    break i;
                }
            }
            if browser.is_closed() || std::time::Instant::now() >= deadline {
                if !pages.is_empty() {
                    break 0;
                }
                if browser.is_closed() {
                    bail!(
                        "the Electron app exited before it opened a window{}",
                        crate::cdp::electron_exit_note(browser.exit_status_within(Duration::from_secs(1)))
                    );
                }
                bail!("the Electron app opened no window within {} ms", wait.as_millis());
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        // Adopted now: the creation events of these windows are not new tabs.
        // Only theirs: a target created while the window was chosen (a
        // `<webview>` loading in a second window) is still to be adopted.
        browser.shared().opened.lock().unwrap().retain(|(id, _)| !tried.contains(id));
        // Ready when that window has loaded and shows something: an app
        // that boots its UI after the window opens is read past its empty
        // shell (bounded by the navigation timeout; `ax` says if it isn't).
        let ready_by = std::time::Instant::now() + wait.saturating_sub(started.elapsed());
        while !pages[active].shows_content(check) && std::time::Instant::now() < ready_by && !browser.is_closed() {
            std::thread::sleep(Duration::from_millis(100));
        }
        crate::timing::record("launch_total", started);
        Ok(Self {
            browser: std::sync::Arc::new(browser),
            pages,
            active,
            exe,
            lightpanda: false,
            engine: "chrome",
            timeout_ms: nav_timeout_ms,
            abandoned: std::sync::Mutex::new(None),
            network_quiet_ms: std::sync::Mutex::new(DEFAULT_NETWORK_QUIET_MS),
            context: None,
            hold: hold_requests("an Electron app"),
            relay: None,
            owner: true,
            shared: false,
            attached: false,
            closed: None,
            profile_dir: None,
            profile_exe: None,
            downloads_dir: None,
            overrides: Default::default(),
            granted: Default::default(),
            ua_by_device: false,
            passkeys: Default::default(),
            no_rule_call: Default::default(),
            init_scripts: Vec::new(),
            init_ids: Default::default(),
            clock: Default::default(),
            screencast: Default::default(),
            steered: Default::default(),
            user_tabs: Default::default(),
            keep_tabs: Default::default(),
            keep_asked: Default::default(),
            published: Default::default(),
            _runtime: std::sync::Arc::new(runtime),
        })
    }

    /// True when connected to a browser navigera doesn't own.
    pub fn is_attached(&self) -> bool {
        self.attached
    }

    /// Ask the browser itself to shut down (`quit --close-browser` on an
    /// attached session): Chrome closes its windows and saves its profile.
    /// What is left of a `--profile` browser that still held its profile
    /// [`CLOSE_WAIT`] later; `None` when it let go of it.
    pub fn close_browser(&self) -> Result<Option<String>> {
        let Some(dir) = &self.profile_dir else {
            self.browser.close_remote()?;
            return Ok(None);
        };
        // One that doesn't run here before it is asked is of no use: it is
        // that of a container of the browser's own, or the browser crashed
        // and answers no more.
        let named = profile_browser_pid(dir).or_else(|| self.browser.browser_pid());
        let pid = named.filter(|&pid| !crate::proc::process_gone(pid));
        if named != pid && cdp::attach::live_endpoint(dir).is_none() {
            return Ok(None);
        }
        let asked = std::time::Instant::now();
        self.browser.close_remote()?;
        // A `--profile` browser is done when its profile is free again, so
        // the next `start` on it (or a `--from` that copies or replaces it)
        // finds no browser still on its way out.
        let mut closing = Closing::of(pid);
        loop {
            let runs = pid.is_some_and(|pid| !crate::proc::process_gone(pid));
            let done =
                closing.look(asked.elapsed(), runs, cdp::attach::live_endpoint(dir).is_some(), profile_held(dir));
            let late = asked.elapsed() >= CLOSE_WAIT;
            if (done && asked.elapsed() >= Duration::from_secs(5)) || (late && !done) {
                eprintln!("[quit] the browser was slow to close: {}", closing.times());
            }
            if done {
                return Ok(None);
            }
            if late {
                return Ok(Some(closing.left()));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// An op's time limit: its own `timeout_ms`, else the session's.
    pub(crate) fn timeout(&self, override_ms: Option<f64>) -> Duration {
        self.within(Duration::from_secs_f64(override_ms.unwrap_or(self.timeout_ms) / 1000.0))
    }

    /// The op under way ends by then, None: when its own limits say.
    pub(crate) fn set_until(&self, until: Option<std::time::Instant>) {
        crate::cdp::UNTIL.set(until);
    }

    /// See [`Self::set_until`].
    pub(crate) fn until(&self) -> Option<std::time::Instant> {
        crate::cdp::UNTIL.get()
    }

    /// `limit`, or what the op under way has left if that is less.
    pub(crate) fn within(&self, limit: Duration) -> Duration {
        crate::cdp::within(limit)
    }

    /// (element auto-wait, CDP command timeout) for an element op: the op's
    /// own `timeout_ms` bounds the wait; without one, the element wait is
    /// [`element_wait`] (by default 5 s: fast feedback on a wrong selector).
    pub(crate) fn element_budget(&self, override_ms: Option<f64>) -> (Duration, Duration) {
        let wait = match override_ms {
            Some(ms) => Duration::from_secs_f64(ms / 1000.0),
            None => element_wait(),
        };
        let wait = self.within(wait);
        (wait, self.timeout(None).max(wait + Duration::from_secs(1)))
    }

    fn active_tab(&self) -> &Page {
        &self.pages[self.active]
    }

    /// The active tab's frames while a command runs, should nobody see the
    /// tab (see [`cdp::Page::frames`]). None on an engine that isn't
    /// Chrome's: it hides no tab.
    pub fn frames(&self, does: cdp::Does) -> Option<cdp::Frames> {
        (self.engine == "chrome").then(|| self.pages.get(self.active).map(|page| page.frames(does))).flatten()
    }

    /// Which document the active tab shows: its target and
    /// [`cdp::Page::document_id`]. Two reads of one document have the same; a
    /// hash link and `pushState` stay in it.
    pub fn page_identity(&self) -> (String, u64) {
        let tab = self.active_tab();
        (tab.target_id().to_string(), tab.document_id())
    }

    /// The active tab, still the one of `page` ([`Self::page_identity`]),
    /// has left that document or is on its way to another, by every event
    /// that has arrived.
    pub fn left(&self, page: &(String, u64)) -> bool {
        self.browser.caught_up();
        let tab = self.active_tab();
        tab.target_id() == page.0 && tab.left(page.1)
    }

    /// [`cdp::Page::first_drawn`] on the active tab.
    pub fn first_drawn(&self, max: Duration) {
        self.active_tab().first_drawn(max);
    }

    /// This session's downloads so far (`clear` empties its list afterwards).
    /// Save this session's downloads in `dir` from now on (created if
    /// missing), across `reset`; other sessions keep theirs. A test runner
    /// gives each test its own, so names don't carry over between tests.
    pub fn set_downloads_dir(&mut self, dir: &std::path::Path) -> Result<std::path::PathBuf> {
        if self.lightpanda {
            bail!("downloads --dir needs the chrome engine");
        }
        std::fs::create_dir_all(dir).with_context(|| format!("download directory {}", dir.display()))?;
        // Not `canonicalize` (see `download_dir`).
        let dir = std::path::absolute(dir).unwrap_or_else(|_| dir.to_path_buf());
        // A browser on another machine saves in a folder there, and
        // `wait --download` brings the files to this one.
        let far = self.is_attached() && !self.active_tab().sees_folder(&dir).unwrap_or(true);
        self.browser.shared().downloads.lock().unwrap().there = far.then(|| {
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
            format!("/tmp/navigera-downloads-{:x}", now.as_micros())
        });
        self.browser.enable_downloads_in(Some(&dir), self.context.as_deref())?;
        self.downloads_dir = Some(dir.clone());
        Ok(dir)
    }

    pub fn downloads(&self, clear: bool) -> Vec<cdp::downloads::Download> {
        let scope = self.scope();
        let mut d = self.browser.shared().downloads.lock().unwrap();
        let out: Vec<_> = d.items.iter().filter(|x| x.scope == scope).cloned().collect();
        if clear {
            d.items.retain(|x| x.scope != scope);
        }
        out
    }

    /// `wait --download`: the oldest download whose file name matches `glob`
    /// (`*`, `?`; empty: any) that no earlier wait took, once it finishes
    /// (see [`cdp::downloads::next_for_wait`]). A canceled one is an error,
    /// and the next wait takes the one after it. One that isn't on this
    /// machine is brought here; if that can't be, a note says where it is.
    pub fn wait_download(
        &self,
        glob: &str,
        timeout_ms: Option<f64>,
    ) -> Result<(cdp::downloads::Download, Option<String>)> {
        let (wait, _) = self.element_budget(timeout_ms.or(Some(self.timeout_ms)));
        let deadline = std::time::Instant::now() + wait;
        loop {
            let items = self.downloads(false);
            if let cdp::downloads::Wait::Done(i) | cdp::downloads::Wait::Canceled(i) =
                cdp::downloads::next_for_wait(&items, glob)
            {
                let d = &items[i];
                self.take_download(d.n);
                if d.state == "canceled" {
                    let own = if d.dir.is_none() {
                        ". A headless browser of yours may save nothing until `downloads --dir <folder>` says where"
                    } else {
                        ""
                    };
                    bail!("{}{own}", cdp::downloads::canceled_text(d));
                }
                let mut d = d.clone();
                if d.path.is_some() {
                    return Ok((d, None));
                }
                let Some(there) = d.there.clone() else {
                    let note = format!("the browser kept {} in its own download folder", d.suggested);
                    return Ok((d, Some(note)));
                };
                return Ok(match self.bring_download(&mut d, &there) {
                    Ok(()) => (d, None),
                    Err(e) => {
                        let note = format!("{} is on the browser's machine, at {there}: {e:#}", d.suggested);
                        (d, Some(note))
                    }
                });
            }
            if std::time::Instant::now() >= deadline {
                bail!("{}", cdp::downloads::none_text(&items, glob, wait));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Bring a finished download here from the browser's machine, to the
    /// folder it would be in had the browser been on this one.
    fn bring_download(&self, d: &mut cdp::downloads::Download, there: &str) -> Result<()> {
        let dir = d.dir.clone().map_or_else(download_dir, Ok)?;
        std::fs::create_dir_all(&dir).with_context(|| format!("download directory {}", dir.display()))?;
        self.active_tab().bring_file(there, d.received.max(d.total), &dir.join(&d.guid))?;
        let mut all = self.browser.shared().downloads.lock().unwrap();
        let taken: Vec<_> = all.items.iter().filter_map(|x| x.path.clone()).collect();
        d.path = cdp::downloads::settle(&dir, &d.guid, &d.suggested, &taken);
        if let Some(item) = all.items.iter_mut().find(|x| x.n == d.n) {
            item.path = d.path.clone();
        }
        Ok(())
    }

    /// A download a wait answered with is not the answer to the next one.
    fn take_download(&self, n: u64) {
        let mut d = self.browser.shared().downloads.lock().unwrap();
        if let Some(item) = d.items.iter_mut().find(|x| x.n == n) {
            item.taken = true;
        }
    }

    /// Number of open pages (tabs) in this session.
    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    /// Index of the active tab.
    pub fn active_page(&self) -> usize {
        self.active
    }

    /// Target ids of all open tabs.
    pub fn page_targets(&self) -> Vec<String> {
        self.pages.iter().map(|p| p.target_id().to_string()).collect()
    }

    /// Each tab's URL and title, by target id (none when the browser can't
    /// list its targets).
    pub fn tab_infos(&self) -> std::collections::HashMap<String, (String, String)> {
        if self.lightpanda {
            return Default::default();
        }
        self.browser.target_infos().unwrap_or_default()
    }

    /// Whether the tab is an Electron app's `<webview>` (inside one of its
    /// windows), not a window.
    pub fn is_embedded(&self, target_id: &str) -> bool {
        self.browser.shared().embedded.lock().unwrap().contains(target_id)
    }

    /// Open a new tab and make it active; returns its index.
    pub fn new_page(&mut self) -> Result<usize> {
        if self.lightpanda {
            // Lightpanda's CDP is single-target: `Target.createTarget` replies
            // `TargetAlreadyLoaded` as soon as a page exists.
            bail!("the lightpanda engine supports one tab only; use the chrome engine for tabs");
        }
        // In this session's own browser context (a fork's, or the one
        // `reset` made), not the default one. In the user's own browser, a
        // window of its own, behind theirs: a tab would open in the window
        // they last used, in front of what they were looking at.
        let page = if self.in_users_browser() && self.context.is_none() {
            self.browser.new_window(Some("about:blank"), true)?
        } else {
            self.browser.new_page_with(Some("about:blank"), false, self.context.as_deref())?
        };
        self.apply_overrides(&page);
        self.apply_init_scripts(&page);
        let held = self.passkey_credentials();
        self.apply_passkeys(&page, &held);
        self.pages.push(page);
        self.active = self.pages.len() - 1;
        self.forget_closed();
        Ok(self.active)
    }

    /// A clean slate in the same browser: a new browser context (no
    /// cookies, storage or cache from before, like a fresh incognito
    /// window) with one blank tab; the session's old tabs close. `set`
    /// emulation, routes, credentials, init scripts and the dialog answer
    /// carry over, unless `all`: then the session starts as a new one
    /// would. Tens of milliseconds, against a few hundred for a new
    /// browser.
    pub fn reset(&mut self, all: bool) -> Result<()> {
        if self.lightpanda {
            bail!("reset needs the chrome engine (Lightpanda has one context per process): start a new session");
        }
        // Events already sent (a dialog answered a moment ago) are handled
        // first, so they are moved along, or dropped by `--all`, with the rest.
        self.browser.caught_up();
        let timeout = self.timeout(None);
        let only = self.closed_to().filter(|_| !all);
        let relay = match all && self.hold == Hold::Network {
            true => hold(None, self.browser.handle())?.1,
            false => self.relay.clone(),
        };
        // In a browser navigera started, the old tabs and their context go
        // before the new ones start, as a test runner ends one test's
        // context before the next test's. The other way round, both tabs'
        // renderers were alive for a moment at every reset, and that moment
        // was the peak of a whole run: 4 renderers of 130-150 MiB instead
        // of 2 (24 TodoMVC scenarios through bitti: the browser's peak
        // 1,088 -> 883 MiB, the same time). A browser navigera attached to
        // keeps the new tab first: the user's window, or an Electron app,
        // must never be left with none open (the app may quit then).
        let close_first = !self.attached && !self.is_electron();
        if close_first {
            self.close_old_tabs(timeout);
            // Its routes and the rest still move to the new context below,
            // by the old context's name.
            if let Some(old) = &self.context {
                let _ = self.browser.dispose_context(old);
            }
        }
        let params = context_params(only.as_ref(), relay.as_deref()).unwrap_or_else(|| serde_json::json!({}));
        let made = self.browser.create_context(params).and_then(|context| {
            if all {
                self.downloads_dir = None;
            }
            // The user's own browser (`--attach`) keeps its download setting,
            // unless the session chose a directory.
            let dir = match &self.downloads_dir {
                Some(own) => Some(own.clone()),
                None if self.attached && self.profile_dir.is_none() => None,
                None => download_dir().ok(),
            };
            let _ = self.browser.enable_downloads_in(dir.as_deref(), Some(&context));
            // Before the new tab exists, so its first requests see its routes.
            self.browser.shared().move_scope(&self.scope(), &context, !all);
            if all {
                self.overrides.clear();
                self.granted.clear();
                self.ua_by_device = false;
                self.init_scripts.clear();
                self.init_ids.clear();
            }
            // A permission is its context's: `set geo`'s goes with it.
            for permission in &self.granted {
                let _ = self.browser.grant_permission(permission, Some(&context));
            }
            // A clock belongs to the browser context, as the page's time.
            self.clock = Clock::default();
            // In the user's own browser, behind their windows, as at start.
            let page = if self.in_users_browser() {
                self.browser.new_window_in(Some("about:blank"), true, Some(&context))
            } else {
                self.browser.new_page_with(Some("about:blank"), false, Some(&context))
            };
            Ok((context, page?))
        });
        let (context, page) = match made {
            Ok(made) => made,
            Err(e) => {
                if close_first {
                    // Its tabs are gone: the session goes on as one whose
                    // only tab closed, until `tab-new` or `reset`.
                    self.pages.truncate(1);
                    self.active = 0;
                    self.closed = self.pages.first().map(|p| p.target_id().to_string());
                }
                return Err(e);
            }
        };
        self.apply_overrides(&page);
        self.apply_init_scripts(&page);
        // The authenticator is a setting and stays; its passkeys belonged
        // to the old context, like its cookies.
        if all {
            self.passkeys = Default::default();
        }
        self.relay = relay;
        self.passkeys.ids.clear();
        self.apply_passkeys(&page, &[]);
        if !close_first {
            self.close_old_tabs(timeout);
        }
        self.pages.clear();
        self.user_tabs.clear();
        self.pages.push(page);
        self.active = 0;
        self.closed = None;
        if let Some(old) = self.context.replace(context) {
            if !close_first {
                let _ = self.browser.dispose_context(&old);
            }
        }
        self.pass_on();
        if let Ok(mut a) = self.abandoned.lock() {
            *a = None;
        }
        self.bring_to_front()
    }

    /// `reset`'s end of the session's tabs: the user's own are let go
    /// (detached), navigera's closed.
    fn close_old_tabs(&self, timeout: Duration) {
        for old in &self.pages {
            if self.user_tabs.contains(old.target_id()) {
                old.detach(timeout);
            } else {
                let _ = old.close_target(timeout);
            }
        }
    }

    /// Another session on the same browser, in a browser context of its
    /// own (cookies, storage, cache and tabs apart), for running several
    /// sessions at once without a browser each. Routes, credentials, init
    /// scripts, `set` emulation and the dialog answer are each session's
    /// own (a fork starts with none); the process-wide settings (element
    /// wait, download directory, natural mode) are shared, and a session's
    /// `--allow-domains` is its forks' too. Closing a fork closes its
    /// context; the browser closes with the session it was forked from.
    pub fn fork(&self) -> Result<BrowserSession> {
        if self.lightpanda {
            bail!("the lightpanda engine has one context per process: start another session instead");
        }
        self.browser.shared().forked.store(true, std::sync::atomic::Ordering::Relaxed);
        let params = context_params(self.closed_to().as_ref(), self.relay.as_deref());
        let context = self.browser.create_context(params.unwrap_or_else(|| serde_json::json!({})))?;
        let dir = if self.attached && self.profile_dir.is_none() { None } else { download_dir().ok() };
        let _ = self.browser.enable_downloads_in(dir.as_deref(), Some(&context));
        let page = self.browser.new_page_with(Some("about:blank"), false, Some(&context))?;
        let fork = BrowserSession {
            browser: std::sync::Arc::clone(&self.browser),
            pages: vec![page],
            active: 0,
            exe: self.exe.clone(),
            lightpanda: false,
            engine: self.engine,
            timeout_ms: self.timeout_ms,
            abandoned: std::sync::Mutex::new(None),
            network_quiet_ms: std::sync::Mutex::new(DEFAULT_NETWORK_QUIET_MS),
            attached: self.attached,
            closed: None,
            profile_dir: None,
            profile_exe: None,
            downloads_dir: None,
            overrides: Default::default(),
            granted: Default::default(),
            ua_by_device: false,
            passkeys: Default::default(),
            no_rule_call: Default::default(),
            init_scripts: Vec::new(),
            init_ids: Default::default(),
            clock: Default::default(),
            screencast: Default::default(),
            steered: Default::default(),
            user_tabs: Default::default(),
            keep_tabs: Default::default(),
            keep_asked: Default::default(),
            published: Default::default(),
            context: Some(context),
            hold: self.hold.clone(),
            relay: self.relay.clone(),
            owner: false,
            shared: self.shared,
            _runtime: std::sync::Arc::clone(&self._runtime),
        };
        fork.with_allow_domains(self.allow_policy().as_ref())
    }

    /// Switch the active tab by zero-based index.
    pub fn select_page(&mut self, index: usize) -> Result<()> {
        if index >= self.pages.len() {
            bail!("no tab {index}; {}", tab_range(self.pages.len()));
        }
        self.active = index;
        self.bring_to_front()
    }

    /// Make the active tab the foreground one. Not in the user's own
    /// browser: there it would switch the tab they are looking at and take
    /// the keyboard from wherever they type, and a tab behind another reads
    /// and takes clicks and typing as it is. `show` brings it forward.
    fn bring_to_front(&self) -> Result<()> {
        if self.in_users_browser() {
            return Ok(());
        }
        self.browser.activate_target(self.active_tab().target_id())
    }

    /// `show` in the user's own browser: the session's tab comes to the
    /// front for them, and is theirs from then on (`quit` leaves it open).
    pub fn show_to_user(&mut self) -> Result<()> {
        let target = self.active_tab().target_id().to_string();
        self.browser.activate_target(&target)?;
        self.user_tabs.insert(target);
        Ok(())
    }

    /// An attached browser that runs headless (its user agent says
    /// `HeadlessChrome`): a test or agent browser, with no window and no
    /// person in front of it.
    pub fn attached_headless(&self) -> bool {
        self.attached && self.browser.user_agent().is_ok_and(|agent| agent.contains("HeadlessChrome"))
    }

    /// Attached to a browser that is the user's (`--attach`), not
    /// navigera's own `--profile` browser or an Electron app.
    pub fn in_users_browser(&self) -> bool {
        self.attached && self.profile_dir.is_none() && !self.is_electron()
    }

    /// The user's browser with a window (not headless): a person may be
    /// using it, in tabs of their own that share its permissions.
    pub fn persons_browser(&self) -> bool {
        self.in_users_browser() && !self.attached_headless()
    }

    /// Where this process lists its own tabs in the user's browser, for the
    /// other navigera sessions there: one file per server process.
    fn own_tabs_path(pid: u32) -> Option<std::path::PathBuf> {
        Some(crate::session::session_dir().ok()?.join("own-tabs").join(format!("{pid}.json")))
    }

    /// Write the tabs navigera opened for this session in the user's
    /// browser, when they changed, so another session there doesn't list
    /// them as the user's (its `tab-list`, `tab-select current`). Each
    /// session sees the browser's targets but not who opened them.
    pub fn publish_own_tabs(&self) {
        if !self.in_users_browser() {
            return;
        }
        let mut own: Vec<String> = self.page_targets().into_iter().filter(|id| !self.user_tabs.contains(id)).collect();
        own.sort();
        let mut last = self.published.lock().unwrap();
        if *last == own {
            return;
        }
        let Some(path) = Self::own_tabs_path(std::process::id()) else { return };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let body = serde_json::json!({ "endpoint": self.endpoint(), "tabs": own }).to_string();
        if std::fs::write(&path, body).is_ok() {
            *last = own;
        }
    }

    /// The tabs other navigera sessions say they opened in this browser.
    fn others_own_tabs(&self) -> std::collections::HashSet<String> {
        let mut out = std::collections::HashSet::new();
        let Some(dir) = Self::own_tabs_path(0).and_then(|p| p.parent().map(|d| d.to_path_buf())) else { return out };
        let me = format!("{}.json", std::process::id());
        let endpoint = self.endpoint();
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            if entry.file_name().to_string_lossy() == me {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(entry.path()) else { continue };
            let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else { continue };
            if v["endpoint"].as_str() != Some(endpoint.as_str()) {
                continue;
            }
            out.extend(v["tabs"].as_array().into_iter().flatten().filter_map(|t| t.as_str().map(String::from)));
        }
        out
    }

    /// The tab is the user's, handed to the session (`quit` leaves it open).
    pub fn is_user_tab(&self, target_id: &str) -> bool {
        self.user_tabs.contains(target_id)
    }

    /// The tabs of the user's browser the session doesn't work in, in the
    /// browser's order: (target id, url, title). None but in the user's
    /// own browser (`--attach`).
    pub fn other_tabs(&self) -> Vec<(String, String, String)> {
        self.other_tabs_counted().0
    }

    /// [`BrowserSession::other_tabs`], and the target ids of those the
    /// session's `--allow-domains` list leaves out: a tab of the user's on
    /// another site is neither shown to the agent nor handed to it.
    pub fn other_tabs_counted(&self) -> (Vec<(String, String, String)>, Vec<String>) {
        if !self.in_users_browser() {
            return (Vec::new(), Vec::new());
        }
        let mut mine = self.page_targets();
        // Another navigera session's own window is not one of the user's.
        mine.extend(self.others_own_tabs());
        let policy = self.allow_policy();
        let (shown, hidden): (Vec<_>, Vec<_>) = self
            .browser
            .page_rows()
            .unwrap_or_default()
            .into_iter()
            .filter(|(id, _, _)| !mine.contains(id))
            .partition(|(_, url, _)| policy.as_ref().is_none_or(|p| p.allows_url(url)));
        (shown, hidden.into_iter().map(|(id, _, _)| id).collect())
    }

    /// The tab the user is on, of the session's and `others` (target ids),
    /// by [`cdp::TabView::current`]. In their own browser one of their tabs
    /// when one is on screen: navigera's window behind theirs is on screen
    /// too, and says it has focus once the agent typed in it.
    pub fn users_current(&self, others: &[String]) -> Option<String> {
        let mut ids = self.page_targets();
        ids.extend(others.iter().cloned());
        if let Some(closed) = &self.closed {
            ids.retain(|id| id != closed);
        }
        let views = self.browser.tab_views(&ids, TAB_VIEW_WAIT);
        let theirs = |id: &String| !self.in_users_browser() || others.contains(id) || self.user_tabs.contains(id);
        if let Some(id) = cdp::TabView::current(views.iter().filter(|(id, v)| v.visible && theirs(id))) {
            return Some(id.clone());
        }
        cdp::TabView::current(views.iter()).cloned()
    }

    /// `tab-select current`: work in the tab the user is on. In their own
    /// browser that can be one of their tabs, handed to the session for
    /// as long as it runs; elsewhere it is the session's tab on screen.
    pub fn select_current(&mut self) -> Result<usize> {
        let (shown, hidden) = self.other_tabs_counted();
        let mut others: Vec<String> = shown.into_iter().map(|(id, _, _)| id).collect();
        others.extend(hidden.iter().cloned());
        let current = self.users_current(&others);
        let Some(target) = current else {
            bail!("no tab says it is on screen (`tab-list` shows the tabs; `tab-select <target>` picks one)");
        };
        if hidden.contains(&target) {
            bail!("the tab you are on is on a site outside this session's --allow-domains list");
        }
        match self.pages.iter().position(|p| p.target_id() == target) {
            Some(index) => {
                self.select_page(index)?;
                Ok(index)
            }
            None => self.adopt_user_tab(&target),
        }
    }

    /// `tab-select <target>` for one of the user's tabs (an id, or the
    /// first characters of one, from `tab-list`'s `user_tabs`): `None` when
    /// no tab of theirs has that id.
    pub fn select_user_tab(&mut self, prefix: &str) -> Result<Option<usize>> {
        let prefix = prefix.to_ascii_lowercase();
        let hits: Vec<String> = self
            .other_tabs()
            .into_iter()
            .map(|(id, _, _)| id)
            .filter(|id| id.to_ascii_lowercase().starts_with(&prefix))
            .collect();
        match hits.as_slice() {
            [] => Ok(None),
            [id] => self.adopt_user_tab(&id.clone()).map(Some),
            _ => bail!("{prefix} matches {} of your tabs; give more of the id", hits.len()),
        }
    }

    /// Work in one of the user's tabs: it becomes the session's active tab,
    /// stays theirs (`quit` leaves it open) and stays where it is on their
    /// screen. A window of navigera's own that was never used (still
    /// blank) closes: nothing is left behind for the user.
    fn adopt_user_tab(&mut self, target: &str) -> Result<usize> {
        let page = self.browser.attach_page(target, &self.scope()).with_context(|| format!("work in tab {target}"))?;
        self.apply_overrides(&page);
        self.apply_init_scripts(&page);
        let held = self.passkey_credentials();
        self.apply_passkeys(&page, &held);
        self.pages.push(page);
        self.user_tabs.insert(target.to_string());
        self.active = self.pages.len() - 1;
        self.forget_closed();
        let infos = self.browser.target_infos().unwrap_or_default();
        let timeout = self.timeout(None);
        let mut index = 0;
        while index < self.pages.len() {
            let id = self.pages[index].target_id().to_string();
            let blank = infos.get(&id).is_some_and(|(url, _)| url == "about:blank");
            if index != self.active
                && blank
                && !self.user_tabs.contains(&id)
                && self.pages[index].close_target(timeout).is_ok()
            {
                self.pages.remove(index);
                if index < self.active {
                    self.active -= 1;
                }
                continue;
            }
            index += 1;
        }
        Ok(self.active)
    }

    /// Close the tabs navigera opened in a browser it attached to, and leave
    /// the user's open; never the browser's last tab (that would close a
    /// window the user may still want, or the browser). Returns how many
    /// closed. `quit --keep-tabs` leaves them all.
    pub fn close_own_tabs(&self) -> usize {
        if !self.attached || self.is_electron() || self.keep_tabs.swap(true, std::sync::atomic::Ordering::Relaxed) {
            return 0;
        }
        let timeout = self.timeout(None).min(Duration::from_secs(5));
        let mut open = self.browser.page_rows().map(|rows| rows.len()).unwrap_or(0);
        let mut closed = 0;
        for page in &self.pages {
            if self.user_tabs.contains(page.target_id())
                || self.closed.as_deref() == Some(page.target_id())
                || open <= 1
            {
                continue;
            }
            if page.close_target(timeout).is_ok() {
                open -= 1;
                closed += 1;
            }
        }
        closed
    }

    /// `quit --keep-tabs`: leave navigera's own tabs open as well.
    pub fn keep_tabs(&self) {
        self.keep_tabs.store(true, std::sync::atomic::Ordering::Relaxed);
        self.keep_asked.store(true, std::sync::atomic::Ordering::Relaxed);
    }

    /// How many of the session's tabs are the user's.
    pub fn user_tab_count(&self) -> usize {
        self.pages.iter().filter(|p| self.user_tabs.contains(p.target_id())).count()
    }

    /// Close one tab by index; the last remaining tab cannot be closed.
    pub fn close_page(&mut self, index: usize) -> Result<()> {
        if self.pages.len() <= 1 {
            bail!("refusing to close the session's only tab; use `quit` instead");
        }
        if index >= self.pages.len() {
            bail!("no tab {index}; {}", tab_range(self.pages.len()));
        }
        let timeout = self.timeout(None);
        self.pages[index].close_target(timeout)?;
        self.user_tabs.remove(self.pages[index].target_id());
        self.pages.remove(index);
        let closed_active = index == self.active;
        if self.active >= self.pages.len() {
            self.active = self.pages.len() - 1;
        } else if index < self.active {
            self.active -= 1;
        }
        if closed_active {
            // The tab we act on next was in the background.
            self.bring_to_front()?;
        }
        Ok(())
    }

    /// Adopt tabs the page opened itself (`target=_blank`, `window.open`)
    /// and drop tabs the page closed (`window.close()`). A newly opened tab
    /// becomes active, as it would in a visible browser. Returns the
    /// indices of adopted tabs.
    ///
    /// An Electron app's windows that open before the agent has steered the
    /// session (its own start-up windows, whose targets can come after
    /// `start` chose one) are more windows to choose from, as at start: the
    /// session goes on in the one the app shows ([`best_window`]), not in
    /// whichever window's target came last.
    pub fn sync_tabs(&mut self) -> Vec<usize> {
        self.browser.caught_up();
        let shared = std::sync::Arc::clone(self.browser.shared());
        // Its open tabs hold that site already: this is for the next ones.
        let asked = shared.logins.lock().unwrap().get_mut(&self.scope()).is_some_and(|logins| logins.asked_anew());
        if asked {
            if let Err(e) = self.sync_fetch() {
                eprintln!("[browser] a site that asks for a login: {e:#}");
            }
        }
        let mut adopted = Vec::new();
        let choose = self.is_electron() && !self.steered.load(std::sync::atomic::Ordering::Relaxed);
        let mut candidates = Vec::new();
        let forked = shared.forked.load(std::sync::atomic::Ordering::Relaxed);
        let mine: Vec<String> = self.pages.iter().map(|p| p.target_id().to_string()).collect();
        let opened = if forked {
            shared.take_opened_by(|opener| mine.iter().any(|t| t == opener))
        } else {
            shared.take_opened()
        };
        for (target_id, opener) in opened {
            if self.pages.iter().any(|p| p.target_id() == target_id) {
                continue;
            }
            // In someone else's browser, only tabs our own tabs opened are
            // ours; the user's popups stay theirs.
            if self.attached && !self.is_electron() && !self.pages.iter().any(|p| p.target_id() == opener) {
                continue;
            }
            if self.user_tabs.contains(&opener) {
                self.user_tabs.insert(target_id.clone());
            }
            match self.browser.attach_opened(&target_id, &self.scope()) {
                Ok((page, got)) => {
                    match got {
                        Some(got) => self.has_settings(&page, got),
                        None => {
                            self.apply_overrides(&page);
                            self.apply_init_scripts(&page);
                        }
                    }
                    let held = self.passkey_credentials();
                    self.apply_passkeys(&page, &held);
                    // An app's hidden window (a dropdown, a helper) is a tab,
                    // but not the one the session goes on in, when its main
                    // process says so (a page's own visibility can't be
                    // trusted, see `best_window`).
                    // Its type now, not at creation: Electron makes a
                    // `<webview>`'s guest a page first.
                    if self.is_electron() && self.browser.target_type(&target_id).as_deref() == Some("webview") {
                        self.browser.shared().embedded.lock().unwrap().insert(target_id.clone());
                    }
                    let embedded = self.browser.shared().embedded.lock().unwrap().contains(&target_id);
                    let hidden = self.is_electron() && {
                        let timeout = Duration::from_millis(1000);
                        page.window_shown(timeout).is_some_and(|(_, _, url)| {
                            hidden_by_main(&url, window_visibility(&self.browser, timeout).as_deref()) == Some(true)
                        })
                    };
                    self.pages.push(page);
                    if !hidden && !embedded {
                        if choose {
                            candidates.push(self.pages.len() - 1);
                        } else {
                            self.active = self.pages.len() - 1;
                            adopted.push(self.active);
                        }
                    }
                }
                Err(e) => eprintln!("[browser] could not adopt new tab {target_id}: {e:#}"),
            }
        }
        // Every window answers, or the session stays where it is.
        if !candidates.is_empty() {
            if let Some(i) = best_window(&self.pages, &self.browser, Duration::from_millis(1000), true) {
                if candidates.contains(&i) {
                    self.active = i;
                    adopted.push(i);
                }
            }
        }
        let mine: Vec<String> = self.pages.iter().map(|p| p.target_id().to_string()).collect();
        let destroyed =
            if forked { shared.take_destroyed_by(|t| mine.iter().any(|m| m == t)) } else { shared.take_destroyed() };
        for target_id in destroyed {
            let Some(index) = self.pages.iter().position(|p| p.target_id() == target_id) else { continue };
            if self.pages.len() <= 1 {
                if self.target_is_gone(&target_id) {
                    self.closed = Some(target_id);
                }
                continue;
            }
            shared.unregister(self.pages[index].session_id());
            let was_active = index == self.active;
            self.pages.remove(index);
            if self.active >= self.pages.len() {
                self.active = self.pages.len() - 1;
            } else if index < self.active {
                self.active -= 1;
            }
            // An app's window closed under the session: it goes on in the
            // window the app shows, not a hidden helper.
            if was_active && self.is_electron() {
                if let Some(i) = best_window(&self.pages, &self.browser, Duration::from_millis(1000), false) {
                    self.active = i;
                }
            }
        }
        self.screencast_follow();
        adopted
    }

    /// The target id of the session's only tab, if it was closed.
    pub fn closed_tab(&self) -> Option<&str> {
        self.closed.as_deref()
    }

    /// An op failed because Chrome no longer knows the tab's session: the
    /// tab closed and its event may not have been read yet. Catch up and,
    /// if it was the only tab, remember it is gone.
    pub fn tab_gone(&mut self) {
        self.sync_tabs();
        if self.closed.is_some() {
            return;
        }
        // The session can end a moment before the browser stops listing
        // its target: give it a second.
        let target = self.active_tab().target_id().to_string();
        let deadline = std::time::Instant::now() + Duration::from_secs(1);
        while !self.target_is_gone(&target) {
            if std::time::Instant::now() >= deadline {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        if self.pages.len() == 1 {
            self.closed = Some(target);
        } else {
            // Another tab is left: go on in it, as when the event is read.
            self.browser.shared().unregister(self.pages[self.active].session_id());
            self.pages.remove(self.active);
            self.active = self.active.min(self.pages.len() - 1);
        }
    }

    /// The browser no longer lists the tab. Asked before a session gives
    /// up on its only tab, so that an event for a tab that lives on (a
    /// target swapped mid-navigation) can't strand the session; when the
    /// browser can't say, the tab is taken to be there.
    fn target_is_gone(&self, target_id: &str) -> bool {
        !self.lightpanda && self.browser.tab_targets().is_ok_and(|tabs| !tabs.iter().any(|(id, _)| id == target_id))
    }

    /// Drop the closed tab once another one is open.
    fn forget_closed(&mut self) {
        let Some(target) = self.closed.take() else { return };
        if self.pages.len() <= 1 {
            return;
        }
        if let Some(index) = self.pages.iter().position(|p| p.target_id() == target) {
            self.browser.shared().unregister(self.pages[index].session_id());
            self.pages.remove(index);
            if index < self.active {
                self.active -= 1;
            }
        }
    }

    /// Lightpanda keeps one tab: a page it opened with `target=_blank` or
    /// `window.open` is loaded in the active tab instead, as if the agent had
    /// followed it to the new tab. Returns a note per page followed.
    pub fn follow_popups(&self, timeout_ms: Option<f64>) -> Vec<String> {
        if !self.lightpanda {
            return Vec::new();
        }
        self.browser.caught_up();
        let shared = self.browser.shared();
        let urls: Vec<String> =
            shared.take_popups().into_iter().filter(|u| !u.is_empty() && u != "about:blank").collect();
        let Some(url) = urls.last() else { return Vec::new() };
        // Lightpanda 1.0.10+: the popups are pages of their own, which
        // nothing reads once the tab has left the page that opened them:
        // closed before the tab loads the page, so they stop loading and
        // running, and give back their place among the engine's pages.
        let targets = std::mem::take(&mut *shared.popup_targets.lock().unwrap());
        for (target, _, _) in &targets {
            if let Err(e) = self.browser.close_target(target) {
                crate::timing::log(&format!("[browser] closing popup target {target}: {e:#}"));
            }
        }
        let refused = std::mem::take(&mut *shared.popups_refused.lock().unwrap());
        let mut note = match self.goto_wait(url, "load", timeout_ms) {
            Ok(()) => {
                format!("the page opened {url} in a new tab; the lightpanda engine has one tab, so it was loaded here")
            }
            Err(e) => format!("the page opened {url} in a new tab; loading it here failed: {e:#}"),
        };
        if refused.iter().any(|u| u == url) {
            note.push_str(
                "; Lightpanda may have sent the new tab's own first request before navigera closed that tab: \
                 --allow-domains can't check a popup's requests there; use --engine chrome where a page's \
                 popups must stay inside the allowlist",
            );
        }
        // The navigation we just made is not a popup.
        shared.take_popups();
        vec![note]
    }

    /// Whether the browser is a build that has windows. One that names itself
    /// `HeadlessChrome` as its product has none; a Chrome that only runs
    /// headless doesn't.
    pub fn can_show(&self) -> bool {
        !self.browser.product().is_ok_and(|product| product.starts_with("Headless"))
    }

    /// The active tab's console log, oldest first (`clear` empties it), and
    /// whether it is complete: false when the page was too busy to say. The
    /// errors in it are told with it, so no later note announces them.
    pub fn console(&self, clear: bool) -> (Vec<cdp::logs::ConsoleEntry>, bool) {
        let complete = self.active_tab().one_turn();
        self.browser.caught_up();
        let mut logs = self.browser.shared().logs.lock().unwrap();
        let Some(tab) = logs.tabs.get_mut(self.active_tab().session_id()) else { return (Vec::new(), complete) };
        tab.unreported_exceptions.clear();
        let entries =
            if clear { std::mem::take(&mut tab.console).into() } else { tab.console.iter().cloned().collect() };
        (entries, complete)
    }

    /// The active tab's network requests, oldest first (`clear` empties the log).
    pub fn requests(&self, clear: bool) -> Vec<cdp::logs::Request> {
        self.browser.caught_up();
        let mut logs = self.browser.shared().logs.lock().unwrap();
        match logs.tabs.get_mut(self.active_tab().session_id()) {
            Some(tab) if clear => std::mem::take(&mut tab.requests).into(),
            Some(tab) => tab.requests.iter().cloned().collect(),
            None => Vec::new(),
        }
    }

    /// The WebMCP tools the active tab's frames registered (`WebMCP` CDP
    /// domain). `Ok(None)`: the browser has no WebMCP at all.
    pub fn webmcp_tools(&self) -> Result<Option<Vec<serde_json::Value>>> {
        let tab = self.active_tab();
        if let Err(e) = tab.send_cdp("WebMCP.enable", serde_json::json!({}), self.timeout(None)) {
            let text = format!("{e:#}");
            if text.contains("wasn't found") || text.contains("not found") {
                return Ok(None);
            }
            return Err(e);
        }
        // Tools already registered arrive as events right after `enable`.
        let read =
            || self.browser.shared().webmcp.lock().unwrap().tools.get(tab.session_id()).cloned().unwrap_or_default();
        let mut tools = Vec::new();
        for _ in 0..4 {
            self.browser.caught_up();
            tools = read();
            if !tools.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Ok(Some(tools))
    }

    /// Call a WebMCP tool in the frame that registered it and wait for its
    /// answer (`WebMCP.toolResponded`): the output, or the tool's error.
    pub fn webmcp_invoke(
        &self,
        tool: &serde_json::Value,
        input: serde_json::Value,
        timeout: Duration,
    ) -> Result<serde_json::Value> {
        let tab = self.active_tab();
        // By the registration's id where the browser gives one (Chrome 159
        // on, where the name is deprecated: it calls whichever tool has
        // the name by then, which a page may have replaced since the list).
        let mut params = serde_json::json!({ "frameId": tool["frameId"], "input": input });
        match tool.get("toolId").filter(|id| !id.is_null()) {
            Some(id) => params["toolId"] = id.clone(),
            None => params["toolName"] = tool["name"].clone(),
        }
        let r = tab.send_cdp("WebMCP.invokeTool", params, self.timeout(None))?;
        let id = r.get("invocationId").and_then(serde_json::Value::as_str).unwrap_or_default().to_string();
        let deadline = Instant::now() + timeout;
        loop {
            self.browser.caught_up();
            if let Some(answer) = self.browser.shared().webmcp.lock().unwrap().responses.remove(&id) {
                return match answer.get("status").and_then(serde_json::Value::as_str) {
                    Some("Completed") => Ok(answer.get("output").cloned().unwrap_or(serde_json::Value::Null)),
                    Some("Canceled") => anyhow::bail!("the page canceled the call"),
                    _ => {
                        let text = answer
                            .get("errorText")
                            .and_then(serde_json::Value::as_str)
                            .filter(|t| !t.is_empty())
                            .or_else(|| answer.pointer("/exception/description").and_then(serde_json::Value::as_str))
                            .unwrap_or("the tool failed")
                            .to_string();
                        anyhow::bail!("{text}")
                    }
                };
            }
            if Instant::now() >= deadline {
                let _ = tab.send_cdp(
                    "WebMCP.cancelInvocation",
                    serde_json::json!({ "invocationId": id }),
                    self.timeout(None),
                );
                anyhow::bail!("no answer within {} ms (the call was canceled)", timeout.as_millis());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// The browser's user agent.
    pub fn user_agent(&self) -> String {
        self.browser.user_agent().unwrap_or_default()
    }

    /// A logged request's response body: (body, base64-encoded?).
    pub fn response_body(&self, request_id: &str) -> Result<(String, bool)> {
        let r = self.active_tab().send_cdp(
            "Network.getResponseBody",
            serde_json::json!({ "requestId": request_id }),
            self.timeout(None),
        )?;
        Ok((
            r.get("body").and_then(|b| b.as_str()).unwrap_or_default().to_string(),
            r.get("base64Encoded").and_then(|b| b.as_bool()).unwrap_or(false),
        ))
    }

    /// A logged request's body when the event didn't carry it.
    pub fn request_post_data(&self, request_id: &str) -> Result<String> {
        let r = self.active_tab().send_cdp(
            "Network.getRequestPostData",
            serde_json::json!({ "requestId": request_id }),
            self.timeout(None),
        )?;
        Ok(r.get("postData").and_then(|b| b.as_str()).unwrap_or_default().to_string())
    }

    /// Replace one kind of override (`viewport`, `media`, …) on every tab,
    /// and for tabs opened later. `calls` are CDP (method, params) sent to
    /// each tab; `reset` undoes the previous ones first.
    pub fn set_override(
        &mut self,
        kind: &'static str,
        calls: Vec<(&'static str, serde_json::Value)>,
        mut reset: Vec<(&'static str, serde_json::Value)>,
    ) -> Result<()> {
        let timeout = self.timeout(None);
        let mut overrides = self.overrides.clone();
        if calls.is_empty() {
            overrides.remove(kind);
        } else {
            overrides.insert(kind, calls);
        }
        crate::emulate::agent_with_languages(&mut overrides, &mut reset);
        for page in &self.pages {
            for (method, params) in reset.iter().chain(overrides.get(kind).into_iter().flatten()) {
                self.send_override(page, method, params, timeout)?;
            }
        }
        self.overrides = overrides;
        if kind == "ua" {
            self.ua_by_device = false;
        }
        self.pass_on();
        Ok(())
    }

    /// The session's settings are others now: the tabs that its pages open
    /// get these before their first request ([`cdp::newtab`]).
    fn pass_on(&self) {
        use crate::emulate::{without_rule, BY_RULE};
        let no_rule = self.no_rule_call.load(std::sync::atomic::Ordering::Relaxed);
        let calls = self.overrides.values().flatten().map(|(method, params)| {
            let (method, params) =
                if no_rule && *method == BY_RULE { without_rule(params) } else { (*method, params.clone()) };
            (method.to_string(), params)
        });
        let tab = cdp::newtab::NewTab {
            calls: calls.collect(),
            init_scripts: self.init_scripts.clone(),
            clock: self.clock.cfg.as_ref().map(crate::clock::install_script),
        };
        self.browser.new_tabs_get(&self.scope(), tab);
    }

    /// A tab that a page opened got the settings as it opened: what the
    /// browser said to them.
    fn has_settings(&mut self, page: &Page, got: cdp::newtab::Dressed) {
        let (timeout, target) = (self.timeout(None), page.target_id().to_string());
        let mut id = |posted| match self.browser.answer(posted, timeout) {
            Ok(said) => said["identifier"].as_str().map(str::to_string),
            // No such call in this browser: see `send_override`.
            Err(e) if crate::emulate::method_missing(&format!("{e:#}")) => None,
            Err(e) => {
                eprintln!("[browser] a new tab: {e:#}");
                None
            }
        };
        got.calls.into_iter().for_each(|call| drop(id(call)));
        let ids: Vec<String> = got.init_scripts.into_iter().filter_map(&mut id).collect();
        if let Some(clock) = got.clock.and_then(id) {
            self.clock.ids.insert(target.clone(), clock);
        }
        if !ids.is_empty() {
            self.init_ids.insert(target, ids);
        }
        if let Err(e) = self.put_stored_back(page) {
            eprintln!("[browser] a new tab: {e:#}");
        }
    }

    /// Whether a `set …` of this kind (`viewport`, `media`, …) is in force.
    pub fn has_override(&self, kind: &str) -> bool {
        self.overrides.contains_key(kind)
    }

    /// `set device`'s user agent (`None`: `set device off`), in the one
    /// `ua` slot `set ua` writes too, so the last of them is the one every
    /// tab has, open or new.
    pub fn set_device_ua(&mut self, ua: Option<&'static str>) -> Result<()> {
        use crate::emulate::UaStep;
        let call = crate::emulate::AGENT;
        match crate::emulate::device_ua_step(ua, self.ua_by_device) {
            UaStep::Set(ua) => {
                self.set_override("ua", vec![(call, serde_json::json!({ "userAgent": ua }))], vec![])?;
                self.ua_by_device = true;
            }
            // Chrome has no "clear": an empty string restores its own.
            UaStep::Clear => self.set_override("ua", vec![], vec![(call, serde_json::json!({ "userAgent": "" }))])?,
            UaStep::Keep => {}
        }
        Ok(())
    }

    /// `passkey on`: a virtual authenticator with these options in every
    /// tab and in tabs opened later. Turned on again (other options), the
    /// passkeys it held move to the new one.
    pub fn passkeys_on(&mut self, options: serde_json::Value) -> Result<usize> {
        let held = if self.passkeys.options.is_some() { self.passkey_credentials() } else { Vec::new() };
        self.passkeys_off()?;
        self.passkeys.options = Some(options);
        let pages: Vec<Page> = self.pages.clone();
        for page in &pages {
            self.add_authenticator(page, &held)?;
        }
        Ok(held.len())
    }

    /// `passkey off`: the authenticators go, and the passkeys with them.
    pub fn passkeys_off(&mut self) -> Result<()> {
        let timeout = self.timeout(None);
        for page in &self.pages {
            if let Some(id) = self.passkeys.ids.get(page.target_id()) {
                let _ = page.send_cdp(
                    "WebAuthn.removeVirtualAuthenticator",
                    serde_json::json!({ "authenticatorId": id }),
                    timeout,
                );
                let _ = page.send_cdp("WebAuthn.disable", serde_json::json!({}), timeout);
            }
        }
        self.passkeys = Default::default();
        Ok(())
    }

    pub fn passkeys_enabled(&self) -> bool {
        self.passkeys.options.is_some()
    }

    /// The authenticator on `page`, holding `credentials`.
    fn add_authenticator(&mut self, page: &Page, credentials: &[serde_json::Value]) -> Result<()> {
        let Some(options) = self.passkeys.options.clone() else { return Ok(()) };
        let timeout = self.timeout(None);
        page.send_cdp("WebAuthn.enable", serde_json::json!({ "enableUI": false }), timeout)
            .map_err(|e| e.context("WebAuthn.enable"))?;
        let r = page
            .send_cdp("WebAuthn.addVirtualAuthenticator", serde_json::json!({ "options": options }), timeout)
            .map_err(|e| e.context("WebAuthn.addVirtualAuthenticator"))?;
        let id = r["authenticatorId"].as_str().unwrap_or_default().to_string();
        if self.passkeys.unverified {
            page.send_cdp(
                "WebAuthn.setUserVerified",
                serde_json::json!({ "authenticatorId": id, "isUserVerified": false }),
                timeout,
            )?;
        }
        for c in credentials {
            page.send_cdp(
                "WebAuthn.addCredential",
                serde_json::json!({ "authenticatorId": id, "credential": c }),
                timeout,
            )
            .map_err(|e| e.context("WebAuthn.addCredential"))?;
        }
        self.passkeys.ids.insert(page.target_id().to_string(), id);
        Ok(())
    }

    /// A tab the session just got: the authenticator, with the passkeys
    /// the other tabs hold.
    fn apply_passkeys(&mut self, page: &Page, credentials: &[serde_json::Value]) {
        if let Err(e) = self.add_authenticator(page, credentials) {
            eprintln!("[browser] passkeys on a new tab: {e:#}");
        }
    }

    /// Every passkey the session's tabs hold (Chrome's `WebAuthn.Credential`s).
    pub fn passkey_credentials(&self) -> Vec<serde_json::Value> {
        let timeout = self.timeout(None);
        let mut all = Vec::new();
        for page in &self.pages {
            let Some(id) = self.passkeys.ids.get(page.target_id()) else { continue };
            if let Ok(r) =
                page.send_cdp("WebAuthn.getCredentials", serde_json::json!({ "authenticatorId": id }), timeout)
            {
                all.extend(r["credentials"].as_array().cloned().unwrap_or_default());
            }
        }
        crate::passkey::merge(all)
    }

    /// Put these passkeys in every tab's authenticator (one with the same
    /// id is replaced), turning passkeys on first if they are off.
    pub fn passkeys_add(&mut self, credentials: &[serde_json::Value]) -> Result<usize> {
        if self.passkeys.options.is_none() {
            self.passkeys_on(crate::passkey::options(None, true, true)?)?;
        }
        let timeout = self.timeout(None);
        for page in &self.pages {
            let Some(id) = self.passkeys.ids.get(page.target_id()) else { continue };
            for c in credentials {
                let _ = page.send_cdp(
                    "WebAuthn.removeCredential",
                    serde_json::json!({ "authenticatorId": id, "credentialId": c["credentialId"] }),
                    timeout,
                );
                page.send_cdp(
                    "WebAuthn.addCredential",
                    serde_json::json!({ "authenticatorId": id, "credential": c }),
                    timeout,
                )
                .map_err(|e| e.context("passkey: the browser refused the passkey"))?;
            }
        }
        Ok(credentials.len())
    }

    /// Remove one passkey (`id`: Chrome's credential id, base64), or all.
    pub fn passkeys_remove(&mut self, id: Option<&str>) -> Result<()> {
        let timeout = self.timeout(None);
        for page in &self.pages {
            let Some(auth) = self.passkeys.ids.get(page.target_id()) else { continue };
            let r = match id {
                Some(c) => page.send_cdp(
                    "WebAuthn.removeCredential",
                    serde_json::json!({ "authenticatorId": auth, "credentialId": c }),
                    timeout,
                ),
                None => {
                    page.send_cdp("WebAuthn.clearCredentials", serde_json::json!({ "authenticatorId": auth }), timeout)
                }
            };
            // A tab that never had this passkey has nothing to remove.
            if let (Err(e), None) = (r, id) {
                return Err(e.context("passkey clear"));
            }
        }
        Ok(())
    }

    /// `passkey verify on|off`: whether the "person" passes the
    /// authenticator's fingerprint or PIN check.
    pub fn passkeys_verified(&mut self, yes: bool) -> Result<()> {
        let timeout = self.timeout(None);
        for page in &self.pages {
            if let Some(id) = self.passkeys.ids.get(page.target_id()) {
                page.send_cdp(
                    "WebAuthn.setUserVerified",
                    serde_json::json!({ "authenticatorId": id, "isUserVerified": yes }),
                    timeout,
                )?;
            }
        }
        self.passkeys.unverified = !yes;
        Ok(())
    }

    /// One CDP call of a `set` override. A browser that has no
    /// `Network.emulateNetworkConditionsByRule` (-32601) gets
    /// `Network.emulateNetworkConditions` instead, and is not asked the new
    /// way again in this session.
    fn send_override(&self, page: &Page, method: &str, params: &serde_json::Value, timeout: Duration) -> Result<()> {
        use std::sync::atomic::Ordering::Relaxed;
        if method == crate::emulate::BY_RULE {
            let old = || crate::emulate::without_rule(params);
            if self.no_rule_call.load(Relaxed) {
                let (m, p) = old();
                return page.send_cdp(m, p, timeout).map(drop).map_err(|e| e.context(m.to_string()));
            }
            return match page.send_cdp(method, params.clone(), timeout) {
                Ok(_) => Ok(()),
                Err(e) if crate::emulate::method_missing(&format!("{e:#}")) => {
                    self.no_rule_call.store(true, Relaxed);
                    let (m, p) = old();
                    page.send_cdp(m, p, timeout).map(drop).map_err(|e| e.context(m.to_string()))
                }
                Err(e) => Err(e.context(method.to_string())),
            };
        }
        match page.send_cdp(method, params.clone(), timeout) {
            Ok(_) => Ok(()),
            // Such a browser lacks this one too; its `emulateNetworkConditions`
            // already sets `navigator.onLine` and fires the event.
            Err(e) if method == "Network.overrideNetworkState" && crate::emulate::method_missing(&format!("{e:#}")) => {
                Ok(())
            }
            Err(e) => Err(e.context(method.to_string())),
        }
    }

    /// Read a property of the target element (`get`): text, value, attr,
    /// html, outer, box, style, checked.
    pub fn get_prop(
        &self,
        target: &Target,
        what: &str,
        name: Option<&str>,
        timeout_ms: Option<f64>,
    ) -> Result<serde_json::Value> {
        let (wait, timeout) = self.element_budget(timeout_ms);
        self.active_tab().on_element(
            target,
            "get",
            cdp::page_js::GET_EL,
            &[serde_json::json!(what), serde_json::json!(name)],
            wait,
            timeout,
        )
    }

    /// How many elements match a CSS selector (no waiting).
    pub fn count(&self, selector: &str) -> Result<u64> {
        let n: serde_json::Value = self
            .active_tab()
            .evaluate(&format!("{}.all({}).length", cdp::DEEP, serde_json::json!(selector)), self.timeout(None))?;
        Ok(n.as_u64().unwrap_or(0))
    }

    /// An element state (`is`). A missing element is not visible, not
    /// enabled, not checked: false (true for `hidden`), after a short wait.
    pub fn is_state(&self, target: &Target, state: &str, timeout_ms: Option<f64>) -> Result<bool> {
        let (_, timeout) = self.element_budget(timeout_ms);
        let wait = self.timeout(timeout_ms.or(Some(500.0)));
        match self.active_tab().on_element(
            target,
            "is",
            cdp::page_js::IS_EL,
            &[serde_json::json!(state)],
            wait,
            timeout,
        ) {
            Ok(v) => Ok(v.as_bool().unwrap_or(false)),
            Err(e) if format!("{e:#}").contains("no element") => Ok(state == "hidden"),
            Err(e) => Err(e),
        }
    }

    /// Drag `from` onto `to` (see [`cdp::Page::drag`]); waits for any
    /// navigation the drop starts.
    pub fn drag(
        &self,
        from: &Target,
        to: &Target,
        from_at: Option<[f64; 2]>,
        to_at: Option<[f64; 2]>,
        timeout_ms: Option<f64>,
    ) -> Result<serde_json::Value> {
        let (wait, timeout) = self.element_budget(timeout_ms);
        let r = self.active_tab().drag(from, to, from_at, to_at, wait, timeout)?;
        self.settle_for(timeout_ms);
        Ok(r)
    }

    pub fn dblclick(&self, target: &Target, timeout_ms: Option<f64>) -> Result<serde_json::Value> {
        let (wait, timeout) = self.element_budget(timeout_ms);
        let point = self.active_tab().dblclick(target, wait, timeout)?;
        self.settle_for(timeout_ms);
        Ok(point)
    }

    /// The locators that find `target`'s element again (`locate`).
    /// The `ax` ref of the element `target` names now (see [`cdp::Page::element_ref`]).
    pub fn element_ref(&self, target: &Target, timeout_ms: Option<f64>) -> Result<u64> {
        let (wait, timeout) = self.element_budget(timeout_ms);
        self.active_tab().element_ref(target, wait, timeout)
    }

    pub fn locate(&self, target: &Target, timeout_ms: Option<f64>) -> Result<serde_json::Value> {
        let (wait, timeout) = self.element_budget(timeout_ms);
        self.active_tab().locate(target, wait, timeout)
    }

    pub fn focus(&self, target: &Target, timeout_ms: Option<f64>) -> Result<bool> {
        let (wait, timeout) = self.element_budget(timeout_ms);
        let v = self.active_tab().on_element(target, "focus", cdp::page_js::FOCUS_EL, &[], wait, timeout)?;
        Ok(v["took"] == true)
    }

    /// Make a checkbox/radio/switch checked (`want`) by clicking it when it
    /// isn't; fails when the click didn't change it.
    pub fn set_checked(&self, target: &Target, want: bool, timeout_ms: Option<f64>) -> Result<bool> {
        let checked = |s: &Self| -> Result<bool> {
            Ok(s.get_prop(target, "checked", None, timeout_ms)?.as_bool().unwrap_or(false)
                || s.is_state(target, "checked", timeout_ms)?)
        };
        if checked(self)? == want {
            return Ok(false);
        }
        self.click_target(target, &cdp::ClickOptions::default(), timeout_ms)?;
        // A controlled input commits its state after the click returns
        // (a React onChange re-render), so one immediate re-read can call
        // a working click a failure: re-read until it lands or the
        // element's own budget runs out.
        let (wait, _) = self.element_budget(timeout_ms);
        let deadline = std::time::Instant::now() + wait.min(Duration::from_secs(5));
        loop {
            if checked(self)? == want {
                return Ok(true);
            }
            if std::time::Instant::now() >= deadline {
                bail!("clicking it did not {} it", if want { "check" } else { "uncheck" });
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Press or release one key. Like every op that types, it says whether
    /// what it typed is a secret (see [`cdp::Page::key_event`]).
    pub fn key_event(&self, key: &str, down: bool) -> Result<bool> {
        self.active_tab().key_event(key, down, self.timeout(None))
    }

    pub fn insert_text(&self, target: Option<&Target>, text: &str, timeout_ms: Option<f64>) -> Result<bool> {
        let (wait, timeout) = self.element_budget(timeout_ms);
        self.active_tab().insert_text(target, text, wait, timeout)
    }

    /// Run `source` before the page's own scripts in every new document of
    /// every tab (and in the current document right away). Returns how
    /// many scripts are installed.
    pub fn add_init_script(&mut self, source: &str) -> Result<usize> {
        let timeout = self.timeout(None);
        for page in &self.pages {
            let r = page
                .send_cdp(
                    "Page.addScriptToEvaluateOnNewDocument",
                    serde_json::json!({ "source": source, "runImmediately": true }),
                    timeout,
                )
                .map_err(|e| e.context("Page.addScriptToEvaluateOnNewDocument"))?;
            if let Some(id) =
                r.get("identifier").map(|i| i.as_str().map(str::to_string).unwrap_or_else(|| i.to_string()))
            {
                self.init_ids.entry(page.target_id().to_string()).or_default().push(id);
            }
        }
        self.init_scripts.push(source.to_string());
        self.pass_on();
        Ok(self.init_scripts.len())
    }

    /// Every cookie, and the localStorage of each origin open in a tab, as
    /// `{cookies, origins}`: the storage-state shape browser tools commonly
    /// read and write, so a file saved elsewhere loads here and back.
    pub fn storage_state(&self) -> Result<serde_json::Value> {
        self.storage_state_within(self.timeout(None))
    }

    /// [`BrowserSession::storage_state`] with `eval` as the longest it waits
    /// on any one tab (a tab stuck in a dialog or a loop is skipped).
    pub fn storage_state_within(&self, eval: Duration) -> Result<serde_json::Value> {
        self.storage_read_within(eval).map(|r| r.state)
    }

    /// [`BrowserSession::storage_state_within`], saying also which origins
    /// were read (those with an empty localStorage too) and how many tabs
    /// could not be read, so a caller keeping an earlier snapshot can tell
    /// what this one leaves out from what is gone.
    pub fn storage_read_within(&self, eval: Duration) -> Result<StorageRead> {
        let cookies = self.cookies(true, None)?;
        let cookies: Vec<serde_json::Value> = cookies
            .as_array()
            .into_iter()
            .flatten()
            .map(|c| {
                serde_json::json!({
                    "name": c["name"],
                    "value": c["value"],
                    "domain": c["domain"],
                    "path": c["path"],
                    "expires": c.get("expires").cloned().unwrap_or(serde_json::json!(-1)),
                    "httpOnly": c.get("httpOnly").and_then(|v| v.as_bool()).unwrap_or(false),
                    "secure": c.get("secure").and_then(|v| v.as_bool()).unwrap_or(false),
                    "sameSite": c.get("sameSite").and_then(|v| v.as_str()).unwrap_or("Lax"),
                })
            })
            .collect();
        let mut origins: Vec<serde_json::Value> = Vec::new();
        let (mut read, mut unread) = (Vec::new(), Vec::new());
        for (i, page) in self.pages.iter().enumerate() {
            let here = match page.evaluate(STORAGE_HERE, eval) {
                Ok(here) => here,
                Err(e) => {
                    unread.push(format!("tab {i}: {e:#}"));
                    continue;
                }
            };
            let origin = here.get("origin").and_then(|o| o.as_str()).unwrap_or("null");
            if origin == "null" {
                continue;
            }
            if !read.iter().any(|o| o == origin) {
                read.push(origin.to_string());
            }
            let empty = here.get("localStorage").and_then(|l| l.as_array()).is_none_or(Vec::is_empty);
            if empty || origins.iter().any(|o| o["origin"] == origin) {
                continue;
            }
            origins.push(here);
        }
        let mut state = serde_json::json!({ "cookies": cookies, "origins": origins });
        // Passkeys the tabs hold, private keys included, as Playwright's
        // `storageState({ credentials: true })` keeps them.
        let passkeys = self.passkey_credentials();
        if !passkeys.is_empty() {
            state["credentials"] = serde_json::json!(passkeys
                .iter()
                .filter_map(|c| crate::passkey::to_portable(c).ok())
                .collect::<Vec<_>>());
        }
        Ok(StorageRead { state, read, unread })
    }

    /// [`Self::storage_state`], and the localStorage of the sites this
    /// session has been on that no tab shows now. Also returns the sites
    /// whose localStorage is not in it.
    pub fn storage_state_whole(&self) -> Result<(StorageRead, Vec<String>)> {
        let shared = self.browser.shared();
        let mut whole = self.storage_read_within(self.timeout(None))?;
        let mut rest = shared.sites_been(&self.scope());
        rest.retain(|site| !whole.read.contains(site));
        let left_out = if rest.is_empty() { rest } else { self.read_sites(&mut whole, rest) };
        // What a file said of a site wins over what the session had there,
        // as it will on the site's next page.
        for (site, items) in shared.stored_waiting(&self.scope()) {
            let origins = whole.state["origins"].as_array_mut().context("no origins")?;
            let at = origins.iter().position(|o| o["origin"] == site.as_str()).unwrap_or(origins.len());
            if at == origins.len() {
                origins.push(serde_json::json!({ "origin": site, "localStorage": [] }));
            }
            let has = origins[at]["localStorage"].as_array_mut().context("no localStorage")?;
            for item in items.as_array().into_iter().flatten() {
                has.retain(|old| old["name"] != item["name"]);
                has.push(item.clone());
            }
        }
        Ok((whole, left_out))
    }

    /// The localStorage of `sites` into `whole`, read in a tab of its own in
    /// the background. That tab gets an empty page for each site, so no site
    /// hears of it. Returns those it could not read: all of them where a
    /// session has one tab, and in a browser a person may be using.
    fn read_sites(&self, whole: &mut StorageRead, sites: Vec<String>) -> Vec<String> {
        let shared = self.browser.shared();
        if shared.is_single_target() || self.is_electron() || self.persons_browser() {
            return sites;
        }
        let timeout = self.timeout(None);
        let until = Instant::now() + timeout;
        let Ok(page) = self.browser.new_background_page(self.context.as_deref()) else { return sites };
        shared.empty_pages.lock().unwrap().insert(page.session_id().to_string());
        let empty = page.send("Fetch.enable", serde_json::json!({ "patterns": [{ "urlPattern": "*" }] }), timeout);
        // A site's own worker would answer in place of the empty page.
        let _ = page.send("Network.setBypassServiceWorker", serde_json::json!({ "bypass": true }), timeout);
        let read = |site: &String| {
            empty.as_ref().ok()?;
            let left = until.checked_duration_since(Instant::now())?.min(Duration::from_secs(5));
            let end = Instant::now() + left;
            page.send("Page.navigate", serde_json::json!({ "url": format!("{site}/") }), left).ok()?;
            while Instant::now() < end {
                let here = page.evaluate(STORAGE_HERE, left).unwrap_or_default();
                if here["origin"] == site.as_str() {
                    return Some(here);
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            None
        };
        let mut left_out = Vec::new();
        for site in sites {
            let Some(here) = read(&site) else {
                left_out.push(site);
                continue;
            };
            let holds = here["localStorage"].as_array().is_some_and(|items| !items.is_empty());
            if let Some(origins) = whole.state["origins"].as_array_mut().filter(|_| holds) {
                origins.push(here);
            }
            whole.read.push(site);
        }
        let _ = page.close_target(timeout);
        shared.empty_pages.lock().unwrap().remove(page.session_id());
        left_out
    }

    /// Put a [`BrowserSession::storage_state`] file back: its cookies and its
    /// passkeys (`credentials`) now, and each site's localStorage into the
    /// tabs that are on it, or into its next page (`put_stored_back`). What
    /// it says of a site replaces what an earlier one said. Returns how many
    /// cookies, sites and passkeys it read.
    pub fn load_storage_state(&mut self, state: &serde_json::Value) -> Result<(usize, usize, usize)> {
        let cookies = state.get("cookies").and_then(|c| c.as_array()).cloned().unwrap_or_default();
        for c in &cookies {
            let mut p = serde_json::json!({
                "name": c["name"],
                "value": c["value"],
                "domain": c["domain"],
                "path": c.get("path").cloned().unwrap_or(serde_json::json!("/")),
            });
            for key in ["httpOnly", "secure", "sameSite"] {
                if let Some(v) = c.get(key) {
                    p[key] = v.clone();
                }
            }
            if let Some(e) = c.get("expires").and_then(|e| e.as_f64()).filter(|e| *e > 0.0) {
                p["expires"] = serde_json::json!(e);
            }
            self.set_cookie(p).with_context(|| format!("state load: cookie {}", c["name"]))?;
        }
        let origins = state.get("origins").and_then(|o| o.as_array()).cloned().unwrap_or_default();
        if !origins.is_empty() {
            self.browser.remove_scripts(self.browser.shared().store(&self.scope(), &origins));
            let pages = std::mem::take(&mut self.pages);
            let put = pages.iter().try_for_each(|page| self.put_stored_back(page));
            self.pages = pages;
            self.pass_on();
            put?;
        }
        // Passkeys: the authenticator is on from here, holding them.
        let passkeys = match state.get("credentials") {
            Some(serde_json::Value::Array(list)) if !list.is_empty() => {
                let creds = crate::passkey::read_file(state).context("state load: credentials")?;
                self.passkeys_add(&creds)?
            }
            _ => 0,
        };
        Ok((cookies.len(), origins.len(), passkeys))
    }

    /// What tabs were read to hold is what a new browser gets of it, not
    /// what a storage state once said ([`cdp::Shared::stored_holds`]).
    pub fn stored_holds(&self, read: &StorageRead) {
        let origins = read.state["origins"].as_array().map_or(&[][..], Vec::as_slice);
        self.browser.shared().stored_holds(&self.scope(), &read.read, origins);
    }

    /// Stored localStorage ([`cdp::Shared::stored`]) into `page`: into the
    /// document it has, and by a script into the first one of each other
    /// site. As with its cookies, what was loaded wins over what the
    /// session had there; other items stay. A frame inside another page can
    /// load many times before its site has a page, so there an item the
    /// frame has is the newer one, and is kept.
    fn put_stored_back(&self, page: &Page) -> Result<()> {
        let (timeout, scope, shared) = (self.timeout(None), self.scope(), self.browser.shared());
        let sites = shared.stored_scripts(&scope, page.session_id());
        if sites.is_empty() {
            return Ok(());
        }
        let scripts = sites.iter().map(|(_, source)| serde_json::json!({ "source": source, "runImmediately": true }));
        let added = page.send_all("Page.addScriptToEvaluateOnNewDocument", scripts, timeout);
        let mut failed = None;
        for ((origin, _), added) in sites.iter().zip(added) {
            let id = match added {
                Ok(added) => added["identifier"].as_str().unwrap_or_default().to_string(),
                Err(e) => {
                    failed = Some(e);
                    continue;
                }
            };
            let script = (page.session_id().to_string(), id);
            self.browser.remove_scripts(shared.stored_script_is_in(&scope, origin, script));
        }
        // The site this tab is on has its page already.
        let here = "(() => { try { localStorage.length; return location.origin; } catch (e) { return ''; } })()";
        let here = page.evaluate(here, timeout).unwrap_or_default();
        self.browser.remove_scripts(shared.stored_is_back(&scope, here.as_str().unwrap_or_default()));
        failed.map_or(Ok(()), |e| Err(e.context("the stored localStorage")))
    }

    /// Remove every `init-script`; returns how many there were.
    pub fn clear_init_scripts(&mut self) -> usize {
        let timeout = self.timeout(None);
        for page in &self.pages {
            for id in self.init_ids.remove(page.target_id()).unwrap_or_default() {
                let _ = page.send_cdp(
                    "Page.removeScriptToEvaluateOnNewDocument",
                    serde_json::json!({ "identifier": id }),
                    timeout,
                );
            }
        }
        self.init_ids.clear();
        let removed = std::mem::take(&mut self.init_scripts).len();
        self.pass_on();
        removed
    }

    pub fn init_scripts(&self) -> &[String] {
        &self.init_scripts
    }

    fn apply_init_scripts(&mut self, page: &Page) {
        let timeout = self.timeout(None);
        if let Err(e) = self.put_stored_back(page) {
            eprintln!("[browser] a new tab: {e:#}");
        }
        for source in &self.init_scripts {
            match page.send_cdp(
                "Page.addScriptToEvaluateOnNewDocument",
                serde_json::json!({ "source": source, "runImmediately": true }),
                timeout,
            ) {
                Ok(r) => {
                    if let Some(id) = r.get("identifier").and_then(|i| i.as_str()) {
                        self.init_ids.entry(page.target_id().to_string()).or_default().push(id.to_string());
                    }
                }
                Err(e) => eprintln!("[browser] init-script on a new tab: {e:#}"),
            }
        }
        if let Some(cfg) = self.clock.cfg.clone() {
            self.add_clock_script(page, &cfg, true);
        }
    }

    /// The clock's script in `page`'s later documents (and, `now`, its
    /// documents open now).
    fn add_clock_script(&mut self, page: &Page, cfg: &serde_json::Value, now: bool) {
        let source = crate::clock::install_script(cfg);
        match page.send_cdp(
            "Page.addScriptToEvaluateOnNewDocument",
            serde_json::json!({ "source": source, "runImmediately": now }),
            self.timeout(None),
        ) {
            Ok(r) => {
                if let Some(id) = r.get("identifier").and_then(|i| i.as_str()) {
                    self.clock.ids.insert(page.target_id().to_string(), id.to_string());
                }
            }
            Err(e) => eprintln!("[browser] clock on a tab: {e:#}"),
        }
    }

    /// Replace the clock's script in every tab: `cfg` starts it in each
    /// later document; none removes it.
    fn put_clock(&mut self, cfg: Option<serde_json::Value>, now: bool) {
        let timeout = self.timeout(None);
        for page in &self.pages {
            if let Some(id) = self.clock.ids.remove(page.target_id()) {
                let _ = page.send_cdp(
                    "Page.removeScriptToEvaluateOnNewDocument",
                    serde_json::json!({ "identifier": id }),
                    timeout,
                );
            }
        }
        self.clock = Clock { cfg: cfg.clone(), ids: Default::default() };
        if let Some(cfg) = cfg {
            let pages = std::mem::take(&mut self.pages);
            for page in &pages {
                self.add_clock_script(page, &cfg, now);
            }
            self.pages = pages;
        }
        self.pass_on();
    }

    /// `screencast start <dir>` (see [`crate::screencast`]): record the
    /// active tab, and the tab the session acts on after it.
    pub fn screencast_start(
        &self,
        dir: &std::path::Path,
        opts: crate::screencast::Options,
    ) -> Result<serde_json::Value> {
        if self.lightpanda {
            bail!("screencast: Lightpanda draws no pixels; record on Chrome");
        }
        let mut slot = self.screencast.lock().unwrap();
        if let Some(r) = slot.as_ref() {
            bail!("screencast: already recording into {}; `screencast stop` first", r.dir().display());
        }
        let page = self.active_tab();
        let drawn = page.is_hidden().then(|| page.draw());
        // It begins with what the command before it did.
        page.wait_shown();
        let (runtime, client, session) = (page.runtime(), page.client(), page.session_id());
        let r = crate::screencast::Recording::start(runtime, client, session, drawn, dir, opts)?;
        *slot = Some(r);
        Ok(serde_json::json!({ "screencast": dir.display().to_string(), "recording": self.url() }))
    }

    /// Have what the recorded tab shows now, before the recording stops or
    /// leaves it: what the last command did is part of it.
    pub fn screencast_look(&self) {
        let mut slot = self.screencast.lock().unwrap_or_else(|e| e.into_inner());
        let Some(r) = slot.as_mut() else { return };
        let Some(page) = self.pages.iter().find(|p| r.session_id() == Some(p.session_id())) else { return };
        if r.hidden() {
            // By the tab in front of it, which the session has gone on to.
            if page.session_id() != self.active_tab().session_id() {
                return;
            }
            r.draw(page.draw());
        }
        page.wait_shown();
        r.look();
    }

    /// `screencast stop`: the recording's frames and its player.
    pub fn screencast_stop(&self) -> Result<serde_json::Value> {
        self.screencast_look();
        match self.screencast.lock().unwrap().take() {
            Some(r) => r.stop(),
            None => bail!("screencast: nothing is recording; `screencast start <dir>` first"),
        }
    }

    /// A recording goes on in the tab the session acts on now, hidden or not.
    pub fn screencast_follow(&self) {
        if self.pages.is_empty() {
            return;
        }
        let page = self.active_tab();
        let (moves, hidden) = match self.screencast.lock().unwrap().as_ref() {
            Some(r) => (r.session_id() != Some(page.session_id()), r.hidden()),
            None => return,
        };
        if moves || hidden {
            self.screencast_look();
        }
        if !moves {
            return;
        }
        let drawn = page.is_hidden().then(|| page.draw());
        let mut slot = self.screencast.lock().unwrap();
        let Some(r) = slot.as_mut() else { return };
        if let Err(e) = r.follow(page.session_id(), drawn) {
            eprintln!("[browser] screencast in the new tab: {e:#}");
        }
    }

    /// `clock …` (see [`crate::clock`]): done in the document of every tab
    /// now, and carried into every document opened later. Answers the
    /// active tab's clock.
    pub fn clock(&mut self, op: &crate::clock::Op) -> Result<serde_json::Value> {
        use crate::clock::Op;
        let real_ms = || {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as f64)
                .unwrap_or(0.0)
        };
        let timeout = self.timeout(None);
        let expr = match op {
            Op::Install { time, paused } => {
                let now = real_ms();
                crate::clock::install_script(
                    &serde_json::json!({ "time": time, "now": now, "at": now, "paused": paused }),
                )
            }
            Op::Uninstall => {
                let had = self.clock.cfg.is_some();
                self.put_clock(None, false);
                return Ok(serde_json::json!({
                    "clock": if had { "uninstalled: documents opened from now on keep real time (an open one keeps its clock until it reloads)" } else { "none installed" }
                }));
            }
            other => {
                if self.clock.cfg.is_none() {
                    bail!("clock: no clock in this session yet: `clock install [--time <t>] [--paused]` first");
                }
                let call = other.call().unwrap_or_default();
                format!("(() => window.__nvClock ? window.__nvClock.{call} : null)()")
            }
        };
        let active = self.active;
        let mut answer = serde_json::Value::Null;
        for (i, page) in self.pages.iter().enumerate() {
            match page.evaluate(&expr, timeout) {
                Ok(v) if i == active => answer = v,
                Ok(_) => {}
                Err(e) if i == active => return Err(e.context("clock")),
                Err(e) => eprintln!("[browser] clock in another tab: {e:#}"),
            }
        }
        if answer.is_null() {
            bail!("clock: the current page has no clock: it was open before `clock install` reached it; reload it");
        }
        if !matches!(op, Op::Show) {
            // Later documents go on from where this one is.
            let cfg = serde_json::json!({ "now": answer["now"], "at": real_ms(), "paused": answer["paused"] });
            self.put_clock(Some(cfg), matches!(op, Op::Install { .. }));
        }
        Ok(answer)
    }

    /// The key of this session's routes, credentials and dialog answer:
    /// its browser context ("" for the default one). Other sessions on the
    /// same browser (forks) have their own.
    fn scope(&self) -> String {
        self.context.clone().unwrap_or_default()
    }

    /// Add a `route` rule (a rule with the same pattern is replaced).
    pub fn add_route(&mut self, route: cdp::Route) -> Result<()> {
        {
            let mut all = self.browser.shared().routes.lock().unwrap();
            let routes = all.entry(self.scope()).or_default();
            routes.retain(|r| r.pattern != route.pattern);
            routes.push(route);
        }
        self.sync_fetch()
    }

    /// Set this session's domain allowlist: every tab's requests to other
    /// hosts are refused at the Fetch request stage, before any route
    /// rule. On failure the policy is not left half-installed: it is
    /// removed again and the Fetch override recomputed without it.
    pub fn set_allow_domains(&mut self, mut policy: DomainPolicy) -> Result<()> {
        policy.closed = !policy.docs_only && self.hold == Hold::Network;
        self.browser.shared().set_allow_policy(&self.scope(), Some(policy));
        if let Err(e) = self.sync_fetch().and_then(|()| self.intercept_popups()) {
            self.browser.shared().set_allow_policy(&self.scope(), None);
            let _ = self.sync_fetch();
            return Err(e);
        }
        Ok(())
    }

    /// This session, held to `list`, if there is one: what a launch hands
    /// over, for a new session and for one that goes on in another browser
    /// (`show`, `hide`, a crash). A browser that can't be held to it is
    /// closed, not used without.
    pub fn with_allow_domains(mut self, list: Option<&DomainPolicy>) -> Result<Self> {
        if let Some(list) = list {
            if let Err(e) = self.set_allow_domains(list.clone()) {
                self.close();
                return Err(e.context("could not install --allow-domains"));
            }
        }
        Ok(self)
    }

    /// The session's list (`--allow-domains`), if it has one.
    pub fn allow_policy(&self) -> Option<DomainPolicy> {
        self.browser.shared().allow_policy(&self.scope())
    }

    /// The list this session's browser contexts are closed to, if they are.
    fn closed_to(&self) -> Option<DomainPolicy> {
        self.allow_policy().filter(|list| list.closed)
    }

    /// The allowlist's pause at the browser, for the requests no tab's own
    /// interception sees: a popup's first ones (window.open, target=_blank),
    /// before navigera has attached to it. Lightpanda has no such pause:
    /// 1.0.8 opens popups as frames of the tab, which its interception
    /// covers; from 1.0.9 a popup is a page of its own, whose first request
    /// goes out unchecked (the watcher closes one the allowlist refuses).
    fn intercept_popups(&self) -> Result<()> {
        if self.browser.shared().is_single_target() {
            return Ok(());
        }
        self.browser.intercept_all(self.is_shared())
    }

    /// Whether the session's `--allow-domains` policy lets a request go to
    /// `url` (always, without one).
    pub fn allows_request(&self, url: &str) -> bool {
        self.allow_policy().is_none_or(|p| p.allows_url(url))
    }

    /// The op time limit, for a request navigera makes itself.
    pub fn op_timeout(&self) -> Duration {
        self.timeout(None)
    }

    /// The session's allowlist, as every report of its state has it: its
    /// entries, whether only top-level navigation is checked, and the hosts
    /// it refused, if any.
    pub fn allow_status(&self) -> Option<serde_json::Value> {
        let policy = self.allow_policy()?;
        let denied = self.browser.shared().denied_summary(&self.scope());
        Some(serde_json::json!({
            "entries": policy.display_entries(),
            "docs_only": policy.docs_only,
            "denied": denied.iter().map(|(h, n)| serde_json::json!({ "host": h, "count": n })).collect::<Vec<_>>(),
        }))
    }

    /// Why a strict list covers only the requests Chrome shows navigera
    /// here, where it does not cover everything the session sends.
    pub fn list_covers_requests_only(&self) -> Option<&str> {
        let strict = self.allow_policy().is_some_and(|list| !list.docs_only);
        match &self.hold {
            Hold::Requests(why) if strict => Some(why),
            _ => None,
        }
    }

    /// Remove the rule for `pattern`, or every rule; returns how many went.
    pub fn remove_routes(&mut self, pattern: Option<&str>) -> Result<usize> {
        let removed = {
            let mut all = self.browser.shared().routes.lock().unwrap();
            let routes = all.entry(self.scope()).or_default();
            let before = routes.len();
            routes.retain(|r| pattern.is_some_and(|p| r.pattern != p));
            before - routes.len()
        };
        self.sync_fetch()?;
        Ok(removed)
    }

    pub fn routes(&self) -> Vec<cdp::Route> {
        self.browser.shared().routes.lock().unwrap().get(&self.scope()).cloned().unwrap_or_default()
    }

    /// The name and password for any site that asks (`None`: no more
    /// answers). True when the browser goes on with one it was given.
    pub fn set_credentials(&mut self, credentials: Option<(String, String)>) -> Result<bool> {
        let shared = self.browser.shared();
        let asks = shared.asks();
        let keeps = {
            let mut all = shared.logins.lock().unwrap();
            let logins = all.entry(self.scope()).or_default();
            match credentials {
                Some(_) if asks == Asks::Never => bail!(
                    "{} does not say when a site asks: name the site too, `set credentials <user> <password> <site>`",
                    shared.engine_name()
                ),
                Some((user, password)) => {
                    logins.give(None, Login { user, password });
                    false
                }
                None => logins.stop(asks),
            }
        };
        self.sync_fetch()?;
        Ok(keeps)
    }

    /// The name and password for one site ([`crate::signin::site`]).
    pub fn sign_in(&mut self, site: &str, login: Login) -> Result<()> {
        let shared = self.browser.shared();
        let news = {
            let mut all = shared.logins.lock().unwrap();
            all.entry(self.scope()).or_default().give(Some(site), login)
        };
        if news {
            self.sync_fetch()?;
        }
        Ok(())
    }

    /// Fetch interception on every tab ([`cdp::Shared::fetch_params`]).
    fn sync_fetch(&mut self) -> Result<()> {
        let Some(enable) = self.browser.shared().fetch_params(&self.scope()) else {
            return self.set_override("fetch", vec![], vec![("Fetch.disable", serde_json::json!({}))]);
        };
        self.set_override("fetch", vec![("Fetch.enable", enable)], vec![])
    }

    /// `set geo`'s permission (geolocation) for every origin, in this
    /// session's browser context. None in a browser a person may be using
    /// ([`Self::persons_browser`]): a permission is the browser context's,
    /// so every site in their own tabs could read where they are. False
    /// when it was not granted for that reason.
    pub fn grant(&mut self, permission: &'static str) -> bool {
        if self.persons_browser() {
            return false;
        }
        if self.browser.grant_permission(permission, self.context.as_deref()).is_ok() {
            self.granted.insert(permission);
        }
        true
    }

    /// `set geo off`: a permission [`Self::grant`] gave goes back to asking,
    /// so a page cannot read the browser's own position without a prompt.
    pub fn ungrant(&mut self, permission: &str) {
        if self.granted.remove(permission) {
            let _ = self.browser.set_permission(permission, "prompt", self.context.as_deref());
        }
    }

    /// Set browser permissions for this session's pages (`granted`, `denied`
    /// or `prompt`, the browser's own names, see `emulate::permission_names`).
    /// A permission set so is no longer `set geo`'s to take back.
    pub fn set_permissions(&mut self, setting: &str, names: &[&str]) -> Result<()> {
        for name in names {
            self.browser.set_permission(name, setting, self.context.as_deref())?;
            self.granted.remove(*name);
        }
        Ok(())
    }

    fn apply_overrides(&self, page: &Page) {
        let timeout = self.timeout(None);
        for calls in self.overrides.values() {
            for (method, params) in calls {
                if let Err(e) = self.send_override(page, method, params, timeout) {
                    eprintln!("[browser] {method} on a new tab: {e:#}");
                }
            }
        }
    }

    /// `navigera cdp`: a raw command on the active tab (the browser's own
    /// connection with `browser`), then the events `listen` names; see
    /// [`Page::raw_cdp`].
    #[allow(clippy::too_many_arguments)]
    pub fn raw_cdp(
        &self,
        method: Option<&str>,
        params: serde_json::Value,
        browser: bool,
        listen: &[String],
        wait: Duration,
        max_events: usize,
        timeout: Duration,
    ) -> Result<cdp::RawCdp> {
        self.active_tab().raw_cdp(method, params, browser, listen, wait, max_events, timeout)
    }

    /// The running browser's own protocol, as its DevTools HTTP server
    /// serves it (`/json/protocol`): every domain, command, event and type
    /// this very version has.
    ///
    /// A browser driven over a pipe (the shared headless browser) has no
    /// such server: its executable is started once more, headless with a
    /// port, for as long as reading the protocol takes (about half a
    /// second), and the answer kept for this process, by executable and
    /// version. Nothing is written to disk.
    pub fn cdp_protocol(&self) -> Result<std::sync::Arc<serde_json::Value>> {
        use std::collections::HashMap;
        use std::sync::{Arc, Mutex, OnceLock};
        static READ: OnceLock<Mutex<HashMap<String, Arc<serde_json::Value>>>> = OnceLock::new();
        let ws = self.endpoint();
        if let Some((host, port)) = devtools_http(&ws) {
            return read_protocol(&host, port).map(Arc::new);
        }
        let exe = self.executable().to_string();
        if exe.is_empty() || self.is_lightpanda() || self.is_electron() || self.is_attached() {
            bail!(
                "this session's browser serves no DevTools HTTP server to read the protocol from ({}); `cdp <Domain.method>` still works",
                crate::cdp::attach::shown(&ws)
            );
        }
        let key = format!("{exe}\n{}", self.browser.product().unwrap_or_default());
        let read = READ.get_or_init(Mutex::default);
        if let Some(p) = read.lock().unwrap().get(&key) {
            return Ok(p.clone());
        }
        // Launched as navigera launches any Chrome (its flags, and the
        // `--no-sandbox` fallback where the sandbox cannot start: a bare
        // launch dies there, as on Ubuntu runners), over a port.
        let (probe, _) = launch_chrome(self.browser.handle(), true, false, Some(&exe), "port", Codec::Json)
            .context("starting the session's browser once more, with a port, to read its protocol")?;
        let answer = devtools_http(probe.ws_url())
            .ok_or_else(|| anyhow::anyhow!("the second browser gave no DevTools port ({})", probe.ws_url()))
            .and_then(|(host, port)| read_protocol(&host, port));
        probe.close();
        let protocol = Arc::new(answer?);
        read.lock().unwrap().insert(key, protocol.clone());
        Ok(protocol)
    }

    /// Whether this session has a domain allowlist (`--allow-domains`).
    pub fn has_allow_domains(&self) -> bool {
        self.allow_policy().is_some()
    }

    /// Cookies the current page sends (`url`: that URL's), or every cookie.
    pub fn cookies(&self, all: bool, url: Option<&str>) -> Result<serde_json::Value> {
        let tab = self.active_tab();
        let r = if all {
            // After `reset` (or in a fork) the tabs live in a context of
            // their own: its cookies, not the default context's.
            match &self.context {
                Some(c) => self.browser.context_cookies(Some(c))?,
                None => tab.send_cdp("Storage.getCookies", serde_json::json!({}), self.timeout(None))?,
            }
        } else {
            let urls = vec![url.map(str::to_string).unwrap_or_else(|| self.url())];
            tab.send_cdp("Network.getCookies", serde_json::json!({ "urls": urls }), self.timeout(None))?
        };
        Ok(r.get("cookies").cloned().unwrap_or_else(|| serde_json::json!([])))
    }

    /// `Network.setCookie` with these parameters.
    pub fn set_cookie(&self, cookie: serde_json::Value) -> Result<()> {
        let r = self.active_tab().send_cdp("Network.setCookie", cookie, self.timeout(None))?;
        if r.get("success").and_then(|v| v.as_bool()) == Some(false) {
            bail!("the browser refused the cookie (check the domain/url, and Secure for SameSite=None)");
        }
        Ok(())
    }

    pub fn delete_cookies(&self, params: serde_json::Value) -> Result<()> {
        self.active_tab().send_cdp("Network.deleteCookies", params, self.timeout(None)).map(|_| ())
    }

    pub fn clear_cookies(&self) -> Result<()> {
        self.active_tab().send_cdp("Network.clearBrowserCookies", serde_json::json!({}), self.timeout(None)).map(|_| ())
    }

    /// The active tab printed to PDF.
    pub fn pdf(&self, landscape: bool, background: bool) -> Result<Vec<u8>> {
        use base64::Engine as _;
        let r = self.active_tab().send_cdp(
            "Page.printToPDF",
            serde_json::json!({ "landscape": landscape, "printBackground": background }),
            self.timeout(None).max(Duration::from_secs(60)),
        )?;
        let data =
            r.get("data").and_then(|d| d.as_str()).ok_or_else(|| anyhow::anyhow!("printToPDF returned no data"))?;
        Ok(base64::engine::general_purpose::STANDARD.decode(data)?)
    }

    /// Uncaught exceptions in the active tab not reported yet.
    pub fn take_exceptions(&self) -> Vec<String> {
        self.browser.caught_up();
        self.browser.shared().logs.lock().unwrap().take_exceptions(self.active_tab().session_id())
    }

    /// Dialogs answered since the last call (`{type, message, accepted}`).
    pub fn take_dialogs(&self) -> Vec<serde_json::Value> {
        self.browser.caught_up();
        self.browser.shared().take_dialogs(&self.scope())
    }

    /// How future `alert`/`confirm`/`prompt` dialogs in this session's tabs
    /// are answered.
    pub fn set_dialog_policy(&self, accept: bool, prompt_text: Option<String>) {
        self.browser.set_dialog_policy(&self.scope(), DialogPolicy { accept, prompt_text });
    }

    /// Wait for a navigation an earlier action started in the active tab.
    /// Never fails: after the full navigation timeout the load is
    /// abandoned (later ops don't wait on it again) and the op goes on with
    /// whatever document is there. Returns true when the tab settled.
    pub fn settle(&self) -> bool {
        self.settle_within(self.timeout(None))
    }

    /// [`BrowserSession::settle`] bounded by `budget` (an op's own
    /// timeout). Only a wait that used the whole navigation timeout marks
    /// the load abandoned: the ops after it wait a little more (the page may
    /// just be slow), not that long again. A shorter budget leaves the load
    /// for the next op.
    pub fn settle_within(&self, budget: Duration) -> bool {
        self.settle_again(budget, budget.min(cdp::STALLED_WAIT))
    }

    /// [`Self::settle`] before an op, for as long as the op's own
    /// `timeout_ms` says if it gave one, an abandoned load too.
    pub fn settle_before(&self, timeout_ms: Option<f64>) -> bool {
        let budget = self.timeout(timeout_ms);
        self.settle_again(budget, if timeout_ms.is_some() { budget } else { budget.min(cdp::STALLED_WAIT) })
    }

    /// Up to `budget`, or `again` for a load that was abandoned.
    fn settle_again(&self, budget: Duration, again: Duration) -> bool {
        // A navigation the last command started may already be reported
        // (Lightpanda sends it before the command's response), or be
        // reported only once the engine handles another message (one a
        // script scheduled): ask for that message, then let the watcher
        // record what came before deciding there is nothing to wait for.
        self.active_tab().flush_events(Duration::from_millis(500));
        self.browser.caught_up();
        let tab = self.active_tab();
        let key = (tab.target_id().to_string(), tab.nav_generation());
        if self.abandoned.lock().ok().is_some_and(|a| a.as_ref() == Some(&key)) {
            return tab.holds_back() && tab.settle(again).is_ok();
        }
        if tab.settle(budget).is_ok() {
            return true;
        }
        if budget.as_secs_f64() * 1000.0 >= self.timeout_ms {
            if let Ok(mut a) = self.abandoned.lock() {
                *a = Some(key);
            }
        }
        false
    }

    /// Settle after an action: up to the op's own `timeout_ms` if it gave
    /// one, else the navigation timeout.
    fn settle_for(&self, timeout_ms: Option<f64>) -> bool {
        self.settle_within(self.timeout(timeout_ms))
    }

    /// Let fetch/XHR data the active tab is loading arrive before a read
    /// (see [`Page::network_quiet`]).
    pub fn network_quiet(&self, quiet: Duration, max: Duration) -> bool {
        self.active_tab().network_quiet(quiet, max)
    }

    /// [`Page::network_quiet_waited`]: also how long the wait took.
    pub fn network_quiet_waited(&self, quiet: Duration, max: Duration) -> (bool, Duration) {
        self.active_tab().network_quiet_waited(quiet, max)
    }

    /// [`Page::placeholder_wait`] on the active tab.
    pub fn placeholder_wait(&self, max: Duration) -> (bool, Duration) {
        self.active_tab().placeholder_wait(max)
    }

    /// [`Page::given_up`] on the active tab.
    pub fn given_up(&self, placeholder: bool, waited: cdp::Waited) -> Vec<(String, Duration)> {
        self.active_tab().given_up(placeholder, waited)
    }

    /// [`Page::late_answer`] on the active tab.
    pub fn late_answer(&self, since: Option<std::time::Instant>) -> Duration {
        self.active_tab().late_answer(since)
    }

    /// [`cdp::Page::slow_answer_settled`] on the active tab.
    pub fn slow_answer_settled(&self, quiet: Duration, max: Duration) -> (bool, Duration) {
        self.active_tab().slow_answer_settled(quiet, max)
    }

    /// [`cdp::Page::pictures`] on the active tab.
    pub fn pictures(&self) -> Vec<String> {
        self.active_tab().pictures()
    }

    /// [`cdp::Page::wait_answered`] on the active tab.
    pub fn wait_answered(&self) {
        self.active_tab().wait_answered();
    }

    /// [`Page::action_settle_wait`] on the active tab, for its document
    /// `document`.
    pub fn action_settle_wait(&self, quiet: Duration, max: Duration, document: u64) -> (bool, Duration) {
        self.active_tab().action_settle_wait(quiet, max, document)
    }

    /// [`Page::quiet_or_left`] on the active tab, for its document
    /// `document`.
    pub fn quiet_or_left(&self, quiet: Duration, max: Duration, document: u64) -> (bool, Duration) {
        self.active_tab().quiet_or_left(quiet, max, Some(document))
    }

    /// Whether the next snapshot may skip the quiet wait (a `wait`
    /// already synced with the active tab, no request since).
    pub fn quiet_synced(&self) -> bool {
        self.active_tab().quiet_synced()
    }

    /// The element a stale ref stood for, found again after a re-render
    /// (see [`crate::cdp::Page::refind`]): the new ref and how it reads.
    pub fn refind(&self, node: u64) -> Option<(u64, String)> {
        self.active_tab().refind(node, self.timeout(None))
    }

    /// An action is about to run on the active tab.
    pub fn mark_action(&self) {
        self.active_tab().mark_action();
    }

    /// [`cdp::Page::mark_action_pipelined`] on the active tab.
    pub fn mark_action_pipelined(&self) {
        self.active_tab().mark_action_pipelined();
    }

    /// [`cdp::Page::mark_action_posted`] on the active tab.
    pub fn mark_action_posted(&self) {
        self.active_tab().mark_action_posted();
    }

    /// [`cdp::Page::want_tail`] on the active tab: the command about to run
    /// may read the URL, the title and what `also` gives with its last look
    /// (None: it reads none of them).
    pub fn want_tail(&self, also: Option<&'static str>) {
        match also {
            Some(also) => self.active_tab().want_tail(also),
            None => drop(self.active_tab().take_tail()),
        }
    }

    /// [`cdp::Page::take_tail`] on the active tab: the URL, the title and
    /// what `also` gave, as [`Self::url_title_and`] would read them now.
    pub fn take_tail(&self) -> Option<(String, String, Option<serde_json::Value>, Option<crate::docstatus::Doc>)> {
        let v = self.active_tab().take_tail()?;
        Some(Self::tail_parts(&v))
    }

    /// [`cdp::Page::settle_unhook`] on the active tab.
    pub fn settle_unhook(&self) {
        self.active_tab().settle_unhook();
    }

    /// The agent acted, navigated or chose a tab: from now on a window an
    /// Electron app opens becomes the session's tab, as the agent's doing
    /// (see [`BrowserSession::sync_tabs`]).
    pub fn mark_steered(&self) {
        self.steered.store(true, std::sync::atomic::Ordering::Relaxed);
    }

    /// The last action's own requests have started on the active tab, with
    /// no navigation since.
    pub fn action_traffic_seen(&self) -> bool {
        self.active_tab().action_traffic_seen()
    }

    /// [`Self::action_traffic_seen`] once the action's own requests can
    /// have shown: after one turn of the page's event loop (handlers,
    /// their microtasks and zero-delay timers have run, see
    /// [`cdp::Page::event_loop_turn`]) and the event watcher has caught up
    /// with what arrived before it. About a millisecond, where a fixed wait
    /// for a request that never comes cost every action `grace`; the fixed
    /// wait is kept for a page that can't run the turn.
    pub fn action_traffic_settled(&self, grace: Duration) -> bool {
        if self.action_traffic_seen() {
            return true;
        }
        if !self.active_tab().event_loop_turn(grace) {
            return self.action_traffic_within(grace);
        }
        self.browser.caught_up();
        self.action_traffic_seen()
    }

    /// [`cdp::Page::turn_start`] on the active tab. The turn may be
    /// skipped on Chrome's family only: an engine that is its own CDP
    /// server may report a request a handler started only once its loop
    /// runs again.
    pub fn turn_start(&self, max: Duration) {
        self.active_tab().turn_start(max, !is_cdp_server(self.engine));
    }

    /// [`cdp::Page::turn_drop`] on the active tab.
    pub fn turn_drop(&self) {
        self.active_tab().turn_drop();
    }

    /// [`cdp::Page::journal_id`] on the active tab.
    pub fn journal_id(&self) -> Option<u64> {
        self.active_tab().journal_id()
    }

    /// [`cdp::Page::pre_read`] on the active tab.
    pub fn pre_read(&self, budget: Duration) -> &'static str {
        self.active_tab().pre_read(budget, self.timeout(None))
    }

    /// [`cdp::Page::pre_read_unused`] on the active tab.
    pub fn pre_read_unused(&self) -> bool {
        self.active_tab().pre_read_unused()
    }

    /// [`cdp::Page::journal_prime`] on the active tab.
    pub fn journal_prime(&self, id: u64, entry: bool) -> bool {
        self.active_tab().journal_prime(id, entry, self.timeout(None))
    }

    /// [`cdp::Page::journal_unchanged`] on the active tab.
    pub fn journal_unchanged(&self, id: u64, typed: &str) -> bool {
        self.active_tab().journal_unchanged(id, typed, self.timeout(None))
    }

    /// [`cdp::Page::journal_restate`] on the active tab.
    pub fn journal_restate(&self, id: u64) -> Option<Vec<(u64, cdp::Restated)>> {
        self.active_tab().journal_restate(id, self.timeout(None))
    }

    /// [`cdp::Page::count_changes`] on the active tab.
    pub fn count_changes(&self) -> Option<u64> {
        self.active_tab().count_changes(self.timeout(None))
    }

    /// [`cdp::Page::next_change`] on the active tab.
    pub fn next_change(&self, seen: u64, max: Duration) -> bool {
        self.active_tab().next_change(seen, max)
    }

    /// [`cdp::Page::stop_counting_changes`] on the active tab.
    pub fn stop_counting_changes(&self) {
        self.active_tab().stop_counting_changes(self.timeout(None))
    }

    /// [`Self::action_traffic_seen`], given up to `grace` for the action's
    /// first request to show: a click handler's fetch starts at once, but
    /// the browser's word of it can trail the click's own reply.
    pub fn action_traffic_within(&self, grace: Duration) -> bool {
        let deadline = std::time::Instant::now() + grace;
        loop {
            if self.action_traffic_seen() {
                return true;
            }
            if std::time::Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// A `wait` just succeeded on the active tab.
    pub fn mark_quiet_synced(&self) {
        self.active_tab().mark_quiet_synced();
    }

    /// This session's snapshot network-quiet window.
    pub fn network_quiet_window(&self) -> Duration {
        Duration::from_millis(*self.network_quiet_ms.lock().unwrap())
    }

    /// Whether `set network-quiet` chose a window other than the default
    /// (then it holds after actions too).
    pub fn network_quiet_chosen(&self) -> bool {
        *self.network_quiet_ms.lock().unwrap() != DEFAULT_NETWORK_QUIET_MS
    }

    /// `set network-quiet <ms>`: the snapshot quiet window for this
    /// session (0 skips the window itself, pending requests still wait).
    pub fn set_network_quiet_window(&self, ms: u64) {
        *self.network_quiet_ms.lock().unwrap() = ms;
    }

    /// The default navigation timeout (`--timeout-ms`).
    pub fn nav_timeout(&self) -> Duration {
        self.timeout(None)
    }

    /// True while the active tab's document is still loading (before
    /// DOMContentLoaded), e.g. after a settle gave up.
    pub fn is_loading(&self) -> bool {
        self.active_tab().is_loading()
    }

    /// Current URL and title, and what the document is
    /// ([`crate::docstatus::DOC_JS`]), in one round trip.
    pub fn url_title(&self) -> (String, String, Option<crate::docstatus::Doc>) {
        let (url, title, _, doc) = self.url_title_and("null");
        (url, title, doc)
    }

    /// [`Self::url_title`], and what the expression `also` gives there
    /// (None when it throws), in the same round trip.
    pub fn url_title_and(
        &self,
        also: &str,
    ) -> (String, String, Option<serde_json::Value>, Option<crate::docstatus::Doc>) {
        let tab = self.active_tab();
        match tab.read_page(&cdp::page::tail_js(also), self.timeout(None)) {
            Ok(v) => Self::tail_parts(&v),
            // The page can't answer: what the browser itself knows.
            Err(_) => {
                let (url, title) = tab.shown().unwrap_or_default();
                (crate::signin::bare(&url).into_owned(), title, None, None)
            }
        }
    }

    /// [`Self::url_title_and`], written without waiting for its answer
    /// (see [`cdp::Page::post_read`]): the page as it is now, read once a
    /// later command has been answered, with [`Self::posted_url_title`].
    pub fn post_url_title_and(&self, also: &str) -> PostedRead {
        let tab = self.active_tab();
        PostedRead { posted: tab.post_read(&cdp::page::tail_js(also)), target: tab.target_id().to_string() }
    }

    /// What a read [`Self::post_url_title_and`] wrote gave: None when it
    /// failed (the tab went away, the browser did not answer).
    pub fn posted_url_title(
        &self,
        read: PostedRead,
    ) -> Option<(String, String, Option<serde_json::Value>, Option<crate::docstatus::Doc>)> {
        let tab = self.pages.iter().find(|p| p.target_id() == read.target)?;
        let v = tab.posted_value(read.posted, self.timeout(None)).ok()?;
        Some(Self::tail_parts(&v))
    }

    /// The parts of a [`cdp::page::tail_js`] read.
    fn tail_parts(v: &serde_json::Value) -> (String, String, Option<serde_json::Value>, Option<crate::docstatus::Doc>) {
        let get = |i: usize| v.get(i).and_then(|x| x.as_str()).unwrap_or_default().to_string();
        let url = crate::signin::bare(&get(0)).into_owned();
        (url, get(1), v.get(2).filter(|s| !s.is_null()).cloned(), v.get(3).and_then(crate::docstatus::Doc::parse))
    }

    /// The answer's fields and note for the active tab's document at `url`,
    /// read as `doc`, when it is not the page asked for (an error status, a
    /// bot challenge). The page's own read first; then, where it can change
    /// the answer, the document's response in the request log (a challenge
    /// declared in its headers, a status the page didn't give); on
    /// Lightpanda, last, `LP.getPageStatus` (one round trip, for such a
    /// document only).
    pub fn doc_report(&self, doc: &crate::docstatus::Doc, url: &str) -> Option<(serde_json::Value, String)> {
        let (mut status, mut challenge) = (doc.status, doc.challenge);
        if doc.wants_more() && (url.starts_with("http://") || url.starts_with("https://")) {
            let page = url.split('#').next().unwrap_or(url);
            let logged = self
                .requests(false)
                .into_iter()
                .rev()
                .find(|r| r.kind == "Document" && r.url.split('#').next() == Some(page) && r.status.is_some());
            if let Some(r) = logged {
                let code = r.status.unwrap_or(0);
                if status == 0 {
                    status = u16::try_from(code).ok().filter(|c| *c < 1000).unwrap_or(0);
                }
                if u64::from(status) == code {
                    challenge = challenge.or(crate::docstatus::challenge_from_headers(code, &r.response_headers));
                    if crate::docstatus::asks_for_login(code, &r.response_headers) {
                        return Some(crate::docstatus::login_report(
                            &crate::signin::site(url),
                            self.login_refused(url),
                        ));
                    }
                }
            }
            let still = crate::docstatus::Doc { status, origin: doc.origin, challenge };
            if self.is_lightpanda() && still.wants_more() {
                if let Ok(v) = self.active_tab().send_cdp("LP.getPageStatus", serde_json::json!({}), self.timeout(None))
                {
                    if status == 0 {
                        status =
                            v.get("httpStatus").and_then(serde_json::Value::as_u64).filter(|c| *c < 1000).unwrap_or(0)
                                as u16;
                    }
                    challenge = challenge.or(match v.get("botChallenge").and_then(serde_json::Value::as_str) {
                        Some("cloudflare") => Some("cloudflare"),
                        Some("vercel") => Some("vercel"),
                        Some("aws_waf") => Some("aws-waf"),
                        _ => None,
                    });
                }
            }
        }
        if status == cdp::PROXY_ASKS {
            let asked_at = self.browser.shared().nav_state(self.active_tab().session_id()).asked_at;
            let why = self.proxy_asks(url, asked_at.unwrap_or_else(std::time::Instant::now));
            return Some((serde_json::json!({ "status": status }), format!("this is no page of the site: {why}")));
        }
        crate::docstatus::report(status, challenge)
    }

    /// The `Authorization` header for a request of navigera's own: the
    /// login the session has for that site.
    pub fn login_header(&self, url: &str) -> Option<String> {
        let shared = self.browser.shared();
        let logins = shared.logins.lock().unwrap();
        logins.get(&self.scope())?.header(url)
    }

    /// Whether the site refused the name and password it got for `page`.
    pub fn login_refused(&self, page: &str) -> bool {
        let shared = self.browser.shared();
        let logins = shared.logins.lock().unwrap();
        logins.get(&self.scope()).is_some_and(|s| s.refused(shared.asks(), page))
    }

    /// What to do when the proxy on the way to `at` wants a login, or what
    /// it said to the one it got since then.
    fn proxy_asks(&self, at: &str, since: std::time::Instant) -> String {
        if let Some(why) = self.relay.as_ref().and_then(|r| r.failed_since(since, at)) {
            return why;
        }
        let how = if self.attached {
            "`set credentials <user> <password>`, then `goto` the page again"
        } else if self.relay.is_none() && crate::proxy::login_named(&chrome_flags()) {
            "navigera can only give it the ones in its address if that begins with http://"
        } else {
            "put them in its address, http://user:password@host:port, and start the session again"
        };
        format!("the proxy asks for a name and password: {how}")
    }

    /// Why the page at `at` did not open, where navigera knows more than the
    /// browser says (`said`, with its `net::ERR_…` code): the list that
    /// refused it, the login that it or the proxy wants, an answer without a
    /// page. `status`: what was answered. `since`: when the page was asked
    /// for; an older refusal is not this one's.
    fn refusal(&self, at: &str, said: &str, since: std::time::Instant, status: Option<u64>) -> Option<String> {
        if status == Some(cdp::PROXY_ASKS.into()) {
            return Some(format!("{} (net::ERR_INVALID_AUTH_CREDENTIALS)", self.proxy_asks(at, since)));
        }
        if let (true, Some(code)) = (said.contains("ERR_HTTP_RESPONSE_CODE_FAILURE"), status) {
            return Some(format!("the server answered {code} with no page (net::ERR_HTTP_RESPONSE_CODE_FAILURE)"));
        }
        // The session's list refused it: name the host and the flag. The
        // host is the page's own, or one refused while it was asked for (a
        // redirect's target): a route rule's abort is not taken for the
        // list's.
        if said.contains("ERR_BLOCKED_BY_CLIENT") {
            let shared = self.browser.shared();
            let own = crate::domains::refusal_host(at);
            let host = match shared.denied_summary(&self.scope()).iter().any(|(h, _)| *h == own) {
                true => own,
                false => shared.last_denied_since(&self.scope(), since)?,
            };
            return (!host.is_empty()).then(|| {
                format!(
                    "refused by --allow-domains: {host} is not in this session's allowlist, \
                     so the navigation was blocked (net::ERR_BLOCKED_BY_CLIENT)"
                )
            });
        }
        if said.contains("ERR_INVALID_AUTH_CREDENTIALS") {
            if self.login_refused(at) {
                return Some("the site refused the name and password given (net::ERR_INVALID_AUTH_CREDENTIALS)".into());
            }
            return Some(format!("{said}: {}", crate::docstatus::login_hint(&crate::signin::site(at))));
        }
        None
    }

    /// [`Self::refusal`] for a page that could not be reached: what the
    /// proxy said, or what to try in a session closed to its list.
    fn way_failed(&self, at: &str, said: &str, since: std::time::Instant) -> Option<String> {
        if let Some(why) = self.relay.as_ref().and_then(|r| r.failed_since(since, at)) {
            return Some(match said.rfind("(net::") {
                Some(code) => format!("{why} {}", &said[code..]),
                None => format!("{said}; {why}"),
            });
        }
        let hint = self.allow_policy()?.hint(at, said, self.relay.is_some())?;
        Some(format!("{said}; {hint}"))
    }

    /// What did not come of the document the active tab shows, and the tab's
    /// state with it.
    fn missing_here(&self) -> Option<(cdp::NavState, cdp::Missing)> {
        let nav = self.browser.shared().nav_state(self.active_tab().session_id());
        let missing = nav.missing.clone()?;
        Some((nav, missing))
    }

    /// The active tab is on its way to a page whose site has not answered
    /// yet: what to say then. The browser answers nothing about the page
    /// before it either.
    pub fn unanswered(&self) -> Option<String> {
        let since = self.browser.shared().nav_state(self.active_tab().session_id()).awaited_since()?;
        let open = |r: &cdp::logs::Request| r.kind == "Document" && r.status.is_none() && r.ended.is_none();
        let to = self.requests(false).into_iter().rev().find(open)?;
        Some(format!(
            "{} has not answered in the {} s since it was asked for: `wait` for what it shows (a longer --timeout-ms), \
             or `goto` another page",
            crate::signin::bare(&to.url),
            since.elapsed().as_secs()
        ))
    }

    /// The same, once a command has waited for that site in vain. A page on
    /// its way that nobody waited for in full is no news.
    pub fn waited_in_vain(&self) -> Option<String> {
        self.active_tab().waited_in_vain().then(|| self.unanswered()).flatten()
    }

    /// The sites that asked a page of this session for a login it doesn't
    /// have, each once: what to say of them.
    pub fn login_notes(&self) -> Vec<String> {
        let mut logins = self.browser.shared().logins.lock().unwrap();
        let untold = logins.get_mut(&self.scope()).map(|logins| logins.untold()).unwrap_or_default();
        drop(logins);
        untold
            .iter()
            .map(|new| match new.site.as_str() {
                "" => format!("{}: {}", new.what, self.proxy_asks("", std::time::Instant::now())),
                _ => crate::docstatus::login_note(new),
            })
            .collect()
    }

    /// The document the active tab shows did not come, or came in part: its
    /// id, and what to say of it. None if it is `said`, one that a caller
    /// told of already.
    pub fn missing(&self, said: u64) -> Option<(u64, String)> {
        let news = |nav: &cdp::NavState| nav.document != said && nav.told != Some(nav.document);
        let (nav, missing) = self.missing_here().filter(|(nav, _)| news(nav))?;
        let own = |r: &cdp::logs::Request| r.kind == "Document" && cdp::document_id(&r.id) == nav.document;
        let request = self.requests(false).into_iter().rev().find(own);
        let status = request.as_ref().and_then(|r| r.status);
        let at = missing.url.clone().or(request.map(|r| r.url)).unwrap_or_default();
        let since = nav.asked_at.unwrap_or_else(std::time::Instant::now);
        let why = missing.why(self.browser.shared().engine_name());
        let refusal = self.refusal(&at, &why, since, status);
        let note = match &missing.url {
            None => refusal.unwrap_or(why),
            Some(url) => {
                let why = refusal.or_else(|| self.way_failed(&at, &why, since)).unwrap_or(why);
                let url = crate::signin::bare(url);
                format!("{url} did not open, so the tab shows the browser's own error page: {why}")
            }
        };
        Some((nav.document, note))
    }

    /// An error if the page that `go` sent the active tab to did not come,
    /// or came in part; else what `go` gave.
    fn arrive(&self, go: impl FnOnce(&Page) -> Result<()>) -> Result<()> {
        let before = self.active_tab().document_id();
        let went = go(self.active_tab());
        self.browser.caught_up();
        self.missing(before).map_or(went, |(_, why)| Err(anyhow::anyhow!(why)))
    }

    /// Current page URL.
    pub fn url(&self) -> String {
        self.active_tab().url(self.timeout(None)).unwrap_or_default()
    }

    /// The address for a note of navigera's own, and what the page says to
    /// `also` ([`cdp::Page::aside`]): neither is waited for on a page that
    /// can't answer.
    pub fn noted(&self, also: &str) -> (String, Option<serde_json::Value>) {
        let tab = self.active_tab();
        let read = tab
            .aside(&format!("[location.href, (() => {{ try {{ return {also}; }} catch (e) {{ return null; }} }})()]"));
        let part = |i: usize| read.as_ref().and_then(|v| v.get(i)).filter(|v| !v.is_null()).cloned();
        let url = part(0).and_then(|url| url.as_str().map(str::to_string));
        let url = url.or_else(|| tab.shown().map(|(url, _)| url)).unwrap_or_default();
        (crate::signin::bare(&url).into_owned(), part(1))
    }

    /// The active tab's page doesn't answer: what to say then.
    pub fn hangs(&self) -> Option<&'static str> {
        self.active_tab().hangs().then_some("the page does not answer: a script of its own may keep it busy")
    }

    /// Why a `wait` on the active tab saw nothing, where that isn't the
    /// page's doing: its site is silent, or it hangs.
    fn unseen(&self) -> Option<String> {
        self.waited_in_vain().or_else(|| self.hangs().map(str::to_string))
    }

    /// Navigate the active tab and wait for `load`.
    pub fn goto(&self, url: &str) -> Result<()> {
        self.goto_wait(url, "load", None)
    }

    /// Navigate the active tab; `wait` is `load`, `domcontentloaded` or
    /// `commit`. Retries benign aborts (third-party trackers can abort the
    /// main-frame load mid-flight).
    pub fn goto_wait(&self, url: &str, wait: &str, timeout_ms: Option<f64>) -> Result<()> {
        self.goto_or_download(url, wait, timeout_ms).map(|_| ())
    }

    /// [`BrowserSession::goto_wait`]; true when the URL turned out to be a
    /// download (the page stays where it was; `downloads` lists the file).
    pub fn goto_or_download(&self, url: &str, wait: &str, timeout_ms: Option<f64>) -> Result<bool> {
        if !matches!(wait, "load" | "domcontentloaded" | "commit") {
            bail!("--wait takes load|domcontentloaded|commit, got {wait:?}");
        }
        // When this navigation started: only a refusal from this navigation
        // may name its host (a redirect's target, not the starting URL).
        let nav_started = std::time::Instant::now();
        // Honors --timeout-ms (was a hard-coded 40 s per attempt).
        let timeout = self.timeout(timeout_ms);
        let max_attempts = 3;
        let mut attempt = 0;
        let downloads_before = self.downloads(false).iter().map(|d| d.n).max().unwrap_or(0);
        let requests_before = self.requests(false).last().map(|r| r.n).unwrap_or(0);
        loop {
            match self.active_tab().navigate(url, wait, timeout) {
                Ok(_) => return Ok(false),
                Err(e) => {
                    let msg = format!("{e:#}");
                    // ERR_ABORTED is the outcome, not a hiccup, when the URL
                    // answered with no content (the browser stays put) or
                    // turned into a download (saved: `downloads` lists it).
                    // Trying again would fetch it again: a download link
                    // downloaded the file four times.
                    let documents =
                        || self.requests(false).into_iter().filter(|r| r.n > requests_before && r.kind == "Document");
                    let status = || documents().filter_map(|r| r.status).next_back();
                    // Where a redirect led, perhaps.
                    let at = || documents().next_back().map_or_else(|| url.to_string(), |r| r.url);
                    if let Some(why) = self.refusal(&at(), &msg, nav_started, status()) {
                        bail!("{why}");
                    }
                    if msg.contains("ERR_ABORTED") {
                        if let Some(code @ (204 | 205)) = status() {
                            bail!(
                                "the server answered {code} (no content), so the browser stays on the page it was on \
                                 (net::ERR_ABORTED)"
                            );
                        }
                        let end = std::time::Instant::now() + Duration::from_secs(1);
                        loop {
                            if self.downloads(false).iter().any(|d| d.n > downloads_before) {
                                return Ok(true);
                            }
                            if std::time::Instant::now() >= end {
                                break;
                            }
                            std::thread::sleep(Duration::from_millis(20));
                        }
                    }
                    attempt += 1;
                    let transient = msg.contains("ERR_ABORTED") || msg.contains("ERR_CONNECTION_RESET");
                    if transient && attempt <= max_attempts {
                        eprintln!("[browser] nav hiccup (attempt {attempt}): {msg}");
                        std::thread::sleep(Duration::from_millis(500 * attempt as u64));
                        continue;
                    }
                    // A page that came halfway was let through.
                    let halfway = || self.missing_here().is_some_and(|(_, m)| m.url.is_none());
                    match self.way_failed(&at(), &msg, nav_started).filter(|_| !halfway()) {
                        Some(why) => bail!("{why}"),
                        None => return Err(e),
                    }
                }
            }
        }
    }

    /// Navigate without waiting for load (commit semantics).
    pub fn goto_commit(&self, url: &str, timeout_ms: Option<f64>) -> Result<()> {
        self.active_tab().navigate_commit(url, self.timeout(timeout_ms))
    }

    pub fn back(&self) -> Result<()> {
        self.arrive(|tab| tab.history(-1, self.timeout(None)))
    }

    pub fn forward(&self) -> Result<()> {
        self.arrive(|tab| tab.history(1, self.timeout(None)))
    }

    pub fn reload(&self) -> Result<()> {
        self.arrive(|tab| tab.reload(self.timeout(None)))
    }

    /// Run a JS expression in the active tab; result must be JSON.
    pub fn evaluate<T: DeserializeOwned>(&self, expression: &str) -> Result<T> {
        self.evaluate_with_timeout(expression, None)
    }

    /// Run a JS expression with an explicit timeout override.
    pub fn evaluate_with_timeout<T: DeserializeOwned>(&self, expression: &str, timeout_ms: Option<f64>) -> Result<T> {
        let value = self.active_tab().evaluate(expression, self.timeout(timeout_ms))?;
        Ok(serde_json::from_value(value)?)
    }

    /// `eval` as a person types it: one expression (an arrow function is
    /// called); else the source run as a script, statements and top-level
    /// `await` included, its last expression the result; else as the body
    /// of a function that `return`s its answer.
    pub fn evaluate_user(&self, source: &str, timeout_ms: Option<f64>) -> Result<serde_json::Value> {
        let tab = self.active_tab();
        let timeout = self.timeout(timeout_ms);
        // Marked, so a `clock` counts it as the page's own code.
        let marked = format!("{source}\n//# sourceURL={}\n", crate::clock::USER_EVAL_URL);
        let source = marked.as_str();
        // Only source that did not parse goes on to the next form: a
        // SyntaxError the code threw as it ran is its answer, and running
        // it again as the next form would repeat what it did.
        match tab.evaluate(source, timeout) {
            Err(e) if cdp::page::did_not_parse(&e) => {}
            other => return other,
        }
        let unparsed = match tab.evaluate_script(source, timeout) {
            Err(e) if cdp::page::did_not_parse(&e) => e,
            other => return other,
        };
        match tab.evaluate_body(source, timeout) {
            Err(e) if cdp::page::did_not_parse(&e) => {}
            other => return other,
        }
        // No form parses: the error of the source as written, which points
        // into the user's own text, not the expression form's wrapper.
        Err(unparsed)
    }

    /// `eval` as a read (see [`cdp::Page::evaluate_read`]): its answer when
    /// V8 shows the source, taken as one expression, changes nothing; else
    /// None, and the caller runs it with [`Self::evaluate_user`]. Not on
    /// Lightpanda, whose side-effect checks are not V8's, nor on an engine
    /// that runs what it is asked to check (Obscura 0.2.7): there an eval
    /// with an effect had it during the check and was answered as a read,
    /// with nothing settled after it, and one that returned a promise ran
    /// twice (a `fetch` POST went out twice).
    pub fn evaluate_read(&self, source: &str, timeout_ms: Option<f64>) -> Result<Option<serde_json::Value>> {
        if self.is_lightpanda() || !self.checks_side_effects(self.timeout(timeout_ms))? {
            return Ok(None);
        }
        let marked = format!("{source}\n//# sourceURL={}\n", crate::clock::USER_EVAL_URL);
        // A read of boxes or text on an engine that keeps its first layout
        // (Moli) sees what the page shows now.
        self.active_tab().fresh_layout(self.timeout(timeout_ms));
        self.active_tab().evaluate_read(&marked, self.timeout(timeout_ms))
    }

    /// [`cdp::Page::checks_side_effects`], asked once per browser (its
    /// answer is the engine's, kept in `Shared::side_effects` for every
    /// session on it). An error is the browser's, as a read's is: the
    /// caller reports it as the op's (a request that never reached a
    /// crashed shared browser is what relaunches it), and the next eval
    /// asks again.
    fn checks_side_effects(&self, timeout: Duration) -> Result<bool> {
        use std::sync::atomic::Ordering::Relaxed;
        let known = &self.browser.shared().side_effects;
        Ok(match known.load(Relaxed) {
            SIDE_EFFECTS_CHECKED => true,
            SIDE_EFFECTS_RUN => false,
            _ => {
                let checks = self.active_tab().checks_side_effects(timeout)?;
                known.store(if checks { SIDE_EFFECTS_CHECKED } else { SIDE_EFFECTS_RUN }, Relaxed);
                checks
            }
        })
    }

    /// Click the element `target` names (trusted mouse click when hittable).
    /// If the click starts a navigation, waits for the new document.
    pub fn click_target(
        &self,
        target: &Target,
        opts: &cdp::ClickOptions,
        timeout_ms: Option<f64>,
    ) -> Result<serde_json::Value> {
        let (wait, timeout) = self.element_budget(timeout_ms);
        let tab = self.active_tab();
        let before = tab.activity();
        let point = tab.click(target, opts, wait, timeout);
        // A click that failed before its press leaves its posted settle
        // arm unread (see `mark_action_posted`).
        tab.arm_answered();
        let point = point?;
        if point.get("nav").and_then(|v| v.as_bool()) == Some(true) {
            self.active_tab().navigation_started_since(before, NAV_GRACE);
        }
        self.settle_for(timeout_ms);
        Ok(point)
    }

    /// Raw mouse input (see [`cdp::Page::mouse`]); a click waits for any
    /// navigation it starts.
    #[allow(clippy::too_many_arguments)]
    pub fn mouse(
        &self,
        action: &str,
        at: Option<(f64, f64)>,
        button: &str,
        count: u32,
        steps: u32,
        delta: (f64, f64),
        timeout_ms: Option<f64>,
    ) -> Result<serde_json::Value> {
        let (_, timeout) = self.element_budget(timeout_ms);
        let page = self.active_tab();
        let before = page.activity();
        let r = page.mouse(action, at, button, count, steps, delta, timeout)?;
        if action == "click" {
            page.navigation_started_since(before, NAV_GRACE);
            self.settle_for(timeout_ms);
        }
        Ok(r)
    }

    /// Where `mouse` goes for a target: `dx`,`dy` from its top-left corner,
    /// or its center, in top-level viewport pixels; scrolled into view
    /// first when that point is out of it. Fails when the point can't be
    /// brought into the viewport, or the element is in a cross-origin frame.
    pub fn mouse_point(&self, target: &Target, d: Option<(f64, f64)>, timeout_ms: Option<f64>) -> Result<(f64, f64)> {
        let (wait, timeout) = self.element_budget(timeout_ms);
        let (dx, dy) = match d {
            Some((x, y)) => (serde_json::json!(x), serde_json::json!(y)),
            None => (serde_json::Value::Null, serde_json::Value::Null),
        };
        let v = self.active_tab().on_element(target, "mouse", cdp::page_js::MOUSE_AT, &[dx, dy], wait, timeout)?;
        if v.get("xframe").is_some() {
            bail!("the element is in a cross-origin frame: aim with viewport coordinates (`get box` of its frame, plus the offset)");
        }
        let (x, y) = (v["x"].as_f64().unwrap_or(0.0), v["y"].as_f64().unwrap_or(0.0));
        if v.get("outside").is_some() {
            bail!(
                "the point ({x:.0}, {y:.0}) is outside the viewport ({}x{}) even with the element scrolled into view: \
                 an offset beyond the element?",
                v["width"],
                v["height"]
            );
        }
        Ok((x, y))
    }

    /// The viewport's size in CSS pixels.
    pub fn viewport_size(&self) -> Result<(f64, f64)> {
        let v: Vec<f64> = self.evaluate("[innerWidth, innerHeight]")?;
        Ok((v.first().copied().unwrap_or(0.0), v.get(1).copied().unwrap_or(0.0)))
    }

    pub fn hover(&self, target: &Target, timeout_ms: Option<f64>) -> Result<serde_json::Value> {
        let (wait, timeout) = self.element_budget(timeout_ms);
        self.active_tab().hover(target, wait, timeout)
    }

    pub fn fill_target(&self, target: &Target, value: &str, force: bool, timeout_ms: Option<f64>) -> Result<bool> {
        let (wait, timeout) = self.element_budget(timeout_ms);
        self.active_tab().fill(target, value, force, wait, timeout)
    }

    /// `fill --keys`: select what the field holds and type over it, key by
    /// key; Backspace clears it for an empty value.
    pub fn fill_keys(&self, target: &Target, value: &str, force: bool, timeout_ms: Option<f64>) -> Result<bool> {
        let (wait, timeout) = self.element_budget(timeout_ms);
        let page = self.active_tab();
        page.field_ready(target, force, wait, timeout)?;
        if page.on_element(target, "fill", cdp::page_js::FOCUS_SELECT_ALL, &[], wait, timeout)?
            != serde_json::Value::Bool(true)
        {
            bail!("the field did not take focus (disabled, hidden, or not editable); nothing was typed");
        }
        let secret = if value.is_empty() {
            page.press(None, "Backspace", wait, timeout)?.secret
        } else {
            page.type_text(None, value, wait, timeout)?
        };
        self.settle_for(timeout_ms);
        Ok(secret)
    }

    pub fn select(
        &self,
        target: &Target,
        values: &[String],
        add: bool,
        timeout_ms: Option<f64>,
    ) -> Result<serde_json::Value> {
        let (wait, timeout) = self.element_budget(timeout_ms);
        let chosen = match self.active_tab().select(target, values, add, wait, timeout) {
            Err(e) if format!("{e:#}").contains("not a <select>") => {
                self.select_combobox(target, values, timeout_ms)?
            }
            other => other?,
        };
        self.settle_for(timeout_ms);
        Ok(chosen)
    }

    /// `select` on a custom dropdown (an ARIA combobox: react-select and
    /// the like), the way a user does it: focus its input, open it
    /// (ArrowDown, or a click where that doesn't), find the option by its
    /// visible text in whatever listbox opened (often a portal at the end of
    /// `<body>`), typing to filter when it isn't listed, and click it.
    fn select_combobox(
        &self,
        target: &Target,
        values: &[String],
        timeout_ms: Option<f64>,
    ) -> Result<serde_json::Value> {
        let (wait, timeout) = self.element_budget(timeout_ms);
        let page = self.active_tab();
        let mut chosen = Vec::new();
        for value in values {
            let started = std::time::Instant::now();
            let prep = page.on_element(target, "select", cdp::page_js::COMBO_FOCUS, &[], wait, timeout)?;
            if prep.get("combobox").and_then(serde_json::Value::as_bool) != Some(true) {
                bail!(
                    "the element is {}, not a <select> or a combobox (role=combobox, aria-haspopup=listbox); \
                     click it and pick the option by ref from `ax`",
                    prep.get("tag").and_then(serde_json::Value::as_str).unwrap_or("something else")
                );
            }
            let listbox = prep.get("listbox").cloned().unwrap_or(serde_json::Value::Null);
            let find = |typed: bool| -> Result<serde_json::Value> {
                page.evaluate(
                    &format!(
                        "({})({}, {}, {}, {})",
                        cdp::page_js::COMBO_PICK,
                        serde_json::json!(value),
                        listbox,
                        serde_json::json!(typed),
                        cdp::DEEP
                    ),
                    timeout,
                )
            };
            let keys = prep.get("keys").and_then(serde_json::Value::as_bool) == Some(true);
            let mut opened = prep.get("expanded").and_then(serde_json::Value::as_bool) == Some(true);
            let (mut tried_keys, mut tried_click, mut typed) = (false, false, false);
            let mut last = std::time::Instant::now();
            let mut opened_at: Option<std::time::Instant> = opened.then(std::time::Instant::now);
            let picked = loop {
                if !opened && keys && !tried_keys {
                    // Keys go to the focused input.
                    page.press(None, "ArrowDown", wait, timeout)?;
                    tried_keys = true;
                    last = std::time::Instant::now();
                } else if !opened && !tried_click && (!keys || last.elapsed() > Duration::from_millis(300)) {
                    // A widget that ignores ArrowDown opens on a click.
                    self.click_target(target, &cdp::ClickOptions::default(), timeout_ms)?;
                    tried_click = true;
                    last = std::time::Instant::now();
                }
                let found = find(typed)?;
                opened = found.get("open").and_then(serde_json::Value::as_bool) == Some(true);
                if opened && opened_at.is_none() {
                    opened_at = Some(std::time::Instant::now());
                }
                if found.get("picked").and_then(serde_json::Value::as_bool) == Some(true) {
                    break found;
                }
                if keys && !typed && opened_at.is_some_and(|t| t.elapsed() > Duration::from_millis(300)) {
                    // The open list doesn't have it: type to filter, as a
                    // user does with a long or lazily loaded list.
                    page.type_text(None, value, wait, timeout)?;
                    typed = true;
                    continue;
                }
                if started.elapsed() >= wait {
                    let seen = found.get("options").cloned().unwrap_or_default();
                    bail!(
                        "no option {value:?} in the {} (options seen: {seen})",
                        if opened { "open listbox" } else { "combobox: it didn't open on ArrowDown or a click" }
                    );
                }
                std::thread::sleep(Duration::from_millis(50));
            };
            let token = picked.get("token").and_then(serde_json::Value::as_str).unwrap_or_default().to_string();
            self.click_target(
                &Target::Selector(format!("[data-nv-pick=\"{token}\"]")),
                &cdp::ClickOptions::default(),
                timeout_ms,
            )
            .map_err(|e| e.context(format!("clicking option {value:?}")))?;
            let _ = page.evaluate(
                &format!(
                    "() => {{ for (const e of {}.all('[data-nv-pick=\"{token}\"]')) e.removeAttribute('data-nv-pick'); return true; }}",
                    cdp::DEEP
                ),
                timeout,
            );
            chosen.push(picked.get("label").cloned().unwrap_or(serde_json::Value::Null));
        }
        Ok(serde_json::Value::Array(chosen))
    }

    /// Press a key or chord (see [`cdp::Page::press`]); Enter in a form
    /// whose fields failed their checks answers which (`{ fields, more }`).
    pub fn press(&self, target: Option<&Target>, key: &str, timeout_ms: Option<f64>) -> Result<cdp::Pressed> {
        let (wait, timeout) = self.element_budget(timeout_ms);
        let before = self.active_tab().activity();
        let pressed = self.active_tab().press(target, key, wait, timeout)?;
        if pressed.may_navigate {
            // Enter in a form submits it (implicit submission); on a link
            // it follows it.
            self.active_tab().navigation_started_since(before, NAV_GRACE);
        }
        self.settle_for(timeout_ms);
        Ok(pressed)
    }

    pub fn type_text(&self, target: Option<&Target>, text: &str, timeout_ms: Option<f64>) -> Result<bool> {
        let (wait, timeout) = self.element_budget(timeout_ms);
        let secret = self.active_tab().type_text(target, text, wait, timeout)?;
        self.settle_for(timeout_ms);
        Ok(secret)
    }

    pub fn scroll(
        &self,
        target: Option<&Target>,
        dy: Option<f64>,
        to: Option<&str>,
        timeout_ms: Option<f64>,
    ) -> Result<serde_json::Value> {
        let (wait, timeout) = self.element_budget(timeout_ms);
        self.active_tab().scroll(target, dy, to, wait, timeout)
    }

    pub fn upload(&self, target: &Target, files: &[String], timeout_ms: Option<f64>) -> Result<()> {
        let (wait, timeout) = self.element_budget(timeout_ms);
        self.active_tab().upload(target, files, wait, timeout)
    }

    /// A `wait` with a limit of its own that was over before the site of the
    /// next page answered: there is no page to look at, and no time left.
    pub(crate) fn wait_was_in_vain(&self, what: &str, chain: Option<&str>, timeout_ms: Option<f64>) -> Result<()> {
        if let (Some(_), Some(why)) = (timeout_ms, self.waited_in_vain()) {
            let place = chain.map(|chain| format!(" in frame {chain:?}")).unwrap_or_default();
            bail!(gave_up(what, &place, waited(timeout_ms, Duration::ZERO), Some(why)));
        }
        Ok(())
    }

    /// Wait until `js_predicate` (an expression returning a boolean) holds,
    /// or `timeout_ms` (default: the element wait) runs out. It is checked
    /// in the page on the frame after each change there, and at least every
    /// 100 ms. Survives navigations (the predicate is re-evaluated in each
    /// new document); returns the waited milliseconds.
    pub fn wait_until(&self, js_predicate: &str, what: &str, timeout_ms: Option<f64>) -> Result<f64> {
        self.wait_until_or_in_frames(js_predicate, false, what, timeout_ms)
    }

    /// [`Self::wait_until`], also satisfied when the predicate holds inside a
    /// cross-origin frame (`in_frames`: a single `--text`/`--selector` wait,
    /// for text a payment or login frame shows).
    pub fn wait_until_or_in_frames(
        &self,
        js_predicate: &str,
        in_frames: bool,
        what: &str,
        timeout_ms: Option<f64>,
    ) -> Result<f64> {
        let (wait, timeout) = self.element_budget(timeout_ms);
        let started = std::time::Instant::now();
        loop {
            // A navigation in flight: wait for it, but never past this
            // op's own budget.
            self.settle_within(wait.saturating_sub(started.elapsed()));
            // Up to WATCH in the page at a time, the predicate re-checked
            // on the frame after each change there (`DEEP`'s wake) and at
            // least every 100 ms: a change is seen within a frame, not half
            // a poll later (50 ms on average when this slept 100 ms between
            // checks). A navigation ends the watch with its document; the
            // next one starts in the new document. The watch's own names
            // start with `__nv`, so a `--js` expression still sees the page's.
            // An engine that keeps its first layout (Moli) is laid out
            // again before each watch, which is then a poll's length: a box
            // or text a script adds shows only to a read after that.
            let tab = self.active_tab();
            let watch = if tab.layout_kept() { WATCH_KEPT_LAYOUT } else { WATCH };
            tab.fresh_layout(timeout);
            let chunk = wait.saturating_sub(started.elapsed()).min(watch).as_millis();
            let watched = format!(
                "(async () => {{ {} const __nvDeep = {}, __nvEnd = __nvT.D.now() + {chunk}; \
                 for (;;) {{ if (await ({js_predicate}\n)) return true; const __nvLeft = __nvEnd - __nvT.D.now(); \
                 if (__nvLeft <= 0) return false; await __nvDeep.wake(Math.min(100, __nvLeft)); }} }})()",
                crate::cdp::own_time::KEPT,
                crate::cdp::own_time::deep()
            );
            match self.active_tab().check(&watched, timeout + WATCH) {
                Ok(true) => return Ok((started.elapsed().as_secs_f64() * 1000.0).round()),
                Ok(false) => {}
                // The document went mid-watch, or the page threw: not a
                // tight loop of retries.
                Err(_) => std::thread::sleep(Duration::from_millis(25)),
            }
            // Cross-origin frames are looked into once per watch (every
            // 300 ms, as every third poll was).
            if in_frames && self.active_tab().true_in_a_frame(js_predicate, timeout) {
                return Ok((started.elapsed().as_secs_f64() * 1000.0).round());
            }
            if started.elapsed() >= wait {
                bail!(gave_up(what, "", waited(timeout_ms, wait), self.unseen()));
            }
        }
    }

    /// [`BrowserSession::wait_until_or_in_frames`] inside the one frame a
    /// `--frame` chain names.
    pub fn wait_until_in_frame(
        &self,
        chain: &str,
        js_predicate: &str,
        what: &str,
        timeout_ms: Option<f64>,
    ) -> Result<f64> {
        let (wait, timeout) = self.element_budget(timeout_ms);
        let started = std::time::Instant::now();
        loop {
            self.settle_within(wait.saturating_sub(started.elapsed()));
            // Up to WATCH in the frame at a time, woken by its changes (as
            // `wait_until_or_in_frames` is in the page), then looked at again
            // from here: a navigation, a frame that went or came, the budget.
            let tab = self.active_tab();
            let watch = if tab.layout_kept() { WATCH_KEPT_LAYOUT } else { WATCH };
            tab.fresh_layout(timeout);
            let chunk = wait.saturating_sub(started.elapsed()).min(watch);
            match tab.watch_in_frame(chain, js_predicate, chunk, timeout) {
                Ok(true) => return Ok((started.elapsed().as_secs_f64() * 1000.0).round()),
                Err(e) if format!("{e:#}").contains("not a frame") => return Err(e),
                // The document went mid-watch: not a tight loop of retries.
                Err(_) => std::thread::sleep(Duration::from_millis(25)),
                Ok(false) => {}
            }
            if started.elapsed() >= wait {
                bail!(gave_up(what, &format!(" in frame {chain:?}"), waited(timeout_ms, wait), self.unseen()));
            }
        }
    }

    /// Click the first element matching `selector`.
    pub fn click(&self, selector: &str, timeout_ms: Option<f64>) -> Result<()> {
        self.click_target(&Target::Selector(selector.to_string()), &cdp::ClickOptions::default(), timeout_ms)
            .map(|_| ())
    }

    /// Fill the first matching field with `value`.
    pub fn fill(&self, selector: &str, value: &str, timeout_ms: Option<f64>) -> Result<()> {
        self.fill_target(&Target::Selector(selector.to_string()), value, false, timeout_ms).map(|_| ())
    }

    /// Click the node with this `backendNodeId` (an `ax` ref).
    pub fn click_ref(&self, backend_node_id: u64, timeout_ms: Option<f64>) -> Result<()> {
        self.click_target(&Target::Ref(backend_node_id), &cdp::ClickOptions::default(), timeout_ms).map(|_| ())
    }

    /// Fill the node with this `backendNodeId` (an `ax` ref) with `value`.
    pub fn fill_ref(&self, backend_node_id: u64, value: &str, timeout_ms: Option<f64>) -> Result<()> {
        self.fill_target(&Target::Ref(backend_node_id), value, false, timeout_ms).map(|_| ())
    }

    /// First element's text content for `selector`, if present.
    pub fn text(&self, selector: &str) -> Result<Option<String>> {
        self.text_with_timeout(selector, None)
    }

    /// First element's text content with an explicit timeout override.
    pub fn text_with_timeout(&self, selector: &str, timeout_ms: Option<f64>) -> Result<Option<String>> {
        self.active_tab().text_content(selector, self.timeout(timeout_ms))
    }

    /// The active tab's whole text as it reads (`text` with no selector).
    pub fn page_text(&self, timeout_ms: Option<f64>) -> Result<String> {
        self.active_tab().page_text(self.timeout(timeout_ms))
    }

    /// Page title of the active tab.
    pub fn title(&self) -> Result<String> {
        self.active_tab().title(self.timeout(None))
    }

    /// Accessibility snapshot of the active tab (text tree by default).
    pub fn ax(&self, opts: &AxOptions, timeout_ms: Option<f64>) -> Result<serde_json::Value> {
        self.active_tab().ax_tree(self.timeout(timeout_ms), opts)
    }

    /// Legacy flat accessibility snapshot (`[{ref, role, name, value?}]`).
    pub fn ax_tree(&self, max_depth: Option<u32>, all: bool, timeout_ms: Option<f64>) -> Result<serde_json::Value> {
        self.ax(&AxOptions { max_depth, json: true, all, ..AxOptions::default() }, timeout_ms)
    }

    /// Viewport PNG screenshot bytes (`full_page` captures beyond viewport).
    pub fn screenshot_png(&self, full_page: bool) -> Result<Vec<u8>> {
        self.screenshot_as(full_page, None)
    }

    /// A JPEG at `quality` (1-100) when given, else a PNG.
    pub fn screenshot_as(&self, full_page: bool, quality: Option<u8>) -> Result<Vec<u8>> {
        self.screenshot_in(full_page, quality, None)
    }

    /// [`Self::screenshot_as`] giving up after `timeout_ms` (default: the session's).
    pub fn screenshot_in(&self, full_page: bool, quality: Option<u8>, timeout_ms: Option<f64>) -> Result<Vec<u8>> {
        self.active_tab().screenshot_as(self.timeout(timeout_ms), full_page, quality)
    }

    /// One element, as it shows on the page: scrolled into view first (in
    /// its scroll containers and frames), then cropped to its box.
    pub fn screenshot_element(&self, target: &Target, quality: Option<u8>, timeout_ms: Option<f64>) -> Result<Vec<u8>> {
        self.scroll(Some(target), None, None, timeout_ms)?;
        let b = self.get_prop(target, "box", None, timeout_ms)?;
        let f = |k: &str| b[k].as_f64().unwrap_or(0.0);
        let (w, h) = (f("width"), f("height"));
        if w < 1.0 || h < 1.0 {
            bail!("the element has no area on the page ({w}x{h}): hidden, or empty");
        }
        let at: Vec<f64> = self.evaluate("[scrollX, scrollY]")?;
        let clip = serde_json::json!({ "x": f("x") + at[0], "y": f("y") + at[1], "width": w, "height": h });
        self.active_tab().screenshot_clip(self.timeout(timeout_ms), false, quality, Some(clip))
    }

    /// The viewport (or the whole page) with each ref of a fresh `ax` read
    /// outlined and labelled with its number, for a model that reads
    /// images: what it sees is what `click 12` acts on. The labels are
    /// drawn into the page for the capture only (`aria-hidden`, no pointer
    /// events) and removed after it. Returns the image and the refs it
    /// labels.
    pub fn screenshot_annotated(
        &self,
        full_page: bool,
        quality: Option<u8>,
        timeout_ms: Option<f64>,
    ) -> Result<(Vec<u8>, Vec<u64>)> {
        let timeout = self.timeout(timeout_ms);
        let tree =
            self.ax(&cdp::AxOptions { limit: crate::protocol::DEFAULT_AX_LIMIT, ..Default::default() }, timeout_ms)?;
        let refs = crate::annotate::refs_in(tree.as_str().unwrap_or_default());
        let tab = self.active_tab();
        let boxes = tab.content_boxes(&refs, timeout);
        let (vw, vh): (f64, f64) = self.evaluate("[innerWidth, innerHeight]").map(|v: Vec<f64>| (v[0], v[1]))?;
        // The viewport's labels only, unless the whole page is taken.
        let shown: Vec<_> = boxes
            .into_iter()
            .filter(|&(_, x, y, w, h)| full_page || (x + w > 0.0 && y + h > 0.0 && x < vw && y < vh))
            .collect();
        let drawn = tab.evaluate(&crate::annotate::draw(&shown), timeout)?;
        // In the session log: a late frame is one way an image comes out
        // without its labels.
        match (drawn[0].as_bool(), drawn[1].as_u64().unwrap_or(0)) {
            (Some(false), ms) => eprintln!("[screenshot] --annotate: the page painted no frame in {ms} ms"),
            (_, ms) if ms > 250 => eprintln!("[screenshot] --annotate: the labels' frame took {ms} ms"),
            _ => {}
        }
        // The other way: the browser hands back an image without them. A
        // tab left emulated (an element shot asked twice at once, which
        // `screenshot_clip` no longer does) showed the page 1,500 px down:
        // all white, the page's own content missing too, through more
        // frames and 3 s later. So the image is asked for proof: one pixel
        // of the last outline, in the outline's colour. Without it the
        // viewport is taken again through a clip with
        // `captureBeyondViewport`, which sets the view's offset and size
        // for that capture: on macos-15, retakes as before recovered 0 of
        // 55 such captures and this one 8 of 8 (50/50 runs). Chrome hides
        // scrollbars for such a capture: where they take room, the
        // retake's content can sit a scrollbar's width off its marks.
        let n = |i: usize| drawn[i].as_f64().unwrap_or(0.0);
        let (dpr, sx, sy) = (if n(2) > 0.0 { n(2) } else { 1.0 }, n(3), n(4));
        let proof = match quality {
            // A JPEG's pixels are not exact, and not read here.
            Some(_) => None,
            None if full_page => {
                crate::annotate::proof_point(&shown, f64::MAX, f64::MAX).map(|(x, y)| (x + sx, y + sy))
            }
            None => crate::annotate::proof_point(&shown, vw, vh),
        }
        .filter(|&(x, y)| x >= 0.0 && y >= 0.0)
        .map(|(x, y)| ((x * dpr) as u32, (y * dpr) as u32));
        let mut shot = tab.screenshot_as(timeout, full_page, quality);
        if let Some((x, y)) = proof {
            for again in 1..=3 {
                match shot.as_deref().ok().map(|image| crate::annotate::shows_mark(image, x, y)) {
                    Some(Some(false)) => {}
                    _ => break,
                }
                eprintln!(
                    "[screenshot] --annotate: the capture came without the labels ({}); taking it again ({again})",
                    shot.as_deref().map_or_else(|_| String::new(), crate::annotate::content_census)
                );
                let _ = tab.evaluate(&crate::annotate::next_frame(), timeout);
                shot = if full_page {
                    tab.screenshot_as(timeout, true, quality)
                } else {
                    let viewport = serde_json::json!({ "x": sx, "y": sy, "width": vw, "height": vh });
                    tab.screenshot_clip(timeout, false, quality, Some(viewport))
                };
            }
        }
        // Still without them: say in the session log what was read and
        // where, and what the page holds now (before the marks go), so a
        // rare failure can tell marks drawn elsewhere from marks missing.
        let failed = match (&shot, proof) {
            (Ok(image), Some((x, y))) => crate::annotate::shows_mark(image, x, y) == Some(false),
            _ => false,
        };
        if let (true, Ok(image), Some((x, y))) = (failed, &shot, proof) {
            let page = tab
                .evaluate(
                    "[!!document.getElementById('__nv_marks'), innerWidth, innerHeight, devicePixelRatio, scrollX, \
                     scrollY, document.visibilityState, document.hasFocus()]",
                    timeout,
                )
                .map_or_else(|e| format!("({e:#})"), |v| v.to_string());
            let census = crate::annotate::mark_census(image);
            eprintln!(
                "[screenshot] --annotate: no labels at the proof point ({x}, {y}): pixel {:?}; image {census}, {}; \
                 drawn with dpr {dpr}, viewport {vw}x{vh}, scroll ({sx}, {sy}), {} boxes; page now {page}",
                crate::annotate::pixel_at(image, x, y),
                crate::annotate::content_census(image),
                shown.len()
            );
        }
        let _ = tab.evaluate(crate::annotate::REMOVE, timeout);
        let shot = shot?;
        // An image that claims labels it does not show would have an
        // agent act on the wrong thing.
        if failed {
            bail!(
                "the browser's capture does not show the labels (4 captures). A dialog or popover shown on top of \
                 the page hides them: close it first. Otherwise take it again, or act on the refs `ax` prints"
            );
        }
        Ok((shot, shown.iter().map(|mark| mark.0).collect()))
    }

    /// `a11y`: an accessibility audit of the active tab (see [`crate::a11y`]).
    pub fn a11y(
        &self,
        selector: Option<&str>,
        tags: &[String],
        ignore: &[String],
        timeout_ms: Option<f64>,
    ) -> Result<serde_json::Value> {
        let timeout = self.timeout(timeout_ms);
        let js = crate::a11y::run_js(selector, tags, ignore);
        let (rules, refs) = self.active_tab().a11y(&js, timeout)?;
        crate::a11y::finish(rules, &refs, tags)
    }

    /// True when this session drives Lightpanda rather than Chromium.
    pub fn is_lightpanda(&self) -> bool {
        self.lightpanda
    }

    /// The engine's name as `status` says it (`chrome`, `lightpanda`,
    /// `obscura`, `moli`).
    pub fn engine_name(&self) -> &'static str {
        self.engine
    }

    /// An Electron app (`start --electron`): its windows are the app's own.
    pub fn is_electron(&self) -> bool {
        self.browser.shared().adopt_windows.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// What `status` (and `start`) say about an Electron app: its Electron
    /// version (from the window's user agent) and whether `eval --main` can
    /// reach its main process (an app may turn Node's inspector off).
    pub fn electron_info(&self) -> Option<serde_json::Value> {
        if !self.is_electron() {
            return None;
        }
        let timeout = self.timeout(None);
        let agent = self.active_tab().user_agent(timeout).unwrap_or_default();
        let main_process = self.browser.has_main_process();
        // The user agent says it unless the app set its own; then the main
        // process does, when it can be reached. Unknown is null.
        let version = agent
            .split("Electron/")
            .nth(1)
            .and_then(|v| v.split_whitespace().next())
            .map(|v| serde_json::Value::String(v.to_string()))
            .or_else(|| {
                main_process
                    .then(|| self.browser.eval_main("process.versions.electron", timeout).ok())
                    .flatten()
                    .filter(serde_json::Value::is_string)
            })
            .unwrap_or(serde_json::Value::Null);
        Some(serde_json::json!({ "version": version, "main_process": main_process }))
    }

    /// `eval --main`: JavaScript in an Electron app's main process (see
    /// [`Browser::eval_main`]).
    pub fn eval_main(&self, expression: &str, timeout_ms: Option<f64>) -> Result<serde_json::Value> {
        if !self.is_electron() {
            bail!("--main runs in an Electron app's main process: start the session with --electron <app>");
        }
        self.browser.eval_main(expression, self.timeout(timeout_ms))
    }

    /// The CDP WebSocket endpoint this session is attached to.
    pub fn endpoint(&self) -> String {
        self.browser.ws_url().to_string()
    }

    /// The active tab's own endpoint (`ws://host:port/devtools/page/<id>`),
    /// for another session to `--attach` to and work in that very tab; none
    /// over the pipe transport.
    pub fn page_endpoint(&self) -> Option<String> {
        let ws = self.endpoint();
        let (hostport, _) = ws.strip_prefix("ws://")?.split_once("/devtools/")?;
        Some(format!("ws://{hostport}/devtools/page/{}", self.active_tab().target_id()))
    }

    /// Shut the browser down. (Lightpanda is now launched directly as
    /// `lightpanda serve` and reaped like Chrome; the old shim's `--stop`
    /// cleanup step no longer applies — the real binary has no such flag.)
    pub fn close(&self) {
        // Never panic from close: a panicking shutdown turns a successful
        // session into a failed process exit.
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // A recording still running keeps what it has, player included.
            self.screencast_look();
            if let Some(r) = self.screencast.lock().unwrap_or_else(|e| e.into_inner()).take() {
                let _ = r.stop();
            }
            // A browser navigera doesn't own keeps running: take the
            // context `reset` opened in it away first. A fork only closes
            // its own context. `quit --keep-tabs` in the user's browser
            // leaves that context's tabs open too.
            let keep = self.attached && self.keep_asked.load(std::sync::atomic::Ordering::Relaxed);
            self.close_own_tabs();
            if let Some(path) = Self::own_tabs_path(std::process::id()) {
                let _ = std::fs::remove_file(path);
            }
            if let (true, false, Some(context)) = (self.attached || !self.owner, keep, self.context.as_deref()) {
                let _ = self.browser.dispose_context(context);
                // Its routes, answers and downloads go with it.
                self.browser.shared().drop_scope(context);
            }
            if self.owner {
                self.browser.close();
            }
        }));
    }

    /// `Some(status)` once the browser process is gone.
    pub fn browser_exit(&self) -> Option<String> {
        self.browser.exit_status().map(|_| self.browser.death_report())
    }

    /// The launched executable (browser binary or `lightpanda`).
    pub fn executable(&self) -> &str {
        &self.exe
    }

    /// The user data directory of a `--profile` browser.
    pub fn profile_dir(&self) -> Option<&std::path::Path> {
        self.profile_dir.as_deref()
    }

    /// The browser binary of a `--profile` browser.
    pub fn profile_executable(&self) -> Option<&str> {
        self.profile_exe.as_deref()
    }

    /// The navigation timeout this session was given, in ms.
    pub fn timeout_ms(&self) -> f64 {
        self.timeout_ms
    }

    /// (target id, URL sequence) per tab, from local state only: the
    /// crash record's tabs are fresh while this is unchanged (see
    /// `remember`), so no `Target.getTargets` is spent re-listing them.
    pub fn tabs_fingerprint(&self) -> Vec<(String, u64)> {
        let shared = self.browser.shared();
        self.pages.iter().map(|p| (p.target_id().to_string(), shared.nav_state(p.session_id()).url_seq)).collect()
    }

    /// The event watcher has yet to handle an event that already arrived:
    /// it is a task of its own and trails the connection on a loaded
    /// machine, so what it keeps (a tab's URL stamp) may be a navigation
    /// behind what the op just saw.
    pub fn watcher_behind(&self) -> bool {
        self.browser.watcher_behind()
    }

    /// Every tab's URL and whether its last document request was not a GET
    /// (a form POST), in tab order, from one `Target.getTargets` and the
    /// request log: what a crashed browser's tabs are reopened from. `None`
    /// when the browser can't list its targets.
    pub fn tab_snapshot(&self) -> Option<Vec<(String, bool)>> {
        let infos = self.browser.target_infos().ok()?;
        self.browser.caught_up();
        let logs = self.browser.shared().logs.lock().unwrap();
        Some(
            self.pages
                .iter()
                .map(|p| {
                    let url = infos.get(p.target_id()).map(|(u, _)| u.clone()).unwrap_or_default();
                    let post = logs
                        .tabs
                        .get(p.session_id())
                        .and_then(|t| t.requests.iter().rev().find(|r| r.kind == "Document"))
                        .is_some_and(|r| !r.method.eq_ignore_ascii_case("GET"));
                    (url, post)
                })
                .collect(),
        )
    }

    /// Take over what `old`, the same session in the browser before this
    /// one (a crash, `show`, `hide`), had set: `route` rules, credentials,
    /// the dialog answer, `set …` emulation with its permissions,
    /// `init-script`s, the clock, the authenticator and the downloads
    /// directory, applied to this session's tab and to the tabs it opens
    /// later. Its list came with the launch ([`Self::with_allow_domains`]).
    pub fn inherit_settings(&mut self, old: &BrowserSession) {
        self.browser.shared().take_settings(old.browser.shared(), &old.scope(), &self.scope());
        self.overrides = old.overrides.clone();
        self.ua_by_device = old.ua_by_device;
        for permission in &old.granted {
            self.grant(permission);
        }
        self.set_network_quiet_window(*old.network_quiet_ms.lock().unwrap());
        self.init_scripts = old.init_scripts.clone();
        // Its passkeys come back with that state too, if any.
        self.passkeys = crate::passkey::Passkeys { ids: Default::default(), ..old.passkeys.clone() };
        self.clock.cfg = old.clock.cfg.clone();
        if let Some(dir) = old.downloads_dir.clone() {
            let _ = self.set_downloads_dir(&dir);
        }
        let pages = std::mem::take(&mut self.pages);
        for page in &pages {
            self.apply_overrides(page);
            self.apply_init_scripts(page);
            self.apply_passkeys(page, &[]);
        }
        self.pages = pages;
        // The pauses its routes and credentials need, on this browser.
        if let Err(e) = self.sync_fetch() {
            eprintln!("[browser] the session's routes, in its new browser: {e:#}");
        }
        self.pass_on();
    }

    /// Every tab's current URL, in tab order.
    pub fn tab_urls(&self) -> Vec<String> {
        self.pages.iter().map(|p| p.url(self.timeout(None)).unwrap_or_default()).collect()
    }
}

// Re-exported for the rare caller that still names the engine explicitly.
pub use cdp::{Browser as CdpBrowser, Page as CdpPage};

/// Which tab numbers there are, for an error naming one that isn't.
fn tab_range(count: usize) -> String {
    match count {
        0 => "there are no tabs (`tab-new` opens one)".to_string(),
        1 => "the one tab is tab 0 (`tab-list` shows it)".to_string(),
        n => format!("tabs are numbered 0 to {} (`tab-list` shows them)", n - 1),
    }
}

/// A parse error, as V8 words it: the source isn't one expression.
#[cfg(test)]
mod tests {
    use super::*;

    /// The lock a closing browser is waited on is the one Chrome makes on
    /// this OS: a held Windows `lockfile` keeps the profile busy there (the
    /// DevTools port closes before it), and a stray file of that name means
    /// nothing elsewhere.
    #[test]
    fn a_profile_is_held_while_its_browser_lock_is_there() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!profile_held(dir.path()));
        std::fs::write(dir.path().join("lockfile"), b"").unwrap();
        assert_eq!(profile_held(dir.path()), cfg!(windows));
        std::fs::remove_file(dir.path().join("lockfile")).unwrap();
        #[cfg(unix)]
        {
            // Chrome's SingletonLock is a dangling symlink to "<host>-<pid>".
            std::os::unix::fs::symlink("fv-az123-4242", dir.path().join("SingletonLock")).unwrap();
            assert!(profile_held(dir.path()));
            assert_eq!(profile_browser_pid(dir.path()), Some(4242), "the pid after the host name's own dashes");
        }
    }

    /// A browser slow to close says what of it is left; a lock whose process
    /// has ended holds nothing on Linux and macOS, and on Windows it is
    /// somebody else's.
    #[test]
    fn a_browser_slow_to_close_says_what_is_left_of_it() {
        let s = Duration::from_secs;
        let mut c = Closing::of(Some(4242));
        assert!(!c.look(s(0), true, true, true));
        assert!(c.left().starts_with("its process 4242 still runs, its DevTools port still answers, the profile's "));
        assert!(!c.look(s(1), true, false, true));
        assert!(!c.left().contains("DevTools"), "{}", c.left());
        assert_eq!(c.look(s(2), false, false, true), !cfg!(windows));
        if cfg!(windows) {
            assert!(c.left().starts_with("its process 4242 has ended, but another program has the profile's lockfile"));
            assert!(c.look(s(3), false, false, false));
        }
        assert!(c.times().starts_with("process 4242 gone after 2000 ms, DevTools port gone after 1000 ms, lock gone"));

        // Not known which process: the lock decides.
        let mut c = Closing::of(None);
        assert!(!c.look(s(1), false, false, true));
        assert!(c.left().starts_with("the profile's ") && c.left().ends_with(" is still there"), "{}", c.left());
        assert!(c.look(s(2), false, false, false));
    }

    #[test]
    fn feature_lists_merge_into_one_flag_each() {
        let flags = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            merge_feature_flags(flags(&[
                "--a",
                "--enable-features=X,WebMCP",
                "--disable-features=T",
                "--b",
                "--enable-features=Y,X",
                "--disable-features=U"
            ])),
            flags(&["--a", "--enable-features=X,WebMCP,Y", "--disable-features=T,U", "--b"])
        );
        assert!(chrome_flags().iter().filter(|f| f.starts_with("--enable-features=")).count() == 1);
        assert!(chrome_flags().iter().any(|f| f.starts_with("--enable-features=") && f.contains("WebMCP")));
    }

    /// The network service in the browser process by its real feature
    /// name, except on macOS, where its own process is sandboxed.
    #[test]
    fn the_network_service_runs_in_the_browser_process_where_it_has_no_sandbox() {
        let features = chrome_flags().into_iter().find(|f| f.starts_with("--enable-features=")).unwrap();
        let names: Vec<&str> = features["--enable-features=".len()..].split(',').collect();
        assert!(!names.contains(&"NetworkServiceInProcess") && !names.contains(&"NetworkService"), "{features}");
        let unsandboxed = !cfg!(target_os = "macos") && !network_sandbox_by_policy();
        assert_eq!(names.contains(&"NetworkServiceInProcess2"), unsandboxed, "{features}");
        assert!(names.contains(&"WebMCP"), "{features}");
    }

    /// A managed policy file that turns the network sandbox on is found in
    /// any of the directories; one that turns it off, or says something
    /// else, or is not JSON, or is too large to be a policy, is not.
    #[test]
    fn a_policy_file_that_sandboxes_the_network_service_is_found() {
        let root = tempfile::tempdir().unwrap();
        let (chrome, edge) = (root.path().join("chrome"), root.path().join("edge"));
        std::fs::create_dir_all(&chrome).unwrap();
        std::fs::create_dir_all(edge.join("sub.json")).unwrap();
        let dirs = [chrome.as_path(), edge.as_path(), Path::new("/nonexistent/navigera/policies")];
        assert!(!policy_files_ask_for_network_sandbox(&dirs));
        std::fs::write(chrome.join("certs.json"), r#"{"XSLTEnabled": false}"#).unwrap();
        std::fs::write(chrome.join("broken.json"), "{NetworkServiceSandboxEnabled: true").unwrap();
        std::fs::write(edge.join("off.json"), r#"{"NetworkServiceSandboxEnabled": false}"#).unwrap();
        std::fs::write(edge.join("string.json"), r#"{"NetworkServiceSandboxEnabled": "true"}"#).unwrap();
        let big =
            format!(r#"{{"NetworkServiceSandboxEnabled": true, "pad": "{}"}}"#, "x".repeat(POLICY_FILE_MAX as usize));
        std::fs::write(edge.join("big.json"), big).unwrap();
        assert!(!policy_files_ask_for_network_sandbox(&dirs));
        std::fs::write(edge.join("sandbox"), r#"{"NetworkServiceSandboxEnabled": true}"#).unwrap();
        assert!(policy_files_ask_for_network_sandbox(&dirs));
        assert_eq!(
            without_feature("--enable-features=NetworkServiceInProcess2,WebMCP", "NetworkServiceInProcess2"),
            "--enable-features=WebMCP"
        );
        assert_eq!(without_feature("--disable-features=A,B", "A"), "--disable-features=A,B");
    }

    /// The registry read finds the policy as a nonzero DWORD under
    /// HKEY_CURRENT_USER, and nothing for a zero, a string, or no value.
    #[cfg(windows)]
    #[test]
    fn a_registry_policy_that_sandboxes_the_network_service_is_found() {
        let key = format!(r"SOFTWARE\navigera-test-{}", std::process::id());
        let reg = |args: &[&str]| {
            let status = std::process::Command::new("reg").args(args).status().unwrap();
            assert!(status.success(), "reg {args:?}");
        };
        let full = format!(r"HKCU\{key}");
        let set = |kind: &str, data: &str| {
            reg(&["add", &full, "/v", NETWORK_SANDBOX_POLICY, "/t", kind, "/d", data, "/f"]);
        };
        assert!(!registry_asks_for_network_sandbox(&[&key]));
        set("REG_DWORD", "0");
        let zero = registry_asks_for_network_sandbox(&[&key]);
        set("REG_SZ", "1");
        let string = registry_asks_for_network_sandbox(&[&key]);
        set("REG_DWORD", "1");
        let one = registry_asks_for_network_sandbox(&[r"SOFTWARE\navigera-test-none", &key]);
        reg(&["delete", &full, "/f"]);
        assert!(!zero && !string && one, "zero {zero}, string {string}, one {one}");
    }

    #[test]
    fn a_headless_launch_leaves_out_the_address_bar_popups_in_the_one_feature_list() {
        let off: Vec<String> =
            launch_flags(true, false).into_iter().filter(|f| f.starts_with("--disable-features=")).collect();
        assert_eq!(off.len(), 1, "{off:?}");
        for name in ["WebUIOmniboxPopup", "WebUIOmniboxAimPopup", "site-per-process", "Translate"] {
            assert!(off[0].split(['=', ',']).any(|n| n == name), "{name} in {off:?}");
        }
        assert!(!launch_flags(false, false).iter().any(|f| f.contains("WebUIOmnibox")));
        // A browser for sessions with a list: WebRTC's UDP off, by either
        // build's name for it, and no other browser changed.
        let webrtc = |listed| launch_flags(true, listed).iter().filter(|f| f.contains("webrtc")).count();
        assert_eq!((webrtc(true), webrtc(false)), (2, 0));
    }

    #[test]
    fn the_main_process_says_which_window_is_hidden_only_when_it_knows_it() {
        let windows = vec![
            ("file:///app/helper.html".to_string(), false),
            ("file:///app/index.html".to_string(), true),
            ("file:///app/same.html".to_string(), false),
            ("file:///app/same.html".to_string(), true),
        ];
        assert_eq!(hidden_by_main("file:///app/helper.html", Some(&windows)), Some(true));
        assert_eq!(hidden_by_main("file:///app/index.html", Some(&windows)), Some(false));
        // One of two windows there is visible: not hidden.
        assert_eq!(hidden_by_main("file:///app/same.html", Some(&windows)), Some(false));
        // A window still loading (another URL on each side), or no main
        // process: the page's own word counts.
        assert_eq!(hidden_by_main("about:blank", Some(&windows)), None);
        assert_eq!(hidden_by_main("file:///app/index.html", None), None);
    }

    #[test]
    fn the_sandbox_stays_on_unless_chrome_cannot_have_one() {
        assert!(!CHROME_FLAGS.contains(&"--no-sandbox"));
        assert!(!no_sandbox_wanted(false, None));
        assert!(!no_sandbox_wanted(false, Some("0")));
        assert!(!no_sandbox_wanted(false, Some("")));
        assert!(no_sandbox_wanted(true, None), "root");
        assert!(no_sandbox_wanted(false, Some("1")));
        assert!(sandbox_unavailable("[FATAL:zygote_host_impl_linux.cc(132)] No usable sandbox! If you are running"));
        assert!(sandbox_unavailable("distro that has disabled unprivileged user namespaces with AppArmor"));
        assert!(!sandbox_unavailable("net::ERR_NAME_NOT_RESOLVED"));
    }

    /// `--electron <dir>` finds the Electron in the app's node_modules (or a
    /// parent's) and passes the app; an executable runs as it is.
    #[test]
    fn electron_resolves_an_app_directory_to_its_electron() {
        let root = tempfile::tempdir().unwrap();
        let app = root.path().join("packages").join("app");
        std::fs::create_dir_all(&app).unwrap();
        std::fs::write(app.join("main.js"), "").unwrap();
        let binary = if cfg!(target_os = "macos") {
            "Electron.app/Contents/MacOS/Electron"
        } else if cfg!(windows) {
            "electron.exe"
        } else {
            "electron"
        };
        let err = resolve_electron(app.to_str().unwrap(), &[]).unwrap_err().to_string();
        assert!(err.contains("npm install electron"), "{err}");
        let exe = root.path().join("node_modules").join("electron").join("dist").join(binary);
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(&exe, "").unwrap();
        let (found, args) = resolve_electron(app.to_str().unwrap(), &["--x".into()]).unwrap();
        assert_eq!(std::fs::canonicalize(&found).unwrap(), std::fs::canonicalize(&exe).unwrap());
        assert_eq!(args, [app.to_str().unwrap().to_string(), "--x".into()]);
        let script = app.join("main.js");
        let (_, args) = resolve_electron(script.to_str().unwrap(), &[]).unwrap();
        assert_eq!(args, [script.to_str().unwrap().to_string()]);
        // An executable (here the binary itself) is run as it is.
        let (found, args) = resolve_electron(exe.to_str().unwrap(), &[".".into()]).unwrap();
        assert_eq!((found.as_str(), args), (exe.to_str().unwrap(), vec![".".to_string()]));
        assert!(resolve_electron("/no/such/app", &[]).is_err());
        // A macOS app bundle runs the executable named after it.
        let bundle = root.path().join("Foo.app");
        let inner = bundle.join("Contents").join("MacOS").join("Foo");
        std::fs::create_dir_all(inner.parent().unwrap()).unwrap();
        std::fs::write(&inner, "").unwrap();
        let (found, args) = resolve_electron(bundle.to_str().unwrap(), &[]).unwrap();
        assert_eq!((found.as_str(), args.len()), (inner.to_str().unwrap(), 0));
    }
}
