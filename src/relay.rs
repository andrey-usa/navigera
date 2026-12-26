//! The way out for a session with `--allow-domains` where its browser goes
//! through a proxy, and for any where that proxy's address has a login in it.
//!
//! Chrome takes one proxy for a browser context, and a list of names that go
//! around it. So a context is closed to its list by a proxy that isn't there
//! ([`crate::domains`]), and the listed names are reached straight. Where a
//! proxy is the only way to them, "the listed names through that one, the
//! rest nowhere" can't be said to Chrome. There navigera is the context's
//! proxy itself: it listens on this computer's own address, lets the listed
//! names through to the real proxy, and turns down the rest.
//!
//! And Chrome takes no login from a proxy's address (`http://ann:pw@proxy`):
//! it asks its user. The requests get it here, and Chrome is never asked.
//!
//! What Chrome asks of a proxy: `CONNECT host:port` for https and for
//! WebSockets of either kind, then the bytes of that tunnel; and for http
//! one request after another, each with its whole address. Only the heads
//! are read here. A tunnel's bytes are the page's and the site's own.

use std::collections::HashMap;
use std::io::{Error, ErrorKind};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};
use serde_json::json;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

use crate::domains::{refusal_host, DomainPolicy};
use crate::proxy::{Proxies, Proxy};

/// The longest head of a request or an answer: Chrome's own limit for an
/// answer's.
const HEAD_MAX: usize = 256 << 10;

/// How long the proxy, or a site, may take to take a connection.
const CONNECT_LIMIT: Duration = Duration::from_secs(30);

pub struct Relay {
    /// `http://127.0.0.1:<port>`.
    address: String,
    gate: Arc<Gate>,
    /// Takes the connections, and owns them: they end with it.
    listener: tokio::task::JoinHandle<()>,
}

/// What it lets through, and where to.
struct Gate {
    /// None: every name.
    list: Option<DomainPolicy>,
    proxies: Proxies,
    /// The names that weren't reached: when last, and why.
    failed: Mutex<HashMap<String, (Instant, String)>>,
}

impl Relay {
    pub fn open(runtime: &tokio::runtime::Handle, list: Option<&DomainPolicy>, proxies: Proxies) -> Result<Relay> {
        let open = || -> std::io::Result<(std::net::TcpListener, SocketAddr)> {
            let listener = std::net::TcpListener::bind(("127.0.0.1", 0))?;
            listener.set_nonblocking(true)?;
            let address = listener.local_addr()?;
            Ok((listener, address))
        };
        let (listener, address) = open().context("a port on 127.0.0.1 for the session's way to the proxy")?;
        let gate = Arc::new(Gate { list: list.cloned(), proxies, failed: Mutex::default() });
        let _entered = runtime.enter();
        let listener = TcpListener::from_std(listener)?;
        let task = runtime.spawn(listen(listener, address, Arc::clone(&gate)));
        Ok(Relay { address: format!("http://{address}"), gate, listener: task })
    }

    /// What a browser context that goes through here is made with.
    pub fn context_params(&self) -> serde_json::Value {
        match &self.gate.list {
            Some(list) => list.context_params(&self.address, |name| self.gate.proxies.go_around(name)),
            // This computer's own names go around any proxy; the ones that
            // `no_proxy` exempts are reached straight from here.
            None => json!({ "proxyServer": self.address }),
        }
    }

    /// Why this address's site wasn't reached, if it happened since then.
    pub fn failed_since(&self, then: Instant, url: &str) -> Option<String> {
        let failed = self.gate.failed.lock().unwrap();
        failed.get(&refusal_host(url)).filter(|(at, _)| *at >= then).map(|(_, why)| why.clone())
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.listener.abort();
    }
}

async fn listen(listener: TcpListener, own: SocketAddr, gate: Arc<Gate>) {
    let mut open = tokio::task::JoinSet::new();
    loop {
        tokio::select! {
            came = listener.accept() => match came {
                Ok((browser, from)) => {
                    let gate = Arc::clone(&gate);
                    open.spawn(async move { gate.serve(browser, from, own).await });
                }
                // Out of open files, say: again when some have closed.
                Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
            },
            Some(_) = open.join_next() => {}
        }
    }
}

impl Gate {
    /// One connection of the browser's. What can't be let through ends it.
    async fn serve(&self, browser: TcpStream, from: SocketAddr, own: SocketAddr) -> std::io::Result<()> {
        // A login in the proxy's address is for this user's browser only.
        if self.proxies.have_a_login() && !same_user(from, own) {
            return Ok(());
        }
        browser.set_nodelay(true)?;
        let mut browser = BufReader::new(browser);
        let Some(head) = head(&mut browser).await? else { return Ok(()) };
        let Some(ask) = Ask::read(&head) else { return refuse(&mut browser, "400 Bad Request").await };
        let listed = self.list.as_ref().is_none_or(|list| list.allows_host(&ask.host));
        if ask.tunnel {
            if !listed {
                return refuse(&mut browser, "403 Forbidden").await;
            }
            return self.tunnel(browser, &ask).await;
        }
        // Without a word: an answer from here would pass for the site's.
        if !listed {
            return Ok(());
        }
        self.requests(browser, ask).await
    }

    /// A connection to where `ask` goes on, and the proxy if that is one.
    async fn dial(&self, ask: &Ask) -> Option<(TcpStream, Option<&Proxy>)> {
        let proxy = self.proxies.to(&ask.host, ask.port, ask.tunnel);
        let connecting = async {
            match proxy {
                Some(proxy) => proxy.connect().await,
                None => TcpStream::connect((ask.host.as_str(), ask.port)).await,
            }
        };
        let why = match tokio::time::timeout(CONNECT_LIMIT, connecting).await {
            Ok(Ok(stream)) => {
                let _ = stream.set_nodelay(true);
                return Some((stream, proxy));
            }
            Ok(Err(e)) => e.to_string(),
            Err(_) => format!("no connection in {} s", CONNECT_LIMIT.as_secs()),
        };
        self.fail(
            &ask.host,
            match proxy {
                Some(proxy) => format!("the proxy {}: {why}", proxy.shown()),
                None => format!("{}: {why}", ask.authority),
            },
        );
        None
    }

    fn fail(&self, host: &str, why: String) {
        let mut failed = self.failed.lock().unwrap();
        // Only the last ones matter, to a command that is running.
        if failed.len() >= 100 {
            failed.clear();
        }
        failed.insert(host.to_ascii_lowercase(), (Instant::now(), why));
    }

    async fn tunnel(&self, mut browser: BufReader<TcpStream>, ask: &Ask) -> std::io::Result<()> {
        let Some((onward, proxy)) = self.dial(ask).await else {
            return refuse(&mut browser, "502 Bad Gateway").await;
        };
        let mut onward = BufReader::new(onward);
        if let Some(proxy) = proxy {
            onward.write_all(&ask.onward(Some(proxy))).await?;
            let answer = tokio::select! {
                answer = head(&mut onward) => answer.ok().flatten().unwrap_or_default(),
                // It says nothing before the tunnel is there: it gave up.
                true = async { browser.fill_buf().await.map_or(true, <[u8]>::is_empty) } => return Ok(()),
            };
            if !(200..300).contains(&status(&answer)) {
                self.fail(&ask.host, proxy.no_tunnel(&ask.authority, status_line(&answer)));
                // The browser reads what it has to do, a login the proxy
                // asks for, and comes again.
                return browser.write_all(&ended(&answer)).await;
            }
        }
        browser.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n").await?;
        tokio::io::copy_bidirectional(&mut browser, &mut onward).await.map(|_| ())
    }

    /// The http requests of one connection, the first one read already.
    async fn requests(&self, browser: BufReader<TcpStream>, first: Ask) -> std::io::Result<()> {
        let Some((onward, proxy)) = self.dial(&first).await else { return Ok(()) };
        let (host, authority) = (first.host.clone(), first.authority.clone());
        let (answers, mut onward) = onward.into_split();
        let mut answers = BufReader::new(answers);
        let (from_browser, mut to_browser) = tokio::io::split(browser);
        let mut from_browser = BufReader::new(from_browser);
        let asking = async {
            let mut ask = first;
            loop {
                onward.write_all(&ask.onward(proxy)).await?;
                let sent = tokio::io::copy(&mut (&mut from_browser).take(ask.length), &mut onward).await?;
                if sent < ask.length {
                    return Err(ErrorKind::UnexpectedEof.into());
                }
                let Some(head) = head(&mut from_browser).await? else { return Ok(()) };
                // For another site the browser takes another connection. It
                // tries again on a new one, if ever it doesn't.
                let next = Ask::read(&head).filter(|next| !next.tunnel && next.authority == ask.authority);
                ask = next.ok_or(Error::from(ErrorKind::InvalidData))?;
            }
        };
        let answering = async {
            // Whether the proxy wants a login, or another one, is the first
            // thing it says.
            let first = answers.fill_buf().await?;
            if let Some(proxy) = proxy.filter(|_| status(first) == 407) {
                self.fail(&host, proxy.no_tunnel(&authority, status_line(first)));
            }
            tokio::io::copy_buf(&mut answers, &mut to_browser).await.map(|_| ())
        };
        tokio::select! {
            done = answering => done,
            done = asking => done,
        }
    }
}

/// The lines of a request or an answer up to the empty one, which is left
/// out. None when the connection ended before it began.
async fn head(from: &mut (impl AsyncBufRead + Unpin)) -> std::io::Result<Option<Vec<u8>>> {
    let mut head = Vec::new();
    loop {
        let start = head.len();
        if (&mut *from).take((HEAD_MAX - start) as u64).read_until(b'\n', &mut head).await? == 0 && start == 0 {
            return Ok(None);
        }
        match &head[start..] {
            b"\r\n" if start > 0 => {
                head.truncate(start);
                return Ok(Some(head));
            }
            line if line.len() > 2 && line.ends_with(b"\r\n") => {}
            // Cut off, too long, or not a head at all.
            _ => return Err(ErrorKind::InvalidData.into()),
        }
    }
}

/// The lines of a head, without their ends.
fn lines(head: &[u8]) -> impl Iterator<Item = &[u8]> {
    head.split_inclusive(|b| *b == b'\n').map(|line| line.strip_suffix(b"\r\n").unwrap_or(line))
}

/// A header's name in lower case and its value, or None if it isn't one.
fn header(line: &[u8]) -> Option<(String, &[u8])> {
    let colon = line.iter().position(|b| *b == b':')?;
    let (name, value) = (&line[..colon], &line[colon + 1..]);
    let token = !name.is_empty() && name.iter().all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(b));
    let clean = !value.iter().any(|b| matches!(b, b'\r' | b'\n' | 0));
    (token && clean).then(|| (String::from_utf8_lossy(name).to_ascii_lowercase(), value.trim_ascii()))
}

fn status_line(head: &[u8]) -> &str {
    lines(head).next().and_then(|line| std::str::from_utf8(line).ok()).unwrap_or_default()
}

fn status(head: &[u8]) -> u16 {
    status_line(head).split(' ').nth(1).and_then(|code| code.parse().ok()).unwrap_or(0)
}

/// The proxy's answer to a CONNECT it turned down, without its page: the
/// browser shows none of it.
fn ended(answer: &[u8]) -> Vec<u8> {
    let mut out = match status_line(answer) {
        "" => b"HTTP/1.1 502 Bad Gateway".to_vec(),
        line => line.as_bytes().to_vec(),
    };
    for line in lines(answer).skip(1) {
        if header(line).is_some_and(|(name, _)| name == "proxy-authenticate") {
            out.extend_from_slice(b"\r\n");
            out.extend_from_slice(line);
        }
    }
    out.extend_from_slice(b"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    out
}

async fn refuse(browser: &mut BufReader<TcpStream>, status: &str) -> std::io::Result<()> {
    let answer = format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    browser.write_all(answer.as_bytes()).await
}

/// A request to a proxy.
#[derive(Debug, PartialEq)]
struct Ask {
    /// `CONNECT`: for a tunnel to the site.
    tunnel: bool,
    /// The site as the browser wrote it (`shop.test`, `shop.test:8080`).
    authority: String,
    host: String,
    port: u16,
    /// Its first line for the site itself (`GET /cart HTTP/1.1`).
    line: String,
    /// Its head as it came, without the empty line at its end.
    head: Vec<u8>,
    /// How many bytes of a body follow.
    length: u64,
}

impl Ask {
    /// None for what Chrome doesn't send: read in two ways it could hide a
    /// second request from here, for a site that isn't listed.
    fn read(head: &[u8]) -> Option<Ask> {
        let mut all = lines(head);
        let first = std::str::from_utf8(all.next()?).ok().filter(|l| !l.contains(char::is_control))?;
        let mut words = first.split(' ');
        let (method, target, version) = (words.next()?, words.next()?, words.next()?);
        if words.next().is_some() || version != "HTTP/1.1" || method.is_empty() {
            return None;
        }
        let tunnel = method == "CONNECT";
        let (authority, path) = if tunnel {
            (target, "")
        } else {
            let rest = target.strip_prefix("http://")?;
            rest.split_at(rest.find(['/', '?', '#']).unwrap_or(rest.len()))
        };
        let (host, port) = site(authority, if tunnel { None } else { Some(80) })?;
        let (mut length, mut hosts) = (None, 0);
        for line in all {
            match header(line)? {
                (name, value) if name == "host" => {
                    hosts += 1;
                    if !value.eq_ignore_ascii_case(authority.as_bytes()) {
                        return None;
                    }
                }
                (name, value) if name == "content-length" => {
                    let digits = !value.is_empty() && value.iter().all(u8::is_ascii_digit);
                    let value = std::str::from_utf8(value).ok().filter(|_| digits && length.is_none())?;
                    length = Some(value.parse::<u64>().ok()?);
                }
                (name, _) if name == "transfer-encoding" => return None,
                _ => {}
            }
        }
        if hosts != 1 {
            return None;
        }
        let slash = if path.starts_with('/') { "" } else { "/" };
        Some(Ask {
            tunnel,
            authority: authority.to_string(),
            host,
            port,
            line: format!("{method} {slash}{path} {version}"),
            head: head.to_vec(),
            length: length.unwrap_or(0),
        })
    }

    /// Its head as it goes on: to a proxy as it came, with the login that
    /// stands in the proxy's address unless the browser sends one; to the
    /// site as the browser sends it to one.
    fn onward(&self, proxy: Option<&Proxy>) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.head.len() + 128);
        let named = |line: &[u8], name: &str| header(line).is_some_and(|(n, _)| n == name);
        match proxy {
            Some(proxy) => {
                out.extend_from_slice(&self.head);
                let own = lines(&self.head).skip(1).any(|line| named(line, "proxy-authorization"));
                if let Some(login) = proxy.login().filter(|_| !own) {
                    out.extend_from_slice(format!("Proxy-Authorization: Basic {login}\r\n").as_bytes());
                }
            }
            None => {
                out.extend_from_slice(self.line.as_bytes());
                out.extend_from_slice(b"\r\n");
                for line in lines(&self.head).skip(1).filter(|line| !named(line, "proxy-authorization")) {
                    let line = if named(line, "proxy-connection") { b"Connection: keep-alive" } else { line };
                    out.extend_from_slice(line);
                    out.extend_from_slice(b"\r\n");
                }
            }
        }
        out.extend_from_slice(b"\r\n");
        out
    }
}

/// `host:port`, `[v6]:port`, or with a port to assume the host alone.
fn site(authority: &str, assumed: Option<u16>) -> Option<(String, u16)> {
    let (host, port) = match authority.strip_prefix('[') {
        Some(v6) => {
            let (host, rest) = v6.split_once(']')?;
            host.parse::<std::net::Ipv6Addr>().ok()?;
            (host, rest)
        }
        None => {
            let (host, port) = authority.split_at(authority.find(':').unwrap_or(authority.len()));
            let name = |b: u8| b.is_ascii_alphanumeric() || b"-._".contains(&b);
            if host.is_empty() || !host.bytes().all(name) {
                return None;
            }
            (host, port)
        }
    };
    let port = match port.strip_prefix(':') {
        Some(digits) if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) => digits.parse().ok()?,
        None if port.is_empty() => assumed?,
        _ => return None,
    };
    Some((host.to_string(), port))
}

/// Whether the other end of a connection on this computer is a program of
/// the same user (Linux says so in /proc/net/tcp; true where nothing does).
fn same_user(from: SocketAddr, to: SocketAddr) -> bool {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt;
        let me = std::fs::metadata("/proc/self").map(|m| m.uid());
        let table = std::fs::read_to_string("/proc/net/tcp");
        if let (Ok(me), Ok(table), SocketAddr::V4(from), SocketAddr::V4(to)) = (me, table, from, to) {
            return owner(&table, from, to).is_none_or(|uid| uid == me);
        }
    }
    let _ = (from, to);
    true
}

/// The user whose socket goes from one address to the other, by the table
/// in /proc/net/tcp.
#[cfg(any(test, target_os = "linux"))]
fn owner(table: &str, from: std::net::SocketAddrV4, to: std::net::SocketAddrV4) -> Option<u32> {
    let named = |a: std::net::SocketAddrV4| format!("{:08X}:{:04X}", u32::from_ne_bytes(a.ip().octets()), a.port());
    let (from, to) = (named(from), named(to));
    table.lines().find_map(|line| {
        let mut words = line.split_whitespace().skip(1);
        (words.next()? == from && words.next()? == to).then(|| words.nth(4)?.parse().ok()).flatten()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(request: &str) -> Option<Ask> {
        Ask::read(request.replace('\n', "\r\n").as_bytes())
    }

    #[test]
    fn what_chrome_asks_of_a_proxy_is_read() {
        let ask = read("CONNECT shop.test:443 HTTP/1.1\nHost: shop.test:443\nProxy-Connection: keep-alive\n").unwrap();
        assert_eq!((ask.tunnel, ask.host.as_str(), ask.port, ask.length), (true, "shop.test", 443, 0));
        let ask = read("CONNECT [2001:db8::1]:8443 HTTP/1.1\nHost: [2001:db8::1]:8443\n").unwrap();
        assert_eq!((ask.host.as_str(), ask.port), ("2001:db8::1", 8443));
        for (target, authority, port, line) in [
            ("http://Shop.test/", "Shop.test", 80, "POST / HTTP/1.1"),
            ("http://shop.test", "shop.test", 80, "POST / HTTP/1.1"),
            ("http://shop.test?q=a:b@c", "shop.test", 80, "POST /?q=a:b@c HTTP/1.1"),
            ("http://shop.test:8080/a?b=/c", "shop.test:8080", 8080, "POST /a?b=/c HTTP/1.1"),
        ] {
            let ask = read(&format!("POST {target} HTTP/1.1\nHost: {authority}\nContent-Length: 12\n")).unwrap();
            assert!(!ask.tunnel && ask.authority == authority && ask.length == 12, "{ask:?}");
            assert_eq!((ask.port, ask.line.as_str()), (port, line));
        }
    }

    /// Whatever could be read in two ways, here and by the proxy.
    #[test]
    fn what_chrome_never_sends_is_not_let_through() {
        let whole = "GET http://shop.test/ HTTP/1.1\nHost: shop.test\nContent-Length: 0\nX: y\n";
        assert!(read(whole).is_some());
        for (from, to) in [
            ("http://shop.test/ ", "/ "),
            ("http://shop.test/ ", "https://shop.test/ "),
            ("http://shop.test/ ", "http://shop.test@away.test/ "),
            ("http://shop.test/ ", "http://shop.test:/ "),
            ("http://shop.test/ ", "http://shop.test:99999/ "),
            ("http://shop.test/ ", "http://shop.test /"),
            ("http://shop.test/ ", "http://shop.test\\@away.test/ "),
            ("http://shop.test/ ", "http://[::1/ "),
            ("HTTP/1.1", "HTTP/1.0"),
            ("HTTP/1.1", "HTTP/1.1 "),
            ("GET http://shop.test/", "CONNECT shop.test"),
            ("Host: shop.test\n", ""),
            ("Host: shop.test", "Host: away.test"),
            ("X: y", "Host: shop.test"),
            ("X: y", "Content-Length: 0"),
            ("X: y", "Transfer-Encoding: chunked"),
            ("X: y", " folded: y"),
            ("X: y", "X : y"),
            ("X: y", "nothing"),
            ("X: y", "X: y\rHost: away.test"),
            ("X: y", "X: y\0"),
            ("Length: 0", "Length: +1"),
            ("Length: 0", "Length: "),
            ("Length: 0", "Length: 99999999999999999999"),
        ] {
            assert_eq!(read(&whole.replacen(from, to, 1)), None, "{to:?} for {from:?}");
        }
    }

    #[test]
    fn a_request_goes_on_as_the_browser_would_send_it() {
        let ask = read(
            "GET http://shop.test/a HTTP/1.1\nHost: shop.test\nProxy-Connection: keep-alive\n\
             Proxy-Authorization: Basic b3du\nCookie: a=b\n",
        )
        .unwrap();
        let on = |ask: &Ask, proxy: Option<&str>| {
            let proxy = proxy.map(|url| Proxy::parse(url, "http_proxy").unwrap());
            String::from_utf8(ask.onward(proxy.as_ref())).unwrap().replace("\r\n", "|")
        };
        assert_eq!(on(&ask, None), "GET /a HTTP/1.1|Host: shop.test|Connection: keep-alive|Cookie: a=b||");
        let came = "GET http://shop.test/a HTTP/1.1|Host: shop.test|Proxy-Connection: keep-alive|";
        let own = "Proxy-Authorization: Basic b3du|Cookie: a=b||";
        assert_eq!(on(&ask, Some("http://ann:pw@p:1")), format!("{came}{own}"), "the login the browser was given");
        let ask = read("GET http://shop.test/a HTTP/1.1\nHost: shop.test\nProxy-Connection: keep-alive\n").unwrap();
        assert_eq!(on(&ask, Some("http://p:1")), format!("{came}|"));
        assert_eq!(on(&ask, Some("http://ann:pw@p:1")), format!("{came}Proxy-Authorization: Basic YW5uOnB3||"));
        let asks = b"HTTP/1.1 407 Login\r\nProxy-Authenticate: Basic realm=\"p\"\r\nContent-Length: 99\r\n";
        assert_eq!(
            String::from_utf8(ended(asks)).unwrap(),
            "HTTP/1.1 407 Login\r\nProxy-Authenticate: Basic realm=\"p\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        assert!(ended(b"").starts_with(b"HTTP/1.1 502 "));
    }

    #[test]
    fn a_connection_has_an_owner() {
        let table =
            "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n   \
             0: 0100007F:1F90 0100007F:C350 01 00000000:00000000 00:00000000 00000000  1001        0 1 1 0 20 4 30\n   \
             1: 0100007F:C350 0100007F:1F90 01 00000000:00000000 00:00000000 00000000  1000        0 2 1 0 20 4 30\n";
        let at = |port| std::net::SocketAddrV4::new(std::net::Ipv4Addr::LOCALHOST, port);
        if cfg!(target_endian = "little") {
            assert_eq!(owner(table, at(50000), at(8080)), Some(1000));
        }
        assert_eq!(owner(table, at(50001), at(8080)), None);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let _out = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (own, from) = listener.accept().unwrap();
        assert!(same_user(from, own.local_addr().unwrap()));
    }

    /// Takes one connection after another, and answers each request with
    /// `HTTP/1.1 200`, its first line and its body as the page. After a
    /// CONNECT it sends back what comes.
    async fn proxy() -> (u16, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (port, seen) = (listener.local_addr().unwrap().port(), Arc::new(Mutex::new(Vec::new())));
        let log = Arc::clone(&seen);
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let log = Arc::clone(&log);
                tokio::spawn(async move {
                    let mut stream = BufReader::new(stream);
                    while let Ok(Some(head)) = head(&mut stream).await {
                        let ask = Ask::read(&head).unwrap();
                        let first = status_line(&head).to_string();
                        log.lock().unwrap().push(String::from_utf8_lossy(&head).into_owned());
                        if ask.host == "no.test" {
                            let status = if ask.tunnel { "403 Forbidden" } else { "407 Login" };
                            let answer = format!("HTTP/1.1 {status}\r\nContent-Length: 2\r\n\r\nno");
                            let _ = stream.write_all(answer.as_bytes()).await;
                            return;
                        }
                        if ask.tunnel {
                            stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await.unwrap();
                            let (mut from, mut to) = tokio::io::split(stream);
                            let _ = tokio::io::copy(&mut from, &mut to).await;
                            return;
                        }
                        let mut body = vec![0; ask.length as usize];
                        stream.read_exact(&mut body).await.unwrap();
                        let page = format!("{first} {}", String::from_utf8_lossy(&body));
                        let answer = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{page}", page.len());
                        stream.write_all(answer.as_bytes()).await.unwrap();
                    }
                });
            }
        });
        (port, seen)
    }

    #[tokio::test]
    async fn only_the_listed_names_get_through() {
        let (port, seen) = proxy().await;
        let env = format!("http://ann:pw@127.0.0.1:{port}");
        let list = DomainPolicy::parse("shop.test,*.cdn.test,no.test,localhost", false).unwrap();
        let flags = [format!("--proxy-server={env}")];
        let crate::proxy::Way::Through(proxies) = crate::proxy::of_browser(&flags, Some(&list)) else { panic!() };
        let relay = Relay::open(&tokio::runtime::Handle::current(), Some(&list), proxies).unwrap();
        let address = relay.address.strip_prefix("http://").unwrap().to_string();
        assert_eq!(relay.context_params()["proxyServer"], relay.address.as_str());
        assert_eq!(relay.context_params()["proxyBypassList"], "<-loopback>;localhost;localhost.");
        let come = || async { BufReader::new(TcpStream::connect(&address).await.unwrap()) };
        let rest = |mut from: BufReader<TcpStream>| async move {
            let mut rest = Vec::new();
            let _ = from.read_to_end(&mut rest).await;
            String::from_utf8(rest).unwrap()
        };

        // A tunnel, with the login of the proxy's address.
        let mut browser = come().await;
        browser.write_all(b"CONNECT a.cdn.test:443 HTTP/1.1\r\nHost: a.cdn.test:443\r\n\r\n").await.unwrap();
        assert_eq!(status(&head(&mut browser).await.unwrap().unwrap()), 200);
        browser.write_all(b"hello\r\n").await.unwrap();
        let mut back = [0; 7];
        browser.read_exact(&mut back).await.unwrap();
        assert_eq!(&back, b"hello\r\n");
        assert!(seen.lock().unwrap()[0].ends_with("Proxy-Authorization: Basic YW5uOnB3\r\n"), "{seen:?}");

        // Several requests on one connection, a body with the second.
        let mut browser = come().await;
        for (method, body) in [("GET", ""), ("POST", "GET http://away.test/ HTTP/1.1\r\n\r\n"), ("GET", "")] {
            let length = body.len();
            let ask =
                format!("{method} http://shop.test/{length} HTTP/1.1\r\nHost: shop.test\r\nContent-Length: {length}");
            browser.write_all(format!("{ask}\r\n\r\n{body}").as_bytes()).await.unwrap();
            let answer = head(&mut browser).await.unwrap().unwrap();
            let length = lines(&answer).filter_map(header).find(|(name, _)| name == "content-length").unwrap();
            let mut page = vec![0; std::str::from_utf8(length.1).unwrap().parse().unwrap()];
            browser.read_exact(&mut page).await.unwrap();
            let page = String::from_utf8(page).unwrap();
            assert!(page.starts_with(&format!("{method} http://shop.test/")) && page.ends_with(body), "{page}");
        }
        // The next one is for a site that isn't listed.
        browser.write_all(b"GET http://away.test/ HTTP/1.1\r\nHost: away.test\r\n\r\n").await.unwrap();
        assert_eq!(rest(browser).await, "", "the connection ends");

        // What isn't listed, or isn't a request to a proxy.
        for (ask, answer) in [
            ("CONNECT away.test:443 HTTP/1.1\r\nHost: away.test:443", "HTTP/1.1 403 "),
            ("CONNECT cdn.test:443 HTTP/1.1\r\nHost: cdn.test:443", "HTTP/1.1 403 "),
            ("CONNECT 127.0.0.1:22 HTTP/1.1\r\nHost: 127.0.0.1:22", "HTTP/1.1 403 "),
            ("GET http://away.test/ HTTP/1.1\r\nHost: away.test", ""),
            ("GET / HTTP/1.1\r\nHost: shop.test", "HTTP/1.1 400 "),
        ] {
            let mut browser = come().await;
            browser.write_all(format!("{ask}\r\n\r\n").as_bytes()).await.unwrap();
            let said = rest(browser).await;
            assert!(said.starts_with(answer) && (said.is_empty() == answer.is_empty()), "{ask}: {said:?}");
        }
        assert!(!seen.lock().unwrap().iter().any(|ask| ask.contains("Host: away")), "{seen:?}");

        // Why the proxy opened no tunnel is kept for `goto`.
        let then = Instant::now();
        let failed = |at: &str| relay.failed_since(then, at);
        assert_eq!(failed("https://no.test/"), None);
        let mut browser = come().await;
        browser.write_all(b"CONNECT no.test:443 HTTP/1.1\r\nHost: no.test:443\r\n\r\n").await.unwrap();
        assert!(rest(browser).await.starts_with("HTTP/1.1 403 "));
        assert_eq!(failed("https://shop.test/"), None, "another site's");
        let why = failed("https://No.test/a").unwrap();
        let place = format!("the proxy 127.0.0.1:{port} (from --proxy-server)");
        assert_eq!(why, format!("{place} refused the tunnel to no.test:443: HTTP/1.1 403 Forbidden"));
        assert!(!why.contains("ann"));
        let mut browser = come().await;
        browser.write_all(b"GET http://no.test/ HTTP/1.1\r\nHost: no.test\r\n\r\n").await.unwrap();
        assert!(rest(browser).await.ends_with("\r\n\r\nno"), "its answer goes on as it came");
        let turned_down = format!("{place} turned down the credentials in its URL (HTTP/1.1 407 Login)");
        assert_eq!(failed("http://no.test/"), Some(turned_down));

        // With the session its connections end, and nobody listens.
        let browser = come().await;
        drop(relay);
        assert_eq!(rest(browser).await, "");
        assert!(TcpStream::connect(&address).await.is_err());
    }
}
