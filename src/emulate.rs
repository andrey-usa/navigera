//! `set …`: what the page sees of its device and network — viewport, device
//! presets, media features, location, locale, time zone, user agent, extra
//! headers, offline. Each setting becomes CDP calls applied to every tab
//! (and replayed on tabs opened later, see `BrowserSession::set_override`).

use anyhow::{bail, Result};
use serde_json::{json, Value};

/// The rule-based network call and the older one a browser without it has.
pub const BY_RULE: &str = "Network.emulateNetworkConditionsByRule";

/// Whether a CDP error says the browser has no such method (-32601).
pub fn method_missing(err: &str) -> bool {
    err.contains("-32601") || err.contains("wasn't found")
}

/// `Network.emulateNetworkConditions` for a call to [`BY_RULE`]: the first
/// rule's conditions (offline, latency, throughput), or no emulation for an
/// empty list. The old call has no URL pattern; every request is affected,
/// which is what `set offline` asks for anyway.
pub fn without_rule(params: &Value) -> (&'static str, Value) {
    let rule = params["matchedNetworkConditions"].get(0);
    let get = |k: &str, d: Value| rule.and_then(|r| r.get(k)).cloned().unwrap_or(d);
    (
        "Network.emulateNetworkConditions",
        json!({
            "offline": get("offline", json!(false)),
            "latency": get("latency", json!(0)),
            "downloadThroughput": get("downloadThroughput", json!(-1)),
            "uploadThroughput": get("uploadThroughput", json!(-1)),
        }),
    )
}

/// A device: viewport, pixel ratio, touch, user agent.
pub struct Device {
    pub name: &'static str,
    pub width: u32,
    pub height: u32,
    pub scale: f64,
    pub mobile: bool,
    pub ua: &'static str,
}

const IOS_UA: &str = "Mozilla/5.0 (iPhone; CPU iPhone OS 18_6 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.6 Mobile/15E148 Safari/604.1";
const IPAD_UA: &str = "Mozilla/5.0 (iPad; CPU OS 18_6 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.6 Mobile/15E148 Safari/604.1";
const ANDROID_UA: &str = "Mozilla/5.0 (Linux; Android 15; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/141.0.0.0 Mobile Safari/537.36";
const GALAXY_UA: &str = "Mozilla/5.0 (Linux; Android 15; SM-S921B) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/141.0.0.0 Mobile Safari/537.36";

/// Common viewports. An empty user agent keeps the browser's own.
pub const DEVICES: &[Device] = &[
    Device { name: "iPhone 15", width: 393, height: 852, scale: 3.0, mobile: true, ua: IOS_UA },
    Device { name: "iPhone 15 Pro Max", width: 430, height: 932, scale: 3.0, mobile: true, ua: IOS_UA },
    Device { name: "iPhone SE", width: 375, height: 667, scale: 2.0, mobile: true, ua: IOS_UA },
    Device { name: "Pixel 8", width: 412, height: 915, scale: 2.625, mobile: true, ua: ANDROID_UA },
    Device { name: "Galaxy S24", width: 360, height: 780, scale: 3.0, mobile: true, ua: GALAXY_UA },
    Device { name: "iPad Mini", width: 768, height: 1024, scale: 2.0, mobile: true, ua: IPAD_UA },
    Device { name: "iPad Pro 11", width: 834, height: 1194, scale: 2.0, mobile: true, ua: IPAD_UA },
    Device { name: "Laptop", width: 1366, height: 768, scale: 1.0, mobile: false, ua: "" },
    Device { name: "Desktop", width: 1920, height: 1080, scale: 1.0, mobile: false, ua: "" },
    Device { name: "iPhone SE (3rd gen)", width: 375, height: 667, scale: 2.0, mobile: true, ua: IOS_UA },
    Device { name: "iPhone 11", width: 414, height: 896, scale: 2.0, mobile: true, ua: IOS_UA },
    Device { name: "iPhone 12", width: 390, height: 844, scale: 3.0, mobile: true, ua: IOS_UA },
    Device { name: "iPhone 12 Mini", width: 375, height: 812, scale: 3.0, mobile: true, ua: IOS_UA },
    Device { name: "iPhone 12 Pro Max", width: 428, height: 926, scale: 3.0, mobile: true, ua: IOS_UA },
    Device { name: "iPhone 13", width: 390, height: 844, scale: 3.0, mobile: true, ua: IOS_UA },
    Device { name: "iPhone 13 Mini", width: 375, height: 812, scale: 3.0, mobile: true, ua: IOS_UA },
    Device { name: "iPhone 13 Pro Max", width: 428, height: 926, scale: 3.0, mobile: true, ua: IOS_UA },
    Device { name: "iPhone 14", width: 390, height: 844, scale: 3.0, mobile: true, ua: IOS_UA },
    Device { name: "iPhone 14 Plus", width: 428, height: 926, scale: 3.0, mobile: true, ua: IOS_UA },
    Device { name: "iPhone 14 Pro", width: 393, height: 852, scale: 3.0, mobile: true, ua: IOS_UA },
    Device { name: "iPhone 14 Pro Max", width: 430, height: 932, scale: 3.0, mobile: true, ua: IOS_UA },
    Device { name: "iPhone 15 Plus", width: 430, height: 932, scale: 3.0, mobile: true, ua: IOS_UA },
    Device { name: "iPhone 15 Pro", width: 393, height: 852, scale: 3.0, mobile: true, ua: IOS_UA },
    Device { name: "iPhone 16", width: 393, height: 852, scale: 3.0, mobile: true, ua: IOS_UA },
    Device { name: "iPhone 16 Plus", width: 430, height: 932, scale: 3.0, mobile: true, ua: IOS_UA },
    Device { name: "iPhone 16 Pro", width: 402, height: 874, scale: 3.0, mobile: true, ua: IOS_UA },
    Device { name: "iPhone 16 Pro Max", width: 440, height: 956, scale: 3.0, mobile: true, ua: IOS_UA },
    Device { name: "iPhone 16e", width: 390, height: 844, scale: 3.0, mobile: true, ua: IOS_UA },
    Device { name: "iPhone 17", width: 402, height: 874, scale: 3.0, mobile: true, ua: IOS_UA },
    Device { name: "iPhone 17 Pro", width: 402, height: 874, scale: 3.0, mobile: true, ua: IOS_UA },
    Device { name: "iPhone 17 Pro Max", width: 440, height: 956, scale: 3.0, mobile: true, ua: IOS_UA },
    Device { name: "iPhone Air", width: 420, height: 912, scale: 3.0, mobile: true, ua: IOS_UA },
    Device { name: "Pixel 5", width: 393, height: 851, scale: 2.75, mobile: true, ua: ANDROID_UA },
    Device { name: "Pixel 6", width: 412, height: 915, scale: 2.625, mobile: true, ua: ANDROID_UA },
    Device { name: "Pixel 7", width: 412, height: 915, scale: 2.625, mobile: true, ua: ANDROID_UA },
    Device { name: "Pixel 7 Pro", width: 412, height: 892, scale: 3.5, mobile: true, ua: ANDROID_UA },
    Device { name: "Pixel 8 Pro", width: 448, height: 997, scale: 3.0, mobile: true, ua: ANDROID_UA },
    Device { name: "Pixel 9", width: 360, height: 808, scale: 3.0, mobile: true, ua: ANDROID_UA },
    Device { name: "Pixel 9 Pro", width: 427, height: 952, scale: 3.0, mobile: true, ua: ANDROID_UA },
    Device { name: "Pixel 9 Pro XL", width: 448, height: 997, scale: 3.0, mobile: true, ua: ANDROID_UA },
    Device { name: "Pixel 10", width: 360, height: 808, scale: 3.0, mobile: true, ua: ANDROID_UA },
    Device { name: "Pixel 10 Pro", width: 427, height: 952, scale: 3.0, mobile: true, ua: ANDROID_UA },
    Device { name: "Pixel 10 Pro XL", width: 448, height: 997, scale: 3.0, mobile: true, ua: ANDROID_UA },
    Device { name: "Galaxy S8", width: 360, height: 740, scale: 3.0, mobile: true, ua: GALAXY_UA },
    Device { name: "Galaxy S9+", width: 320, height: 658, scale: 4.5, mobile: true, ua: GALAXY_UA },
    Device { name: "Galaxy A55", width: 480, height: 1040, scale: 2.25, mobile: true, ua: GALAXY_UA },
    Device { name: "Galaxy Z Flip 6", width: 360, height: 880, scale: 3.0, mobile: true, ua: GALAXY_UA },
    Device { name: "Galaxy Z Fold 6", width: 928, height: 1080, scale: 2.0, mobile: true, ua: GALAXY_UA },
    Device { name: "Galaxy Tab S4", width: 712, height: 1138, scale: 2.25, mobile: true, ua: GALAXY_UA },
    Device { name: "Galaxy Tab S9", width: 640, height: 1024, scale: 2.5, mobile: true, ua: GALAXY_UA },
    Device { name: "iPad (gen 7)", width: 810, height: 1080, scale: 2.0, mobile: true, ua: IPAD_UA },
    Device { name: "iPad (gen 11)", width: 656, height: 944, scale: 2.5, mobile: true, ua: IPAD_UA },
    Device { name: "Desktop HD", width: 1280, height: 720, scale: 1.0, mobile: false, ua: "" },
    Device { name: "Desktop HD HiDPI", width: 1280, height: 720, scale: 2.0, mobile: false, ua: "" },
];

/// The device a `set device` names, `None` for `off`; an empty or unknown
/// name is an error that lists the known ones.
pub fn device_named(values: &[String]) -> Result<Option<&'static Device>> {
    let name = values.join(" ");
    let known = || DEVICES.iter().map(|d| d.name).collect::<Vec<_>>().join(", ");
    if name.is_empty() || name == "list" {
        bail!("set device <name>; known: {}", known());
    }
    if off(&name) {
        return Ok(None);
    }
    device(&name).map(Some).ok_or_else(|| anyhow::anyhow!("set device: unknown {name:?}; known: {}", known()))
}

/// A device by name, ignoring case and spaces/dashes (`iphone-15`).
pub fn device(name: &str) -> Option<&'static Device> {
    let key = |s: &str| s.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_ascii_lowercase();
    DEVICES.iter().find(|d| key(d.name) == key(name))
}

/// The browser's permission names behind a name an agent uses (`camera`,
/// `microphone`, `clipboard`, …): `None` for one navigera does not know.
pub fn permission_names(name: &str) -> Option<&'static [&'static str]> {
    Some(match name.to_ascii_lowercase().as_str() {
        "geolocation" | "geo" | "location" => &["geolocation"],
        "notifications" | "notification" => &["notifications"],
        "camera" | "video" => &["camera"],
        "microphone" | "mic" | "audio" => &["microphone"],
        "clipboard" => &["clipboard-read", "clipboard-write"],
        "clipboard-read" => &["clipboard-read"],
        "clipboard-write" => &["clipboard-write"],
        "midi" => &["midi"],
        "sensors" | "motion" => &["accelerometer", "gyroscope", "magnetometer"],
        "background-sync" => &["background-sync"],
        _ => return None,
    })
}

/// What one `set` produces.
pub struct Plan {
    /// Override kind, so a later `set` of the same kind replaces it.
    pub kind: &'static str,
    /// CDP (method, params) for every tab; empty = the override is removed.
    pub calls: Vec<(&'static str, Value)>,
    /// Calls that undo an earlier override of this kind first.
    pub reset: Vec<(&'static str, Value)>,
    /// A browser permission to grant (geolocation).
    pub grant: Option<&'static str>,
    /// What the agent is told.
    pub result: Value,
}

/// What a `set device` does to the user agent. A session has one user agent,
/// whoever sets it, and the last write wins in open tabs and in new ones: a
/// device with a user agent sets it; a device without one (a laptop) and
/// `set device off` take back a user agent only a device set, so one from
/// `set ua` stays. Chrome and the WebDriver engines both go by this.
#[derive(Debug, PartialEq, Eq)]
pub enum UaStep {
    Set(&'static str),
    Clear,
    Keep,
}

/// [`UaStep`] for a device with user agent `ua` (`None`: `set device off`),
/// given whether the user agent in force is a device's.
pub fn device_ua_step(ua: Option<&'static str>, set_by_device: bool) -> UaStep {
    match ua.filter(|ua| !ua.is_empty()) {
        Some(ua) => UaStep::Set(ua),
        None if set_by_device => UaStep::Clear,
        None => UaStep::Keep,
    }
}

/// The page's viewport and pixel ratio: read before a viewport override is
/// set (the page's own), and before one is taken away when that is unknown
/// (what it shows under it), for [`viewport_back`].
pub const VIEWPORT_NOW: &str = "() => [innerWidth, innerHeight, devicePixelRatio]";

/// After `set viewport off` or `set device off`: the browser answers before
/// the page has its own viewport back, so for a frame or more a read still
/// sees the override's (right after `set device off` on Chrome 153, the
/// device's size in 3 to 9 of 10 fresh sessions; over chromedriver's BiDi
/// alike), and it gives the parts back one by one, through sizes that are
/// neither (a phone's layout viewport, then its screen with the pixel ratio
/// already back, then the window's: `[980, 2125, 3]`, `[393, 852, 1]`,
/// `[1440, 813, 1]`). So this answers once the page shows its own values
/// (`own`); with those unknown (`null`), once its size has left the one it
/// had under the override (`under`); or after `ms`. Polled, not waited on
/// `resize`: a page that keeps its size gets no event.
pub fn viewport_back() -> String {
    format!(
        "(under, own, ms) => new Promise((done) => {{
  {}
  const t0 = performance.now();
  const look = () => {{
    const now = [innerWidth, innerHeight, devicePixelRatio];
    const back = Array.isArray(own)
      ? now[0] === own[0] && now[1] === own[1] && now[2] === own[2]
      : !Array.isArray(under) || now[0] !== under[0] || now[1] !== under[1];
    if (back || performance.now() - t0 >= ms) return done(now);
    setTimeout(look, 5);
  }};
  look();
}})",
        crate::cdp::own_time::OWN
    )
}

/// How long [`viewport_back`] waits at most: reached only when the page's
/// own size changed while the override was on (its window was resized, or
/// it is a tab whose window differs from the one it was read in).
pub const VIEWPORT_BACK_MS: u64 = 1000;

fn off(v: &str) -> bool {
    matches!(v.to_ascii_lowercase().as_str(), "off" | "reset" | "none" | "clear" | "default")
}

fn num(raw: &str, what: &str) -> Result<f64> {
    raw.trim().parse::<f64>().map_err(|_| anyhow::anyhow!("set: {what} must be a number, got {raw:?}"))
}

fn metrics(width: u32, height: u32, scale: f64, mobile: bool) -> Value {
    json!({ "width": width, "height": height, "deviceScaleFactor": scale, "mobile": mobile,
            "screenWidth": width, "screenHeight": height })
}

/// Settings Lightpanda 1.0.x answers with success but ignores: refuse them
/// rather than report an emulation that isn't there.
fn lightpanda_refuses(what: &str, values: &[String]) -> Option<String> {
    let first = values.first().map(String::as_str).unwrap_or("");
    if off(first) {
        return None;
    }
    match what {
        "media" => Some("the lightpanda engine does not emulate media features (prefers-color-scheme, print)".into()),
        "offline" => Some("the lightpanda engine does not emulate going offline".into()),
        "network" | "throttle" => Some("the lightpanda engine does not emulate network speeds".into()),
        "cpu" => Some("the lightpanda engine does not emulate a slower CPU".into()),
        "locale" | "timezone" | "tz" => Some(format!(
            "the lightpanda engine takes its {what} at launch only (`lightpanda serve --{}`)",
            if what == "locale" { "locale" } else { "timezone" }
        )),
        "ua" | "user-agent" | "useragent" if values.join(" ").contains("Mozilla") => {
            Some("the lightpanda engine refuses user agents that contain \"Mozilla\"".into())
        }
        _ => None,
    }
}

/// Turn `set <what> <values…>` into CDP calls (`lightpanda`: only what that
/// engine really applies).
pub fn plan(
    what: &str,
    values: &[String],
    scale: Option<f64>,
    mobile: bool,
    accuracy: Option<f64>,
    lightpanda: bool,
) -> Result<Plan> {
    let first = values.first().map(String::as_str).unwrap_or("");
    if lightpanda {
        if let Some(why) = lightpanda_refuses(what, values) {
            bail!("set {what}: {why}");
        }
        // Never on, so nothing to undo: the engine knows neither call.
        if what == "offline" {
            return Ok(Plan {
                kind: "offline",
                calls: vec![],
                reset: vec![],
                grant: None,
                result: json!({ "offline": false }),
            });
        }
    }
    // `viewport` is one kind with `device`: a viewport replaces a device's
    // touch in open tabs as it does in tabs opened later.
    let reset_metrics = vec![("Emulation.clearDeviceMetricsOverride", json!({}))];
    let reset_touch: Vec<(&str, Value)> =
        if lightpanda { vec![] } else { vec![("Emulation.setTouchEmulationEnabled", json!({ "enabled": false }))] };
    Ok(match what {
        "viewport" => {
            if off(first) {
                let reset = [reset_metrics, reset_touch].concat();
                return Ok(Plan { kind: "viewport", calls: vec![], reset, grant: None, result: json!({ "viewport": "default" }) });
            }
            let (w, h) = match values {
                [w, h] => (num(w, "width")? as u32, num(h, "height")? as u32),
                [wh] if wh.contains('x') => {
                    let (w, h) = wh.split_once('x').expect("checked");
                    (num(w, "width")? as u32, num(h, "height")? as u32)
                }
                [] => bail!("set viewport needs a width and a height, as in `set viewport 1280 720` (or `off`)"),
                [one] => bail!(
                    "set viewport needs a width and a height, as in `set viewport 1280 720` or `1280x720`; got only {one:?}"
                ),
                _ => bail!("set viewport takes a width and a height, as in `set viewport 1280 720`; got {}", values.join(" ")),
            };
            let scale = scale.unwrap_or(1.0);
            Plan {
                kind: "viewport",
                calls: vec![("Emulation.setDeviceMetricsOverride", metrics(w, h, scale, mobile))],
                reset: reset_touch,
                grant: None,
                result: json!({ "viewport": [w, h], "scale": scale, "mobile": mobile }),
            }
        }
        "device" => {
            let Some(d) = device_named(values)? else {
                return Ok(Plan {
                    kind: "viewport",
                    calls: vec![],
                    reset: vec![
                        ("Emulation.clearDeviceMetricsOverride", json!({})),
                        ("Emulation.setTouchEmulationEnabled", json!({ "enabled": false })),
                    ],
                    grant: None,
                    result: json!({ "device": "default" }),
                });
            };
            let mut calls = vec![("Emulation.setDeviceMetricsOverride", metrics(d.width, d.height, d.scale, d.mobile))];
            let mut result = json!({ "device": d.name, "viewport": [d.width, d.height], "scale": d.scale, "mobile": d.mobile });
            if lightpanda {
                // Lightpanda applies the viewport only: no touch, and it
                // won't send a browser's user agent.
                result["note"] = json!("lightpanda: viewport only (its own user agent, no touch)");
            } else {
                // Chrome refuses `maxTouchPoints: 0` ("must be between 1 and
                // 16"), so a desktop device turns touch off with no count.
                // Its user agent goes through the session's one slot
                // ([`device_ua_step`]), not this kind.
                let touch = if d.mobile { json!({ "enabled": true, "maxTouchPoints": 5 }) } else { json!({ "enabled": false }) };
                calls.push(("Emulation.setTouchEmulationEnabled", touch));
            }
            Plan { kind: "viewport", calls, reset: vec![], grant: None, result }
        }
        "media" => {
            let mut media = "";
            let mut features = Vec::new();
            if !off(first) {
                for v in values {
                    match v.to_ascii_lowercase().as_str() {
                        "dark" | "light" => features.push(json!({ "name": "prefers-color-scheme", "value": v.to_ascii_lowercase() })),
                        "print" | "screen" => media = if v.eq_ignore_ascii_case("print") { "print" } else { "screen" },
                        "reduced-motion" | "reduce" => features.push(json!({ "name": "prefers-reduced-motion", "value": "reduce" })),
                        "forced-colors" => features.push(json!({ "name": "forced-colors", "value": "active" })),
                        other => bail!("set media takes dark|light|print|screen|reduced-motion|forced-colors|off, got {other:?}"),
                    }
                }
            }
            let reset = !media.is_empty() || !features.is_empty();
            Plan {
                kind: "media",
                calls: if reset { vec![("Emulation.setEmulatedMedia", json!({ "media": media, "features": features }))] } else { vec![] },
                reset: vec![("Emulation.setEmulatedMedia", json!({ "media": "", "features": [] }))],
                grant: None,
                result: json!({ "media": if reset { values.join(" ") } else { "default".into() } }),
            }
        }
        "geo" | "geolocation" | "location" => {
            if off(first) {
                return Ok(Plan {
                    kind: "geo",
                    calls: vec![],
                    reset: vec![("Emulation.clearGeolocationOverride", json!({}))],
                    grant: None,
                    result: json!({ "geo": "default" }),
                });
            }
            let [lat, lon] = values else { bail!("set geo <latitude> <longitude> [--accuracy <m>] (or `off`)") };
            let (lat, lon) = (num(lat, "latitude")?, num(lon, "longitude")?);
            if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
                bail!("set geo: latitude must be in -90..90 and longitude in -180..180");
            }
            let accuracy = accuracy.unwrap_or(50.0);
            Plan {
                kind: "geo",
                calls: vec![("Emulation.setGeolocationOverride", json!({ "latitude": lat, "longitude": lon, "accuracy": accuracy }))],
                reset: vec![],
                grant: Some("geolocation"),
                result: json!({ "geo": [lat, lon], "accuracy": accuracy }),
            }
        }
        "offline" => {
            let on = match first.to_ascii_lowercase().as_str() {
                "" | "on" | "true" | "1" => true,
                "off" | "false" | "0" => false,
                other => bail!("set offline takes on|off, got {other:?}"),
            };
            // Requests fail by a rule for every URL (an empty pattern), and
            // `navigator.onLine` follows from a state of its own: the two
            // calls that replace the deprecated `emulateNetworkConditions`.
            let state = |offline: bool| {
                json!({ "offline": offline, "latency": 0, "downloadThroughput": -1, "uploadThroughput": -1 })
            };
            Plan {
                kind: "offline",
                calls: if on {
                    vec![
                        (
                            "Network.emulateNetworkConditionsByRule",
                            json!({ "matchedNetworkConditions": [{
                                "urlPattern": "", "offline": true, "latency": 0,
                                "downloadThroughput": -1, "uploadThroughput": -1
                            }] }),
                        ),
                        ("Network.overrideNetworkState", state(true)),
                    ]
                } else {
                    vec![]
                },
                reset: vec![
                    ("Network.emulateNetworkConditionsByRule", json!({ "matchedNetworkConditions": [] })),
                    ("Network.overrideNetworkState", state(false)),
                ],
                grant: None,
                result: json!({ "offline": on }),
            }
        }
        "network" | "throttle" => {
            // Chrome DevTools' presets (latency ms, down and up kbit/s).
            let (name, latency, down, up) = match first.to_ascii_lowercase().as_str() {
                f if off(f) => ("off", 0.0, -1.0, -1.0),
                "slow-3g" | "3g" => ("slow-3g", 2000.0, 400.0, 400.0),
                "fast-3g" | "slow-4g" => ("fast-3g", 562.5, 1440.0, 675.0),
                "4g" | "fast-4g" => ("4g", 165.0, 8100.0, 1350.0),
                _ => {
                    let latency = num(first, "network: the latency (ms)")?;
                    let down = num(values.get(1).map(String::as_str).unwrap_or(""), "network: the download speed (kbit/s)")?;
                    let up = match values.get(2) {
                        Some(u) => num(u, "network: the upload speed (kbit/s)")?,
                        None => down,
                    };
                    if latency < 0.0 || down <= 0.0 || up <= 0.0 {
                        bail!("set network: a latency of 0 ms or more and speeds above 0 kbit/s");
                    }
                    ("custom", latency, down, up)
                }
            };
            let bytes = |kbit: f64| if kbit < 0.0 { -1.0 } else { kbit * 1000.0 / 8.0 };
            let state = |latency: f64, down: f64, up: f64| {
                json!({ "offline": false, "latency": latency, "downloadThroughput": bytes(down), "uploadThroughput": bytes(up) })
            };
            Plan {
                // One setting with `set offline`: the network's conditions.
                kind: "offline",
                calls: if name == "off" {
                    vec![]
                } else {
                    vec![
                        (
                            "Network.emulateNetworkConditionsByRule",
                            json!({ "matchedNetworkConditions": [{
                                "urlPattern": "", "offline": false, "latency": latency,
                                "downloadThroughput": bytes(down), "uploadThroughput": bytes(up)
                            }] }),
                        ),
                        ("Network.overrideNetworkState", state(latency, down, up)),
                    ]
                },
                reset: vec![
                    ("Network.emulateNetworkConditionsByRule", json!({ "matchedNetworkConditions": [] })),
                    ("Network.overrideNetworkState", state(0.0, -1.0, -1.0)),
                ],
                grant: None,
                result: if name == "off" {
                    json!({ "network": "default" })
                } else {
                    json!({ "network": name, "latency_ms": latency, "down_kbps": down, "up_kbps": up })
                },
            }
        }
        "cpu" => {
            // Chrome DevTools' presets: a mid-tier phone is about 4 times
            // slower than a laptop, a low-end one about 6 times.
            let rate = match first.to_ascii_lowercase().as_str() {
                "" => bail!("set cpu <how many times slower, e.g. 4> | mid-tier | low-end (or `off`)"),
                f if off(f) => 1.0,
                "mid-tier" | "mid-tier-mobile" | "mid" => 4.0,
                "low-end" | "low-end-mobile" | "low" => 6.0,
                f => num(f.trim_end_matches('x'), "cpu: the slowdown (4 means four times slower)")?,
            };
            if !(1.0..=100.0).contains(&rate) {
                bail!("set cpu: a slowdown from 1 (none) to 100, as in `set cpu 4`; got {first:?}");
            }
            Plan {
                kind: "cpu",
                calls: if rate == 1.0 { vec![] } else { vec![("Emulation.setCPUThrottlingRate", json!({ "rate": rate }))] },
                reset: vec![("Emulation.setCPUThrottlingRate", json!({ "rate": 1 }))],
                grant: None,
                result: if rate == 1.0 { json!({ "cpu": "default" }) } else { json!({ "cpu": rate }) },
            }
        }
        "headers" | "header" => {
            if off(first) {
                return Ok(Plan {
                    kind: "headers",
                    calls: vec![],
                    reset: vec![("Network.setExtraHTTPHeaders", json!({ "headers": {} }))],
                    grant: None,
                    result: json!({ "headers": {} }),
                });
            }
            // `{"X-A": "1"}` or `X-A: 1` pairs.
            let headers: serde_json::Map<String, Value> = if first.trim_start().starts_with('{') {
                match serde_json::from_str::<Value>(&values.join(" "))? {
                    Value::Object(map) => map.into_iter().map(|(k, v)| (k, json!(v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string())))).collect(),
                    _ => bail!("set headers: give a JSON object or `Name: value` pairs"),
                }
            } else {
                // `X-A: 1` arrives as two shell words: rejoin a bare value
                // with the `Name:` before it.
                let mut pairs: Vec<String> = Vec::new();
                for v in values {
                    match pairs.last_mut() {
                        Some(last) if last.trim_end().ends_with(':') => {
                            last.push(' ');
                            last.push_str(v);
                        }
                        _ => pairs.push(v.clone()),
                    }
                }
                pairs
                    .iter()
                    .map(|h| {
                        let (k, v) = h.split_once(':').ok_or_else(|| anyhow::anyhow!("set headers: {h:?} is not `Name: value`"))?;
                        Ok((k.trim().to_string(), json!(v.trim())))
                    })
                    .collect::<Result<_>>()?
            };
            Plan {
                kind: "headers",
                calls: vec![("Network.setExtraHTTPHeaders", json!({ "headers": headers }))],
                reset: vec![],
                grant: None,
                result: json!({ "headers": headers }),
            }
        }
        "ua" | "user-agent" | "useragent" => {
            let ua = values.join(" ");
            if ua.is_empty() {
                bail!("set ua <user agent string> (or `off`)");
            }
            Plan {
                kind: "ua",
                calls: if off(&ua) { vec![] } else { vec![("Emulation.setUserAgentOverride", json!({ "userAgent": ua }))] },
                // Chrome has no "clear": an empty string restores its own.
                reset: if off(&ua) { vec![("Emulation.setUserAgentOverride", json!({ "userAgent": "" }))] } else { vec![] },
                grant: None,
                result: json!({ "ua": if off(&ua) { "default".to_string() } else { ua } }),
            }
        }
        "locale" => {
            if first.is_empty() {
                bail!("set locale <BCP 47 tag, e.g. de-DE> (or `off`)");
            }
            Plan {
                kind: "locale",
                calls: if off(first) {
                    vec![]
                } else {
                    let asked = json!({ "userAgent": "", "acceptLanguage": languages(first) });
                    vec![("Emulation.setLocaleOverride", json!({ "locale": first })), (AGENT, asked)]
                },
                reset: if off(first) {
                    vec![("Emulation.setLocaleOverride", json!({})), (AGENT, json!({ "userAgent": "" }))]
                } else {
                    vec![]
                },
                grant: None,
                result: json!({ "locale": if off(first) { "default" } else { first } }),
            }
        }
        "timezone" | "tz" => {
            if first.is_empty() {
                bail!("set timezone <IANA zone, e.g. Europe/Berlin> (or `off`)");
            }
            Plan {
                kind: "timezone",
                calls: if off(first) { vec![] } else { vec![("Emulation.setTimezoneOverride", json!({ "timezoneId": first }))] },
                reset: if off(first) { vec![("Emulation.setTimezoneOverride", json!({ "timezoneId": "" }))] } else { vec![] },
                grant: None,
                result: json!({ "timezone": if off(first) { "default" } else { first } }),
            }
        }
        other => bail!("set: unknown setting {other:?}; settings: viewport, device, media, geo, offline, network, cpu, headers, ua, locale, timezone"),
    })
}

/// What sets the user agent and the languages of a page and its requests.
pub const AGENT: &str = "Emulation.setUserAgentOverride";

/// The languages a browser set to `tag` asks a site for: `de-DE,de`, sent
/// as `de-DE,de;q=0.9`.
fn languages(tag: &str) -> String {
    let tag = tag.replace('_', "-");
    match tag.split_once('-') {
        Some((language, _)) => format!("{tag},{language}"),
        None => tag,
    }
}

/// `set ua` and `set locale` go to the browser with one call, and it keeps
/// the last it got: each has what the other set.
pub fn agent_with_languages(
    overrides: &mut std::collections::BTreeMap<&'static str, Vec<(&'static str, Value)>>,
    reset: &mut [(&'static str, Value)],
) {
    let set = |kind: &str, key: &str| {
        let call = overrides.get(kind)?.iter().find(|(method, _)| *method == AGENT)?;
        call.1.get(key).cloned()
    };
    let mut both = json!({ "userAgent": set("ua", "userAgent").unwrap_or_else(|| json!("")) });
    if let Some(languages) = set("locale", "acceptLanguage") {
        both["acceptLanguage"] = languages;
    }
    for (method, params) in overrides.values_mut().flatten().chain(reset) {
        if *method == AGENT {
            *params = both.clone();
        }
    }
}

/// One WebDriver BiDi `emulation.*` command for a `set` (Firefox 160:
/// locale, timezone, a light or dark color scheme, offline, the user
/// agent; `null` takes the override away). The session adds the tabs it
/// applies to.
pub struct BidiPlan {
    pub method: &'static str,
    pub params: Value,
    pub result: Value,
}

/// The settings [`bidi_plan`] knows.
pub const BIDI_SETTINGS: &[&str] = &["locale", "timezone", "tz", "media", "offline", "ua", "user-agent", "useragent"];

pub fn bidi_plan(what: &str, values: &[String], engine: &str) -> Result<BidiPlan> {
    let first = values.first().map(String::as_str).unwrap_or("");
    let plan = |method, params, result| Ok(BidiPlan { method, params, result });
    match what {
        "locale" => {
            if first.is_empty() {
                bail!("set locale <BCP 47 tag, e.g. de-DE> (or `off`)");
            }
            let on = !off(first);
            plan(
                "emulation.setLocaleOverride",
                json!({ "locale": on.then_some(first) }),
                json!({ "locale": if on { first } else { "default" } }),
            )
        }
        "timezone" | "tz" => {
            if first.is_empty() {
                bail!("set timezone <IANA zone, e.g. Europe/Berlin> (or `off`)");
            }
            let on = !off(first);
            plan(
                "emulation.setTimezoneOverride",
                json!({ "timezone": on.then_some(first) }),
                json!({ "timezone": if on { first } else { "default" } }),
            )
        }
        "media" => {
            let scheme = match first.to_ascii_lowercase().as_str() {
                v if off(v) => None,
                v @ ("dark" | "light") if values.len() == 1 => Some(v.to_string()),
                _ => bail!(
                    "set media {}: the {engine} engine emulates the color scheme only (dark, light or off); \
                     print, reduced-motion and forced-colors are Chrome's: run it with --engine chrome",
                    values.join(" ")
                ),
            };
            let features = scheme.as_ref().map(|v| json!({ "prefers-color-scheme": v }));
            let shown = scheme.clone().unwrap_or_else(|| "default".into());
            plan("emulation.setMediaFeaturesOverride", json!({ "features": features }), json!({ "media": shown }))
        }
        "offline" => {
            let on = match first.to_ascii_lowercase().as_str() {
                "" | "on" | "true" | "1" => true,
                "off" | "false" | "0" => false,
                other => bail!("set offline takes on|off, got {other:?}"),
            };
            let conditions = on.then(|| json!({ "type": "offline" }));
            plan("emulation.setNetworkConditions", json!({ "networkConditions": conditions }), json!({ "offline": on }))
        }
        "ua" | "user-agent" | "useragent" => {
            let ua = values.join(" ");
            if ua.is_empty() {
                bail!("set ua <user agent string> (or `off`)");
            }
            let on = !off(&ua);
            let shown = if on { ua.clone() } else { "default".into() };
            plan("emulation.setUserAgentOverride", json!({ "userAgent": on.then_some(ua) }), json!({ "ua": shown }))
        }
        other => bail!(
            "set {other}: not on the {engine} engine yet (it emulates viewport, device, geo, locale, \
             timezone, media dark|light, offline and ua); run it with --engine chrome"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One call sets the user agent and the languages: each `set` keeps what
    /// the other did, in any order, and `off` takes only its own.
    #[test]
    fn the_user_agent_and_the_language_keep_each_other() {
        let mut overrides = std::collections::BTreeMap::new();
        let mut set = |what: &str, value: &str| {
            let plan = plan(what, &[value.to_string()], None, false, None, false).unwrap();
            let mut reset = plan.reset;
            match plan.calls.is_empty() {
                true => drop(overrides.remove(plan.kind)),
                false => drop(overrides.insert(plan.kind, plan.calls)),
            }
            agent_with_languages(&mut overrides, &mut reset);
            let sent = reset.iter().chain(overrides.get(plan.kind).into_iter().flatten()).cloned();
            let of_both = sent.filter(|(method, _)| *method == AGENT).map(|(_, params)| params).next_back().unwrap();
            // A new tab gets every setting: they say the same.
            assert!(overrides.values().flatten().all(|(method, params)| *method != AGENT || *params == of_both));
            of_both
        };
        assert_eq!(set("locale", "de-DE"), json!({ "userAgent": "", "acceptLanguage": "de-DE,de" }));
        assert_eq!(set("ua", "Mine/1.0"), json!({ "userAgent": "Mine/1.0", "acceptLanguage": "de-DE,de" }));
        assert_eq!(set("locale", "pt_BR"), json!({ "userAgent": "Mine/1.0", "acceptLanguage": "pt-BR,pt" }));
        assert_eq!(set("ua", "off"), json!({ "userAgent": "", "acceptLanguage": "pt-BR,pt" }));
        assert_eq!(set("ua", "Mine/2.0"), json!({ "userAgent": "Mine/2.0", "acceptLanguage": "pt-BR,pt" }));
        assert_eq!(set("locale", "off"), json!({ "userAgent": "Mine/2.0" }));
        assert_eq!(set("locale", "fr"), json!({ "userAgent": "Mine/2.0", "acceptLanguage": "fr" }));
    }

    fn v(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_device_takes_back_only_a_user_agent_a_device_set() {
        let phone = Some("Mozilla/5.0 (iPhone)");
        assert_eq!(device_ua_step(phone, false), UaStep::Set("Mozilla/5.0 (iPhone)"), "over a `set ua` too");
        assert_eq!(device_ua_step(phone, true), UaStep::Set("Mozilla/5.0 (iPhone)"));
        for laptop_or_off in [Some(""), None] {
            assert_eq!(device_ua_step(laptop_or_off, true), UaStep::Clear, "a device's goes");
            assert_eq!(device_ua_step(laptop_or_off, false), UaStep::Keep, "a `set ua` stays");
        }
        let laptop = device_named(&v(&["Laptop"])).unwrap().unwrap();
        let plan = plan("device", &v(&["iPhone 15"]), None, false, None, false).unwrap();
        assert!(plan.calls.iter().all(|(m, _)| *m != "Emulation.setUserAgentOverride"), "{:?}", plan.calls);
        assert_eq!(device_ua_step(Some(laptop.ua), true), UaStep::Clear);
    }

    #[test]
    fn bidi_plans_say_what_firefox_takes() {
        let p = bidi_plan("media", &v(&["dark"]), "firefox").unwrap();
        assert_eq!(p.params, json!({ "features": { "prefers-color-scheme": "dark" } }));
        assert_eq!(bidi_plan("media", &v(&["off"]), "firefox").unwrap().params, json!({ "features": null }));
        assert!(bidi_plan("media", &v(&["print"]), "firefox").err().unwrap().to_string().contains("--engine chrome"));
        assert!(bidi_plan("media", &v(&["dark", "print"]), "firefox").is_err());
        assert_eq!(
            bidi_plan("tz", &v(&["Asia/Tokyo"]), "firefox").unwrap().params,
            json!({ "timezone": "Asia/Tokyo" })
        );
        assert_eq!(bidi_plan("locale", &v(&["reset"]), "firefox").unwrap().params, json!({ "locale": null }));
        let ua = bidi_plan("ua", &v(&["Bot/1.0", "(x)"]), "firefox").unwrap();
        assert_eq!((ua.params, ua.result), (json!({ "userAgent": "Bot/1.0 (x)" }), json!({ "ua": "Bot/1.0 (x)" })));
        assert_eq!(
            bidi_plan("offline", &v(&[]), "firefox").unwrap().params,
            json!({ "networkConditions": { "type": "offline" } })
        );
        assert_eq!(bidi_plan("offline", &v(&["off"]), "firefox").unwrap().params, json!({ "networkConditions": null }));
        assert!(bidi_plan("cpu", &v(&["4"]), "firefox").is_err());
        for what in BIDI_SETTINGS {
            assert!(crate::protocol::SETTINGS.contains(what), "{what}");
        }
    }

    #[test]
    fn devices_by_loose_name() {
        assert_eq!(device("iphone-15").unwrap().name, "iPhone 15");
        assert_eq!(device("Pixel 8").unwrap().width, 412);
        assert!(device("nokia 3310").is_none());
    }

    #[test]
    fn every_device_has_its_own_name_and_a_sane_size() {
        let key = |s: &str| s.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_ascii_lowercase();
        let mut keys: Vec<String> = DEVICES.iter().map(|d| key(d.name)).collect();
        keys.sort();
        let total = keys.len();
        keys.dedup();
        assert_eq!(keys.len(), total, "two devices share a loose name");
        assert!(total >= 50, "{total} devices");
        for d in DEVICES {
            assert!((300..=2000).contains(&d.width) && (500..=2000).contains(&d.height), "{}", d.name);
            assert!((1.0..=5.0).contains(&d.scale), "{}", d.name);
            assert_eq!(device(d.name).unwrap().name, d.name);
        }
        assert_eq!(device("iphone 16 pro max").unwrap().width, 440);
        assert_eq!(device("pixel-9").unwrap().height, 808);
    }

    #[test]
    fn permission_names_map_to_the_browsers() {
        assert_eq!(permission_names("Camera"), Some(&["camera"][..]));
        assert_eq!(permission_names("clipboard").map(<[_]>::len), Some(2));
        assert!(permission_names("teleport").is_none());
    }

    #[test]
    fn plans() {
        let p = plan("viewport", &v(&["390", "844"]), Some(3.0), true, None, false).unwrap();
        assert_eq!(p.calls[0].1["width"], 390);
        assert_eq!(p.calls[0].1["deviceScaleFactor"], 3.0);
        assert_eq!(plan("viewport", &v(&["1280x720"]), None, false, None, false).unwrap().calls[0].1["height"], 720);
        let p = plan("device", &v(&["iPhone", "15"]), None, false, None, false).unwrap();
        assert_eq!(p.kind, "viewport");
        assert_eq!(p.calls.len(), 2, "metrics and touch; its user agent goes through the `ua` slot");
        let p = plan("network", &v(&["slow-3g"]), None, false, None, false).unwrap();
        assert_eq!(p.kind, "offline", "one network setting with offline");
        assert_eq!(p.calls[0].1["matchedNetworkConditions"][0]["latency"], 2000.0);
        assert_eq!(p.calls[0].1["matchedNetworkConditions"][0]["downloadThroughput"], 50_000.0);
        let p = plan("network", &v(&["100", "800"]), None, false, None, false).unwrap();
        assert_eq!(p.result, json!({"network": "custom", "latency_ms": 100.0, "down_kbps": 800.0, "up_kbps": 800.0}));
        assert!(plan("network", &v(&["off"]), None, false, None, false).unwrap().calls.is_empty());
        assert!(plan("network", &v(&["warp"]), None, false, None, false).is_err());
        assert!(plan("network", &v(&["slow-3g"]), None, false, None, true).is_err());
        let p = plan("cpu", &v(&["4"]), None, false, None, false).unwrap();
        assert_eq!(
            (p.kind, p.calls[0].0, p.calls[0].1["rate"].as_f64()),
            ("cpu", "Emulation.setCPUThrottlingRate", Some(4.0))
        );
        assert_eq!(plan("cpu", &v(&["low-end"]), None, false, None, false).unwrap().result, json!({"cpu": 6.0}));
        assert_eq!(plan("cpu", &v(&["2.5x"]), None, false, None, false).unwrap().result, json!({"cpu": 2.5}));
        let p = plan("cpu", &v(&["off"]), None, false, None, false).unwrap();
        assert!(p.calls.is_empty() && p.reset[0].1["rate"] == 1, "off undoes it");
        assert!(plan("cpu", &v(&["0.5"]), None, false, None, false).is_err());
        assert!(plan("cpu", &v(&["fast"]), None, false, None, false).is_err());
        assert!(plan("cpu", &v(&["4"]), None, false, None, true).is_err());
        let p = plan("media", &v(&["dark", "print"]), None, false, None, false).unwrap();
        assert_eq!(p.calls[0].1["media"], "print");
        assert_eq!(p.calls[0].1["features"][0]["value"], "dark");
        assert!(plan("media", &v(&["off"]), None, false, None, false).unwrap().calls.is_empty());
        let p = plan("geo", &v(&["52.52", "13.405"]), None, false, None, false).unwrap();
        assert_eq!(p.grant, Some("geolocation"));
        assert!(plan("geo", &v(&["91", "0"]), None, false, None, false).is_err());
        let p = plan("headers", &v(&["X-A: 1", "X-B:two"]), None, false, None, false).unwrap();
        assert_eq!(p.calls[0].1["headers"]["X-B"], "two");
        let p = plan("headers", &v(&[r#"{"X-C": 3}"#]), None, false, None, false).unwrap();
        assert_eq!(p.calls[0].1["headers"]["X-C"], "3");
        assert!(plan("offline", &v(&["off"]), None, false, None, false).unwrap().calls.is_empty());
        // Not the deprecated `emulateNetworkConditions`: a rule for every URL
        // and the navigator state, both undone by `off`.
        let p = plan("offline", &v(&["on"]), None, false, None, false).unwrap();
        let methods: Vec<&str> = p.calls.iter().chain(p.reset.iter()).map(|(m, _)| *m).collect();
        assert_eq!(
            methods,
            [
                "Network.emulateNetworkConditionsByRule",
                "Network.overrideNetworkState",
                "Network.emulateNetworkConditionsByRule",
                "Network.overrideNetworkState"
            ]
        );
        assert_eq!(p.calls[0].1["matchedNetworkConditions"][0]["offline"], true);
        assert_eq!(p.calls[0].1["matchedNetworkConditions"][0]["urlPattern"], "");
        assert_eq!(p.reset[0].1["matchedNetworkConditions"], serde_json::json!([]));
        assert!(plan("wat", &v(&[]), None, false, None, false).is_err());
        let p = plan("headers", &v(&["X-D:", "4"]), None, false, None, false).unwrap();
        assert_eq!(p.calls[0].1["headers"]["X-D"], "4");
        // Lightpanda: refused rather than silently ignored; device = viewport only.
        assert!(plan("media", &v(&["dark"]), None, false, None, true).is_err());
        assert!(plan("timezone", &v(&["Asia/Tokyo"]), None, false, None, true).is_err());
        assert!(plan("ua", &v(&["Mozilla/5.0"]), None, false, None, true).is_err());
        assert!(plan("media", &v(&["off"]), None, false, None, true).is_ok());
        assert!(plan("offline", &v(&["on"]), None, false, None, true).is_err());
        let p = plan("offline", &v(&["off"]), None, false, None, true).unwrap();
        assert!(p.calls.is_empty() && p.reset.is_empty(), "nothing the engine would refuse");
        assert_eq!(plan("device", &v(&["Pixel 8"]), None, false, None, true).unwrap().calls.len(), 1);
    }

    #[test]
    fn a_browser_without_the_rule_call_gets_the_older_one() {
        let p = plan("offline", &v(&["on"]), None, false, None, false).unwrap();
        let (m, params) = without_rule(&p.calls[0].1);
        assert_eq!(m, "Network.emulateNetworkConditions");
        assert_eq!(params, json!({"offline": true, "latency": 0, "downloadThroughput": -1, "uploadThroughput": -1}));
        let (_, off) = without_rule(&p.reset[0].1);
        assert_eq!(off["offline"], false);
        assert_eq!(off["downloadThroughput"], -1);
        let shown = r#"Network.emulateNetworkConditionsByRule: the browser refused Network.emulateNetworkConditionsByRule: {"code":-32601,"message":"'Network.emulateNetworkConditionsByRule' wasn't found"}"#;
        assert!(method_missing(shown));
        assert!(method_missing(r#"{"code":-32601}"#));
        assert!(!method_missing("timed out"));
        assert!(!method_missing(r#"{"code":-32602,"message":"Invalid parameters"}"#));
    }
}
