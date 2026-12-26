//! Proxies from the environment, read as curl reads them, for the
//! connections navigera opens itself: a `wss://` DevTools endpoint goes
//! through `https_proxy`/`HTTPS_PROXY` (or `all_proxy`) as an HTTP CONNECT
//! tunnel, unless `no_proxy` names its host; the `http` feature's requests
//! use the same rules. Credentials in the proxy's URL
//! (`http://user:password@host:port`, percent-encoded) are sent as Basic
//! auth and never shown: messages name the proxy by host and port.
//!
//! And how Chrome itself gets out here ([`of_browser`]).

use anyhow::{anyhow, bail, Result};

use crate::domains::{of_this_computer, DomainPolicy};

/// The proxy curl would use for `host` over https (`secure`) or http, by
/// the variable that set it: `(variable, url)`.
pub fn configured(secure: bool, host: &str) -> Option<(&'static str, String)> {
    let names: &[&'static str] = if secure {
        &["https_proxy", "HTTPS_PROXY", "all_proxy", "ALL_PROXY"]
    } else {
        // curl ignores HTTP_PROXY in capitals (a CGI server sets it from a header).
        &["http_proxy", "all_proxy", "ALL_PROXY"]
    };
    let (name, url) = names
        .iter()
        .find_map(|n| std::env::var(n).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty()).map(|v| (*n, v)))?;
    let skip = ["no_proxy", "NO_PROXY"].iter().find_map(|n| std::env::var(n).ok()).unwrap_or_default();
    if no_proxy(&skip, host) {
        return None;
    }
    Some((name, url))
}

/// Whether `host` is in a `no_proxy` list: `*`, a name (its subdomains
/// too), `.suffix`, an address, or an address range (`10.0.0.0/8`).
pub fn no_proxy(list: &str, host: &str) -> bool {
    let host = host.trim_start_matches('[').trim_end_matches(']').to_ascii_lowercase();
    let ip: Option<std::net::IpAddr> = host.parse().ok();
    list.split(',').map(|e| e.trim().to_ascii_lowercase()).filter(|e| !e.is_empty()).any(|e| {
        if e == "*" {
            return true;
        }
        if let (Some(ip), Some((net, bits))) = (ip, e.split_once('/')) {
            let net = net.trim_start_matches('[').trim_end_matches(']');
            let (Ok(net), Ok(bits)) = (net.parse::<std::net::IpAddr>(), bits.parse::<u32>()) else { return false };
            return in_range(ip, net, bits);
        }
        let e = e.trim_start_matches("*.").trim_start_matches('.');
        let e = e.trim_start_matches('[').trim_end_matches(']');
        host == e || (host.ends_with(e) && host[..host.len() - e.len()].ends_with('.'))
    })
}

fn in_range(ip: std::net::IpAddr, net: std::net::IpAddr, bits: u32) -> bool {
    use std::net::IpAddr::{V4, V6};
    match (ip, net) {
        (V4(a), V4(n)) if bits <= 32 => {
            let mask = if bits == 0 { 0 } else { u32::MAX << (32 - bits) };
            u32::from(a) & mask == u32::from(n) & mask
        }
        (V6(a), V6(n)) if bits <= 128 => {
            let mask = if bits == 0 { 0 } else { u128::MAX << (128 - bits) };
            u128::from(a) & mask == u128::from(n) & mask
        }
        _ => false,
    }
}

/// How a Chrome gets to the sites on a list.
#[derive(Debug, PartialEq)]
pub enum Way {
    /// Straight to them.
    Straight,
    /// Through proxies that navigera can speak to as well.
    Through(Proxies),
    /// Through one that it can't, or that only Chrome finds: where it is set.
    Unknown(String),
}

/// How a Chrome launched with `flags` gets to the sites on `list`, or to any
/// where there is none: what a flag says, or the environment (on Linux, as Chromium's
/// `proxy_config_service_linux.cc` reads it), or the system's settings. A
/// browser context closed to the list ([`crate::domains`]) goes straight to
/// them, or through navigera ([`crate::relay`]) to the proxy; where that
/// can't be done, the list is held at the requests.
///
/// Not seen: a proxy the network announces (WPAD), and one an administrator
/// sets by Chrome policy. `--proxy-server` in `NAVIGERA_EXTRA_FLAGS` names
/// either, and a failed `goto` says so.
pub fn of_browser(flags: &[String], list: Option<&DomainPolicy>) -> Way {
    let given = |name: &str| {
        let values = flags.iter().rev().filter_map(|f| f.strip_prefix(name));
        values.filter(|rest| rest.is_empty() || rest.starts_with('=')).map(|rest| rest.trim_start_matches('=')).next()
    };
    let set = |flag: &str| Way::Unknown(format!("the browser has {flag}"));
    if given("--no-proxy-server").is_some() {
        return Way::Straight;
    }
    if let Some(flag) = ["--proxy-pac-url", "--proxy-auto-detect"].iter().find(|f| given(f).is_some()) {
        return set(flag);
    }
    let proxies = if let Some(url) = given("--proxy-server") {
        // Its own list of names to go around it, in Chrome's own terms.
        if given("--proxy-bypass-list").is_some() {
            return set("--proxy-bypass-list");
        }
        let Read::Http(proxy) = Proxy::of_browser(url, "--proxy-server") else { return set("--proxy-server") };
        Proxies { http: Some(proxy.clone()), secure: Some(proxy), skip: String::new() }
    } else {
        match system_proxy() {
            Way::Through(proxies) => proxies,
            Way::Unknown(why) if !list.is_some_and(|l| l.all_go_around(of_this_computer)) => {
                return Way::Unknown(why);
            }
            _ => return Way::Straight,
        }
    };
    if list.is_some_and(|l| l.all_go_around(|name| proxies.go_around(name))) {
        return Way::Straight;
    }
    Way::Through(proxies)
}

/// Whether a flag or a variable gives a proxy's address with a login in it.
pub fn login_named(flags: &[String]) -> bool {
    let variable = |(name, value): (std::ffi::OsString, std::ffi::OsString)| {
        name.to_string_lossy().to_ascii_lowercase().ends_with("_proxy") && value.to_string_lossy().contains('@')
    };
    flags.iter().any(|f| f.starts_with("--proxy-server=") && f.contains('@')) || std::env::vars_os().any(variable)
}

/// The proxies of a Chrome launched with `flags`, if the address of one has
/// a login in it. Chrome leaves that out and asks its user, so that no page
/// opens where there is none.
pub fn with_a_login(flags: &[String]) -> Option<Proxies> {
    // Seldom: only then is the system asked, which takes a program of its own.
    if !login_named(flags) {
        return None;
    }
    match of_browser(flags, None) {
        Way::Through(proxies) if proxies.have_a_login() => Some(proxies),
        _ => None,
    }
}

/// `flag` as Chrome gets it: it takes no login in `--proxy-server`, and
/// others on this computer can read its command line.
pub fn without_login(flag: String) -> String {
    const NAME: &str = "--proxy-server";
    match flag.strip_prefix(NAME).and_then(|f| f.strip_prefix('=')).map(|url| Proxy::of_browser(url, NAME)) {
        Some(Read::Http(proxy)) if proxy.auth.is_some() => format!("{NAME}=http://{}:{}", proxy.host, proxy.port),
        _ => flag,
    }
}

/// The proxies Chrome goes through, by what it opens.
#[derive(Debug, Clone, PartialEq)]
pub struct Proxies {
    /// Addresses with `http://`.
    http: Option<Proxy>,
    /// Those with `https://`, and WebSockets.
    secure: Option<Proxy>,
    /// `no_proxy`: the names that go around them.
    skip: String,
}

impl Proxies {
    /// Whether a name goes around every proxy: this computer's own, which
    /// Chrome never sends to one, and those `no_proxy` exempts.
    pub fn go_around(&self, name: &str) -> bool {
        of_this_computer(name) || no_proxy(&self.skip, name)
    }

    /// The one on the way to a site, if any: `tunnel` for https and for
    /// WebSockets of either kind. Chrome sends those through https's proxy,
    /// and where there is none a WebSocket through http's.
    pub fn to(&self, host: &str, port: u16, tunnel: bool) -> Option<&Proxy> {
        if self.go_around(host) {
            return None;
        }
        if tunnel {
            return self.secure.as_ref().or(self.http.as_ref().filter(|_| port != 443));
        }
        self.http.as_ref()
    }

    /// Whether the address of one has a login in it.
    pub fn have_a_login(&self) -> bool {
        [&self.http, &self.secure].into_iter().flatten().any(|proxy| proxy.auth.is_some())
    }
}

/// What a proxy's address says to Chrome.
#[derive(Debug, PartialEq)]
enum Read {
    /// An HTTP proxy.
    Http(Proxy),
    /// A proxy of another kind (SOCKS, or one reached over TLS), or several.
    Other,
    /// Nothing: Chrome leaves such an address out.
    Nothing,
}

/// The environment's proxies, or that the desktop names one.
#[cfg(all(unix, not(target_os = "macos")))]
fn system_proxy() -> Way {
    match desktop_proxy() {
        Some(true) => Way::Unknown("the desktop's settings name a proxy".to_string()),
        Some(false) => Way::Straight,
        None => environment(&|name| std::env::var(name).ok()),
    }
}

/// The variables that lead Chrome to a proxy, in the order it reads them;
/// each name in lower case first, then in capitals.
const VARIABLES: [[&str; 2]; 5] = [
    ["auto_proxy", "AUTO_PROXY"],
    ["all_proxy", "ALL_PROXY"],
    ["https_proxy", "HTTPS_PROXY"],
    ["http_proxy", "HTTP_PROXY"],
    ["socks_server", "SOCKS_SERVER"],
];

/// The one of the two names that is set, and to what.
fn set(names: [&'static str; 2], var: &dyn Fn(&str) -> Option<String>) -> Option<(&'static str, String)> {
    names.into_iter().find_map(|n| Some((n, var(n)?.trim().to_string())).filter(|(_, v)| !v.is_empty()))
}

/// All of the environment that Chrome looks at for a proxy, for telling one
/// environment from another: without the logins, which it leaves out.
pub fn surroundings(var: &dyn Fn(&str) -> Option<String>) -> String {
    let others = [["socks_version", "SOCKS_VERSION"], ["no_proxy", "NO_PROXY"], ["XDG_CURRENT_DESKTOP"; 2]];
    let mut text = String::new();
    for names in VARIABLES.into_iter().chain(others) {
        let Some((_, value)) = set(names, var) else { continue };
        let scheme = value.find("://").map_or(0, |at| at + 3);
        let place = value.rfind('@').map_or(scheme, |at| at + 1).max(scheme);
        text.push_str(&format!("{} {}{}\n", names[0], &value[..scheme], &value[place..]));
    }
    text
}

/// The environment as Chrome reads it: `auto_proxy`, then `all_proxy`, then
/// one for each kind of address, then `socks_server`.
#[cfg(any(test, all(unix, not(target_os = "macos"))))]
fn environment(var: &dyn Fn(&str) -> Option<String>) -> Way {
    let set = |names| set(names, var);
    let [auto, all, secure, http, socks] = VARIABLES.map(set);
    let unknown = |name: &str| Way::Unknown(format!("${name} names a proxy"));
    if let Some((name, _)) = auto {
        return unknown(name);
    }
    let skip = set(["no_proxy", "NO_PROXY"]).map(|(_, list)| list).unwrap_or_default();
    if let Some((name, url)) = all {
        match Proxy::of_browser(&url, name) {
            Read::Http(proxy) => {
                return Way::Through(Proxies { http: Some(proxy.clone()), secure: Some(proxy), skip });
            }
            Read::Other => return unknown(name),
            Read::Nothing => {}
        }
    }
    let mut proxies = Proxies { http: None, secure: None, skip };
    for (given, to) in [(secure, &mut proxies.secure), (http, &mut proxies.http)] {
        let Some((name, url)) = given else { continue };
        match Proxy::of_browser(&url, name) {
            Read::Http(proxy) => *to = Some(proxy),
            Read::Other => return unknown(name),
            Read::Nothing => {}
        }
    }
    match socks {
        _ if proxies.http.is_some() || proxies.secure.is_some() => Way::Through(proxies),
        Some((name, _)) => unknown(name),
        None => Way::Straight,
    }
}

/// Whether GNOME's or KDE's own settings name a proxy: Chrome follows them
/// there, and the environment only where they say nothing.
#[cfg(all(unix, not(target_os = "macos")))]
fn desktop_proxy() -> Option<bool> {
    let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default().to_ascii_lowercase();
    let on = |names: &[&str]| desktop.split(':').any(|d| names.contains(&d));
    if on(&["gnome", "unity", "x-cinnamon", "pantheon", "deepin", "ukui"]) {
        let asked = std::process::Command::new("gsettings").args(["get", "org.gnome.system.proxy", "mode"]).output();
        let mode = String::from_utf8_lossy(&asked.ok()?.stdout).trim().trim_matches('\'').to_string();
        return (!mode.is_empty()).then_some(mode != "none");
    }
    if !on(&["kde"]) {
        return None;
    }
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| std::path::Path::new(&h).join(".config")));
    kde_proxy(&std::fs::read_to_string(config?.join("kioslaverc")).ok()?)
}

/// Whether KDE's `kioslaverc` turns a proxy on (0: none), if it says.
#[cfg(any(test, all(unix, not(target_os = "macos"))))]
fn kde_proxy(settings: &str) -> Option<bool> {
    settings.lines().find_map(|l| l.trim().strip_prefix("ProxyType=")).map(|kind| kind.trim() != "0")
}

#[cfg(target_os = "macos")]
fn system_proxy() -> Way {
    let asked = std::process::Command::new("/usr/sbin/scutil").arg("--proxy").output();
    match asked.is_ok_and(|out| scutil_proxy(&String::from_utf8_lossy(&out.stdout))) {
        true => Way::Unknown("the system's settings name a proxy".to_string()),
        false => Way::Straight,
    }
}

/// Whether `scutil --proxy` lists a proxy that is on.
#[cfg(any(test, target_os = "macos"))]
fn scutil_proxy(settings: &str) -> bool {
    settings.lines().filter_map(|l| l.split_once(" : ")).any(|(name, value)| {
        matches!(
            name.trim(),
            "HTTPEnable" | "HTTPSEnable" | "SOCKSEnable" | "ProxyAutoConfigEnable" | "ProxyAutoDiscoveryEnable"
        ) && value.trim() == "1"
    })
}

/// The user's internet settings, asked as Chrome asks for them. "Detect
/// settings automatically" alone doesn't count: Windows has it on for
/// everyone, and most networks announce nothing.
#[cfg(windows)]
fn system_proxy() -> Way {
    use std::ffi::c_void;
    #[repr(C)]
    struct Settings {
        auto_detect: i32,
        auto_config_url: *mut u16,
        proxy: *mut u16,
        bypass: *mut u16,
    }
    #[link(name = "winhttp")]
    extern "system" {
        fn WinHttpGetIEProxyConfigForCurrentUser(settings: *mut Settings) -> i32;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GlobalFree(memory: *mut c_void) -> *mut c_void;
    }
    let none = std::ptr::null_mut();
    let mut settings = Settings { auto_detect: 0, auto_config_url: none, proxy: none, bypass: none };
    // SAFETY: `settings` is the structure the call fills in, alive for its
    // duration; each string it returns is freed once, as its page asks, and
    // not used after.
    let named = unsafe {
        if WinHttpGetIEProxyConfigForCurrentUser(&mut settings) == 0 {
            return Way::Straight;
        }
        let named = !settings.auto_config_url.is_null() || !settings.proxy.is_null();
        for text in [settings.auto_config_url, settings.proxy, settings.bypass] {
            if !text.is_null() {
                GlobalFree(text.cast());
            }
        }
        named
    };
    match named {
        true => Way::Unknown("the system's settings name a proxy".to_string()),
        false => Way::Straight,
    }
}

#[cfg(not(any(unix, windows)))]
fn system_proxy() -> Way {
    Way::Straight
}

/// An HTTP proxy that tunnels with CONNECT.
#[derive(Debug, Clone, PartialEq)]
pub struct Proxy {
    /// As written (an IPv6 address keeps its brackets).
    pub host: String,
    pub port: u16,
    /// `user:password`, decoded, then base64 for `Proxy-Authorization`.
    auth: Option<String>,
    /// The variable or the flag it came from, for messages.
    from: &'static str,
}

impl Proxy {
    /// The proxy for a `wss://` endpoint on `host`, if the environment
    /// names one; a proxy navigera can't use is an error, not a silent
    /// direct connection.
    pub fn for_secure(host: &str) -> Result<Option<Proxy>> {
        match configured(true, host) {
            Some((from, url)) => Proxy::parse(&url, from).map(Some),
            None => Ok(None),
        }
    }

    /// The same address as Chrome reads it in its flag and in the
    /// environment.
    fn of_browser(url: &str, from: &'static str) -> Read {
        let (scheme, rest) = url.split_once("://").unwrap_or(("http", url));
        // `http=a;https=b`: one for each kind of address; `a,b`: one to go on
        // with when the other fails. A login may have these characters.
        let one_each = ["http=", "https=", "ftp=", "socks="].iter().any(|kind| url.starts_with(kind));
        if one_each || rest.rsplit('@').next().is_some_and(|place| place.contains([';', '=', ','])) {
            return Read::Other;
        }
        match scheme.to_ascii_lowercase().as_str() {
            "http" => Proxy::read(url, from, 80).map_or(Read::Nothing, Read::Http),
            "https" | "quic" | "socks" | "socks4" | "socks5" => Read::Other,
            _ => Read::Nothing,
        }
    }

    /// `http://[user:password@]host[:port][/]` or `host[:port]`; curl's
    /// default port, 1080.
    pub fn parse(url: &str, from: &'static str) -> Result<Proxy> {
        Proxy::read(url, from, 1080)
    }

    fn read(url: &str, from: &'static str, default_port: u16) -> Result<Proxy> {
        let rest = match url.split_once("://") {
            Some((scheme, rest)) if scheme.eq_ignore_ascii_case("http") => rest,
            Some((scheme, _)) if scheme.eq_ignore_ascii_case("https") => bail!(
                "${from}: a proxy reached over TLS (https://) is not supported for the DevTools connection; an http:// proxy (one that tunnels with CONNECT) is"
            ),
            Some((scheme, _)) => bail!(
                "${from}: a {scheme}:// proxy is not supported for the DevTools connection; an http:// proxy (one that tunnels with CONNECT) is"
            ),
            None => url,
        };
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        let (userinfo, hostport) = match authority.rsplit_once('@') {
            Some((u, h)) => (Some(u), h),
            None => (None, authority),
        };
        let (host, port) = if let Some(v6) = hostport.strip_prefix('[') {
            let close = v6.find(']').ok_or_else(|| anyhow!("${from}: an IPv6 address without its closing ']'"))?;
            (format!("[{}]", &v6[..close]), v6[close + 1..].strip_prefix(':'))
        } else {
            match hostport.rsplit_once(':') {
                Some((h, p)) => (h.to_string(), Some(p)),
                None => (hostport.to_string(), None),
            }
        };
        if host.is_empty() || host == "[]" {
            bail!("${from}: no proxy host in it");
        }
        let port = match port {
            Some(p) => p.parse::<u16>().map_err(|_| anyhow!("${from}: the proxy's port is not a number"))?,
            None => default_port,
        };
        let auth = userinfo.map(|u| {
            use base64::Engine as _;
            let (user, password) = u.split_once(':').unwrap_or((u, ""));
            let plain = format!("{}:{}", percent_decoded(user), percent_decoded(password));
            base64::engine::general_purpose::STANDARD.encode(plain)
        });
        Ok(Proxy { host, port, auth, from })
    }

    /// How messages name it: `host:port (from $HTTPS_PROXY)`, never its
    /// credentials.
    pub fn shown(&self) -> String {
        let sign = if self.from.starts_with('-') { "" } else { "$" };
        format!("{}:{} (from {sign}{})", self.host, self.port, self.from)
    }

    /// The login in its address, as `Proxy-Authorization: Basic` takes it.
    pub fn login(&self) -> Option<&str> {
        self.auth.as_deref()
    }

    /// A TCP connection to it.
    pub async fn connect(&self) -> std::io::Result<tokio::net::TcpStream> {
        let host = self.host.trim_start_matches('[').trim_end_matches(']');
        tokio::net::TcpStream::connect((host, self.port)).await
    }

    /// A TCP connection through the proxy to `authority` (`host:port`), the
    /// proxy's answer read and checked, ready for TLS.
    pub async fn tunnel(&self, authority: &str) -> Result<tokio::net::TcpStream> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut stream = self.connect().await.map_err(|e| anyhow!("the proxy {}: {e}", self.shown()))?;
        let mut request = format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n");
        if let Some(auth) = &self.auth {
            request.push_str(&format!("Proxy-Authorization: Basic {auth}\r\n"));
        }
        request.push_str("\r\n");
        stream.write_all(request.as_bytes()).await.map_err(|e| anyhow!("the proxy {}: {e}", self.shown()))?;
        // The answer's head, a byte at a time: what follows it is the
        // endpoint's, for TLS (the client speaks first, so nothing is lost).
        let mut head = Vec::with_capacity(256);
        let mut byte = [0u8; 1];
        while !head.ends_with(b"\r\n\r\n") {
            if head.len() >= 16 << 10 {
                bail!("the proxy {} answered CONNECT with a head over 16 KB", self.shown());
            }
            match stream.read(&mut byte).await {
                Ok(0) => bail!("the proxy {} closed the connection before answering CONNECT {authority}", self.shown()),
                Ok(_) => head.push(byte[0]),
                Err(e) => bail!("the proxy {}: {e}", self.shown()),
            }
        }
        let head = String::from_utf8_lossy(&head);
        let status_line = head.lines().next().unwrap_or("").trim();
        let code = status_line.split_whitespace().nth(1).and_then(|c| c.parse::<u16>().ok()).unwrap_or(0);
        if !(200..300).contains(&code) {
            bail!("{}", self.no_tunnel(authority, status_line));
        }
        Ok(stream)
    }

    /// Why it opened no tunnel, by the first line of its answer.
    pub fn no_tunnel(&self, authority: &str, answer: &str) -> String {
        let (proxy, asks) = (self.shown(), answer.split_whitespace().nth(1) == Some("407"));
        match answer {
            "" => format!("the proxy {proxy} closed the connection before answering CONNECT {authority}"),
            _ if asks && self.auth.is_some() => {
                format!("the proxy {proxy} turned down the credentials in its URL ({answer})")
            }
            _ if asks => format!(
                "the proxy {proxy} wants credentials ({answer}): put them in its URL, http://user:password@host:port (percent-encode an @ or : in them)"
            ),
            _ => format!("the proxy {proxy} refused the tunnel to {authority}: {answer}"),
        }
    }
}

/// `%XX` decoded, as curl reads a proxy URL's user and password.
pub(crate) fn percent_decoded(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push(h << 4 | l);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_proxy_matches_as_curl_does() {
        let list = "localhost, .corp.test,api.example.com,10.0.0.0/8,::1,[fd00::]/8";
        assert!(no_proxy(list, "localhost"));
        assert!(no_proxy(list, "a.corp.test") && no_proxy(list, "corp.test"));
        assert!(no_proxy(list, "api.example.com") && no_proxy(list, "v2.api.example.com"));
        assert!(!no_proxy(list, "badapi.example.com") && !no_proxy(list, "example.com"));
        assert!(no_proxy(list, "10.1.2.3") && !no_proxy(list, "11.0.0.1"));
        assert!(no_proxy(list, "[::1]") && no_proxy(list, "fd12::1") && !no_proxy(list, "fe80::1"));
        assert!(no_proxy("*", "anything.test") && !no_proxy("", "h"));
    }

    #[test]
    fn the_browsers_proxy_is_seen_where_it_is_set() {
        let way = |flags: &str, list: &str| {
            let flags: Vec<String> = flags.split_whitespace().map(str::to_string).collect();
            of_browser(&flags, Some(&DomainPolicy::parse(list, false).unwrap()))
        };
        let (own, list) = ("localhost,*.localhost,127.0.0.1,::1", "localhost,api.example.com,*.corp.test");
        for flag in ["--proxy-pac-url=http://h/p.pac", "--proxy-auto-detect"] {
            let why = format!("the browser has {}", flag.split('=').next().unwrap());
            assert_eq!(way(flag, own), Way::Unknown(why), "{flag}");
        }
        let Way::Through(proxies) = way("--proxy-server=x:1 --proxy-server=h:3128", list) else { panic!() };
        let shown = |p: Option<&Proxy>| p.map(Proxy::shown);
        assert_eq!(shown(proxies.to("api.example.com", 443, true)).as_deref(), Some("h:3128 (from --proxy-server)"));
        assert_eq!(shown(proxies.to("localhost", 443, true)), None);
        // This computer's own names go around it, unless a flag says otherwise.
        assert_eq!(way("--proxy-server=h:3128", own), Way::Straight);
        let around = "--proxy-server=h:3128 --proxy-bypass-list=<-loopback>";
        assert_eq!(way(around, own), Way::Unknown("the browser has --proxy-bypass-list".into()));
        for other in ["socks5://h:1080", "https://h:443", "http=h:1;https=h:2", "h:1,h:2"] {
            let said = way(&format!("--proxy-server={other}"), list);
            assert_eq!(said, Way::Unknown("the browser has --proxy-server".into()), "{other}");
        }
        assert_eq!(way("--proxy-server=h:3128 --no-proxy-server", list), Way::Straight);
        // Nothing sends this computer's own names to the system's proxy.
        assert_eq!(way("--proxy-serverless", own), Way::Straight);

        let list = DomainPolicy::parse(list, false).unwrap();
        let around = |skip: &str| {
            let proxies = Proxies { http: None, secure: None, skip: skip.into() };
            list.all_go_around(|name| proxies.go_around(name))
        };
        assert!(!around("") && !around("example.com") && around("example.com,.corp.test") && around("*"));

        assert_eq!(kde_proxy("[Proxy Settings]\nProxyType=1\n"), Some(true));
        assert_eq!(kde_proxy("[Proxy Settings]\nProxyType=0\n"), Some(false));
        assert_eq!(kde_proxy("[KDE]\n"), None);
        let off =
            "<dictionary> {\n  ExceptionsList : <array> {\n    0 : *.local\n  }\n  FTPPassive : 1\n  HTTPEnable : 0\n}";
        assert!(!scutil_proxy(off));
        assert!(scutil_proxy(&off.replace("HTTPEnable : 0", "HTTPEnable : 1\n  HTTPPort : 8888")));
        assert!(scutil_proxy("  ProxyAutoConfigEnable : 1"));
    }

    /// Chrome's own order and reading: `proxy_config_service_linux.cc`.
    #[test]
    fn the_environment_is_read_as_chrome_reads_it() {
        let way = |set: &[(&str, &str)]| {
            environment(&|name| set.iter().find(|(n, _)| *n == name).map(|(_, value)| value.to_string()))
        };
        // The proxy for http, for https, and for a WebSocket on port 80.
        let to = |set: &[(&str, &str)], host: &str| match way(set) {
            Way::Through(p) => [(80, false), (443, true), (80, true)].map(|(port, tunnel)| {
                p.to(host, port, tunnel).map_or("-".into(), |p| format!("{}:{}", p.host, p.port))
            }),
            other => panic!("{set:?}: {other:?}"),
        };
        let (one, two) = (("https_proxy", "http://ann:pw@a:1"), ("HTTP_PROXY", "b"));
        assert_eq!(to(&[one, two], "x.test"), ["b:80", "a:1", "a:1"]);
        assert_eq!(to(&[one], "x.test"), ["-", "a:1", "a:1"], "http goes straight, as in Chrome");
        assert_eq!(to(&[two], "x.test"), ["b:80", "-", "b:80"]);
        assert_eq!(to(&[one, two, ("all_proxy", "[::1]")], "x.test"), ["[::1]:80"; 3]);
        assert_eq!(to(&[one, ("https_proxy", ""), ("HTTPS_PROXY", "c:3")], "x.test"), ["-", "a:1", "a:1"]);
        assert_eq!(to(&[one, two, ("no_proxy", ".corp.test, y.test")], "api.corp.test"), ["-"; 3]);
        assert_eq!(to(&[one, two, ("no_proxy", ".corp.test, y.test")], "x.test"), ["b:80", "a:1", "a:1"]);
        // A scheme that Chrome doesn't know is as good as none.
        assert_eq!(to(&[one, ("ALL_PROXY", "socks5h://s:1080")], "x.test"), ["-", "a:1", "a:1"]);
        // Characters that name several proxies in the flag, in a login.
        let Way::Through(p) = way(&[("https_proxy", "http://ann:a=b;c,d@e:1")]) else { panic!() };
        assert_eq!((p.secure.as_ref().unwrap().host.as_str(), p.have_a_login()), ("e", true));
        for (name, value) in [
            ("auto_proxy", "http://h/p.pac"),
            ("all_proxy", "socks5://s:1080"),
            ("HTTPS_PROXY", "https://h:443"),
            ("http_proxy", "socks4://h"),
            ("socks_server", "s:1080"),
        ] {
            assert_eq!(way(&[(name, value)]), Way::Unknown(format!("${name} names a proxy")), "{value}");
        }
        assert_eq!(way(&[("no_proxy", "x.test"), ("https_proxy", " ")]), Way::Straight);
        assert_eq!(way(&[("all_proxy", "http://")]), Way::Straight);
    }

    #[test]
    fn chromes_command_line_has_no_login() {
        for (flag, given) in [
            ("--proxy-server=http://ann:pw@h:3128", "--proxy-server=http://h:3128"),
            ("--proxy-server=ann:pw@[::1]:3128/", "--proxy-server=http://[::1]:3128"),
            ("--proxy-server=http://h:3128", "--proxy-server=http://h:3128"),
            ("--proxy-server=socks5://h:1", "--proxy-server=socks5://h:1"),
            ("--user-agent=a@b", "--user-agent=a@b"),
        ] {
            assert_eq!(without_login(flag.to_string()), given);
        }
        let flags = |f: &str| [f.to_string()];
        assert!(with_a_login(&flags("--proxy-server=http://ann:pw@h:3128")).is_some());
        assert!(with_a_login(&flags("--proxy-server=socks5://ann:pw@h:3128")).is_none());
    }

    #[test]
    fn a_proxy_url_is_read_as_curl_reads_it() {
        use base64::Engine as _;
        let p = Proxy::parse("http://ann:p%40ss%3Aw@proxy.corp.test:3128/", "HTTPS_PROXY").unwrap();
        assert_eq!((p.host.as_str(), p.port), ("proxy.corp.test", 3128));
        let auth = base64::engine::general_purpose::STANDARD.decode(p.auth.clone().unwrap()).unwrap();
        assert_eq!(auth, b"ann:p@ss:w");
        assert_eq!(p.shown(), "proxy.corp.test:3128 (from $HTTPS_PROXY)");
        assert!(!p.shown().contains("ann") && !p.shown().contains("ss"));
        let bare = Proxy::parse("10.0.0.1", "all_proxy").unwrap();
        assert_eq!((bare.host.as_str(), bare.port, bare.auth.is_none()), ("10.0.0.1", 1080, true));
        let v6 = Proxy::parse("http://[fd00::1]:8080", "https_proxy").unwrap();
        assert_eq!((v6.host.as_str(), v6.port), ("[fd00::1]", 8080));
        for (url, says) in [
            ("https://p:443", "over TLS"),
            ("socks5://p:1080", "socks5:// proxy is not supported"),
            ("http://p:port", "not a number"),
            ("http://", "no proxy host"),
        ] {
            let err = Proxy::parse(url, "HTTPS_PROXY").unwrap_err().to_string();
            assert!(err.contains(says) && err.starts_with("$HTTPS_PROXY"), "{url}: {err}");
        }
        assert_eq!(percent_decoded("a%2"), "a%2");
        assert_eq!(percent_decoded("%zz%41"), "%zzA");
    }

    /// A proxy that answers CONNECT with `answer`, then echoes what it gets.
    async fn proxy_answering(answer: &'static str) -> (u16, tokio::task::JoinHandle<String>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let task = tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut head = Vec::new();
            let mut b = [0u8; 1];
            while !head.ends_with(b"\r\n\r\n") {
                if s.read(&mut b).await.unwrap() == 0 {
                    break;
                }
                head.push(b[0]);
            }
            s.write_all(answer.as_bytes()).await.unwrap();
            let mut echo = [0u8; 4];
            if s.read_exact(&mut echo).await.is_ok() {
                s.write_all(&echo).await.unwrap();
            }
            String::from_utf8_lossy(&head).into_owned()
        });
        (port, task)
    }

    #[tokio::test]
    async fn a_tunnel_sends_connect_with_the_credentials_and_hands_over_the_stream() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (port, seen) = proxy_answering("HTTP/1.1 200 Connection established\r\n\r\n").await;
        let proxy = Proxy::parse(&format!("http://u:p%40w@127.0.0.1:{port}"), "HTTPS_PROXY").unwrap();
        let mut s = proxy.tunnel("cdp.example.test:443").await.unwrap();
        s.write_all(b"ping").await.unwrap();
        let mut back = [0u8; 4];
        s.read_exact(&mut back).await.unwrap();
        assert_eq!(&back, b"ping", "the bytes after the head reach the endpoint");
        let head = seen.await.unwrap();
        assert!(head.starts_with("CONNECT cdp.example.test:443 HTTP/1.1\r\nHost: cdp.example.test:443\r\n"), "{head}");
        assert!(head.contains("Proxy-Authorization: Basic dTpwQHc=\r\n"), "{head}");
    }

    #[tokio::test]
    async fn a_refused_tunnel_says_why_without_the_credentials() {
        for (answer, with_auth, says) in [
            ("HTTP/1.1 407 Proxy Authentication Required\r\n\r\n", false, "wants credentials"),
            ("HTTP/1.1 407 Proxy Authentication Required\r\n\r\n", true, "turned down the credentials"),
            (
                "HTTP/1.1 403 Forbidden\r\nX: y\r\n\r\n",
                true,
                "refused the tunnel to h.test:443: HTTP/1.1 403 Forbidden",
            ),
        ] {
            let (port, _seen) = proxy_answering(answer).await;
            let url =
                if with_auth { format!("http://ann:s3cret@127.0.0.1:{port}") } else { format!("127.0.0.1:{port}") };
            let err = Proxy::parse(&url, "HTTPS_PROXY").unwrap().tunnel("h.test:443").await.unwrap_err().to_string();
            assert!(err.contains(says) && !err.contains("s3cret") && !err.contains("ann"), "{err}");
        }
    }
}
