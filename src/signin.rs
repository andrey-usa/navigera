//! Sites that ask for a name and a password before they show a page (HTTP
//! authentication, common on staging servers): what a session answers.
//! `set credentials` gives a login for one site or for any that asks, an
//! address (`https://name:password@site/`) one for its own site.
//!
//! A login in an address doesn't go to the browser. Chrome and Moli keep it
//! as part of the page's address, and a page with such an address can't
//! `fetch("/api")`; the password would also be in every answer that names
//! the page.

use std::borrow::Cow;
use std::collections::HashMap;

use anyhow::{bail, Result};
use base64::Engine as _;
use serde_json::{json, Value};

#[derive(Clone, PartialEq)]
pub struct Login {
    pub user: String,
    pub password: String,
}

impl Login {
    /// The `Authorization` header that says it.
    fn basic(&self) -> String {
        let text = format!("{}:{}", self.user, self.password);
        format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(text))
    }

    /// `url` with the login in it.
    fn in_address(&self, url: &str) -> String {
        let encoded = |text: &str| -> String {
            text.bytes()
                .map(|b| match b {
                    b'-' | b'.' | b'_' | b'~' => (b as char).to_string(),
                    _ if b.is_ascii_alphanumeric() => (b as char).to_string(),
                    _ => format!("%{b:02X}"),
                })
                .collect()
        };
        let (scheme, rest) = url.split_once("://").unwrap_or(("https", url));
        format!("{scheme}://{}:{}@{rest}", encoded(&self.user), encoded(&self.password))
    }
}

/// How a paused request takes a login along that the browser won't add.
#[derive(Debug, PartialEq)]
pub enum Carry {
    /// The value of its `Authorization` header.
    Header(String),
    /// The address it goes on to, with the login in it. No page can see
    /// that one. Chrome uses the login if the site asks, and then for
    /// everything else on that site: new tabs, workers, Digest.
    Address(String),
}

/// What a browser does when a site asks.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Asks {
    /// It asks navigera, and goes on with the answer until its profile
    /// closes: Chrome. Another login is one it has to be handed
    /// ([`Carry::Address`]).
    Once,
    /// It asks for every request: Moli.
    Always,
    /// It asks for every request, and again as if for a new one when the
    /// site refused the answer (nine times): Lightpanda.
    Anew,
    /// It tells no one: Obscura.
    Never,
}

impl Asks {
    /// What tells a request from others: its id, or its address where the
    /// browser asks about one request under several ids.
    pub fn request<'a>(self, id: &'a str, url: &'a str) -> &'a str {
        if self == Asks::Anew {
            url
        } else {
            id
        }
    }
}

/// One session's logins, and what became of them.
#[derive(Default)]
pub struct SignIn {
    /// For any site that asks.
    any: Option<Login>,
    /// For one site only ([`site`]).
    sites: HashMap<String, Login>,
    /// Where the browser is signed in: with which login, and the address
    /// the site asked about.
    given: HashMap<String, (Login, String)>,
    /// What is known about requests before a site asks about them.
    noted: HashMap<String, Noted>,
    /// The address of the request refused last.
    refused: Option<String>,
    /// Sites that asked, in a browser where nobody can answer.
    asked: Vec<String>,
    /// One of them is new to the session's tabs.
    asked_anew: bool,
    /// What the page went without, one of a kind for each site: the last
    /// ones no answer has told of yet.
    unanswered: Vec<Unanswered>,
    told: usize,
}

/// A request whose site asked while there was no login for it.
#[derive(Clone, Debug, PartialEq)]
pub struct Unanswered {
    /// The site; "" when the proxy asked.
    pub site: String,
    /// `GET https://…`
    pub what: String,
    /// It waits for good: the browser can't be brought to give the page its
    /// 401.
    pub stuck: bool,
}

#[derive(PartialEq)]
enum Noted {
    /// It has a login with it: a site that asks about it has refused that.
    Tried,
    /// Another site's script makes it: a browser gives it no login.
    Strange,
}

/// [`SignIn::noted`] holds one entry per request on some browsers: emptied
/// at this many. A request on its way then gets one try more.
const NOTED_MAX: usize = 1000;

impl SignIn {
    /// Take a login for one site, or for any that asks. True when it is
    /// news.
    pub fn give(&mut self, site: Option<&str>, login: Login) -> bool {
        self.noted.clear();
        self.refused = None;
        let was = match site {
            Some(site) => self.sites.insert(site.to_string(), login.clone()),
            // The last word: for the sites named before, too.
            None => {
                self.sites.clear();
                self.any.replace(login.clone())
            }
        };
        was != Some(login)
    }

    /// `set credentials off`: no more answers. True when the browser goes
    /// on with one it has.
    pub fn stop(&mut self, asks: Asks) -> bool {
        let given = std::mem::take(&mut self.given);
        let keeps = asks == Asks::Once && !given.is_empty();
        // A site that asked will ask again.
        let (asked, asked_anew) = (std::mem::take(&mut self.asked), self.asked_anew);
        let given = if keeps { given } else { HashMap::new() };
        *self = SignIn { given, asked, asked_anew, ..Default::default() };
        keeps
    }

    /// The same logins for a browser, or a clean slate in one, that was
    /// given none yet.
    pub fn anew(&self) -> SignIn {
        SignIn { any: self.any.clone(), sites: self.sites.clone(), ..Default::default() }
    }

    /// The addresses whose requests must pause for this (`*`: all).
    pub fn patterns(&self) -> Vec<String> {
        if self.any.is_some() {
            return vec!["*".into()];
        }
        let asked = self.asked.iter().filter(|site| !self.sites.contains_key(*site));
        self.sites.keys().chain(asked).map(|site| format!("{site}/*")).collect()
    }

    /// `site` asks, there is no login for it, and nobody to type one: its
    /// requests are to pause from now on, so that the page can have its 401
    /// at once. True when that is news.
    pub fn asks(&mut self, site: &str) -> bool {
        let news = self.login(site).is_none() && !self.asked.iter().any(|asked| asked == site);
        if news {
            self.asked.push(site.to_string());
            self.asked_anew = true;
        }
        news
    }

    /// Whether a site has asked since the last call.
    pub fn asked_anew(&mut self) -> bool {
        std::mem::take(&mut self.asked_anew)
    }

    /// What the page goes without, to be told once.
    pub fn tell(&mut self, new: Unanswered) {
        if self.unanswered.iter().all(|old| old.site != new.site || old.stuck != new.stuck) {
            self.unanswered.push(new);
        }
    }

    /// What there is to tell since the last call, of sites that have no
    /// login still.
    pub fn untold(&mut self) -> Vec<Unanswered> {
        let new = &self.unanswered[std::mem::replace(&mut self.told, self.unanswered.len())..];
        let stuck = |site: &str| new.iter().any(|new| new.stuck && new.site == site);
        let without = |site: &str| site.is_empty() || self.login(site).is_none();
        let tells = |one: &&Unanswered| without(&one.site) && (one.stuck || !stuck(&one.site));
        new.iter().filter(tells).cloned().collect()
    }

    fn login(&self, site: &str) -> Option<&Login> {
        self.sites.get(site).or(self.any.as_ref())
    }

    /// What a paused request has to take along, because the browser won't
    /// ask, or has somebody else's login for this site. `strange`: another
    /// site's script makes it (Chrome sees to those itself, a header would
    /// not).
    pub fn carry(&mut self, asks: Asks, url: &str, request: &str, strange: bool) -> Option<Carry> {
        let site = site(url);
        let login = self.login(&site)?.clone();
        let given = self.given.get_mut(&site);
        if strange && (asks != Asks::Once || login.user.is_empty()) {
            if asks != Asks::Once {
                self.note(request, Noted::Strange);
            }
            return None;
        }
        let carry = match asks {
            Asks::Always => return None,
            Asks::Once => {
                let (has, asked) = given.filter(|(has, _)| *has != login)?;
                if login.user.is_empty() {
                    // To Chrome that is no login in an address.
                    Carry::Header(login.basic())
                } else {
                    // Every request takes it along until one goes to the
                    // address this site asks about: Chrome has it then.
                    if document(asked) == document(url) {
                        *has = login.clone();
                    }
                    Carry::Address(login.in_address(url))
                }
            }
            Asks::Anew | Asks::Never => Carry::Header(self.header(url)?),
        };
        self.note(request, Noted::Tried);
        Some(carry)
    }

    /// The `Authorization` header for a request to a site that is known to
    /// ask: named with its login, or it asked before.
    pub fn header(&self, url: &str) -> Option<String> {
        let site = site(url);
        let known = self.sites.contains_key(&site) || self.given.contains_key(&site);
        self.login(&site).filter(|_| known).map(Login::basic)
    }

    /// The answer to a site's question, as `Fetch.continueWithAuth` takes
    /// it. `site` is None for a proxy, `request` what tells this request
    /// from others, `url` its address. `Default`, the browser's own answer
    /// (Chrome's is a window for a person), where there is no login.
    pub fn answer(&mut self, site: Option<&str>, request: &str, url: &str) -> Value {
        let login = site.map_or(self.any.as_ref(), |site| self.login(site));
        let Some(login) = login.cloned() else { return json!({ "response": "Default" }) };
        // Chrome names the address it was sent to, with the login in it.
        let url = bare(url).into_owned();
        // A proxy may ask first, the site next, about the same request.
        let request = if site.is_some() { request.to_string() } else { format!("{request} proxy") };
        if let Some(noted) = self.noted.remove(&request) {
            if noted == Noted::Tried {
                // A browser forgets a login the site refused.
                self.given.retain(|at, _| Some(at.as_str()) != site);
                self.refused = Some(url);
            }
            return json!({ "response": "CancelAuth" });
        }
        self.note(&request, Noted::Tried);
        if let Some(site) = site {
            self.given.insert(site.to_string(), (login.clone(), url));
        }
        json!({ "response": "ProvideCredentials", "username": login.user, "password": login.password })
    }

    fn note(&mut self, request: &str, what: Noted) {
        if self.noted.len() >= NOTED_MAX {
            self.noted.clear();
        }
        self.noted.insert(request.to_string(), what);
    }

    /// Whether the site refused the login it got for this page, which says
    /// that it asks for one.
    pub fn refused(&self, asks: Asks, page: &str) -> bool {
        // No one says so there, but a login went with the request.
        if asks == Asks::Never {
            return self.sites.contains_key(&site(page));
        }
        self.refused.as_deref().is_some_and(|url| document(url) == document(page))
    }
}

/// An address without the place on the page.
fn document(url: &str) -> &str {
    url.split('#').next().unwrap_or_default()
}

/// The site of an address, as a browser names it: scheme, host, and the
/// port when it isn't the scheme's own.
pub fn site(url: &str) -> String {
    let url = bare(url);
    let Some((scheme, rest)) = url.split_once("://") else { return String::new() };
    let scheme = scheme.to_ascii_lowercase();
    let host = rest.split(['/', '?', '#', '\\']).next().unwrap_or_default().to_ascii_lowercase();
    let own = match scheme.as_str() {
        "http" => ":80",
        "https" => ":443",
        _ => ":",
    };
    format!("{scheme}://{}", host.strip_suffix(own).unwrap_or(&host).trim_end_matches(':'))
}

/// The site a person names: a host, with or without the rest.
pub fn named(site: &str) -> Result<String> {
    let site = self::site(&crate::protocol::normalize_url(site));
    let host = site.strip_prefix("http://").or(site.strip_prefix("https://")).unwrap_or_default();
    if host.is_empty() || host.contains('*') {
        bail!("name one site, such as staging.example.com");
    }
    Ok(site)
}

/// Where the login stands in an address: from here to its `@`, and whether
/// a browser would find it there. (`/`, `?` and `#` in a password end the
/// address's first part: `https://ada:a/b@site/` is the host `ada`.)
fn login_in(url: &str) -> Option<(usize, usize, bool)> {
    let start = url.find("://")?;
    if !url[..start].chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c)) {
        return None;
    }
    let start = start + 3;
    let rest = &url[start..];
    let first = &rest[..rest.find(['/', '?', '#', '\\']).unwrap_or(rest.len())];
    if let Some(at) = first.rfind('@') {
        return Some((start, start + at, true));
    }
    let port = first.rsplit_once(':')?.1;
    let odd = !port.is_empty() && !port.ends_with(']') && !port.bytes().all(|b| b.is_ascii_digit());
    rest.rfind('@').filter(|_| odd).map(|at| (start, start + at, false))
}

/// An address without the login in it.
pub fn bare(url: &str) -> Cow<'_, str> {
    match login_in(url) {
        Some((from, at, true)) => Cow::Owned(format!("{}{}", &url[..from], &url[at + 1..])),
        _ => Cow::Borrowed(url),
    }
}

/// An address as a message quotes it: `***` for the login in it.
pub fn shown(url: &str) -> Cow<'_, str> {
    match login_in(url) {
        Some((from, at, _)) => Cow::Owned(format!("{}***{}", &url[..from], &url[at..])),
        None => Cow::Borrowed(url),
    }
}

/// What to open for `https://name:password@site/`, and the login in it.
pub fn from_address(url: &str) -> Result<(String, Option<Login>)> {
    let web = ["http://", "https://"].iter().any(|s| url.get(..s.len()).is_some_and(|u| u.eq_ignore_ascii_case(s)));
    let Some((from, at, clear)) = login_in(url).filter(|_| web) else { return Ok((url.to_string(), None)) };
    if !clear {
        bail!("write a / in the address's name or password as %2F, a ? as %3F, a # as %23");
    }
    let (user, password) = url[from..at].split_once(':').unwrap_or((&url[from..at], ""));
    let login = Login { user: crate::proxy::percent_decoded(user), password: crate::proxy::percent_decoded(password) };
    let empty = login.user.is_empty() && login.password.is_empty();
    Ok((bare(url).into_owned(), (!empty).then_some(login)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SITE: &str = "https://staging.test";

    fn login(user: &str) -> Login {
        Login { user: user.into(), password: "pw".into() }
    }

    fn kind(answer: &Value) -> &str {
        answer["response"].as_str().unwrap()
    }

    #[test]
    fn a_login_is_taken_out_of_an_address() {
        let took = |url: &str| {
            let (url, login) = from_address(url).unwrap();
            (url, login.map(|l| format!("{} / {}", l.user, l.password)))
        };
        let some = |s: &str| Some(s.to_string());
        assert_eq!(took("https://ada:pw@staging.test/a?b#c"), ("https://staging.test/a?b#c".into(), some("ada / pw")));
        assert_eq!(took("HTTP://ada:l%40ce%3A1@h:81"), ("HTTP://h:81".into(), some("ada / l@ce:1")));
        assert_eq!(took("https://ada:a@b@staging.test/"), ("https://staging.test/".into(), some("ada / a@b")));
        assert_eq!(took("https://token@staging.test/"), ("https://staging.test/".into(), some("token / ")));
        assert_eq!(took("https://@staging.test/"), ("https://staging.test/".into(), None));
        assert_eq!(took("http://ada:pw@[::1]:3000/"), ("http://[::1]:3000/".into(), some("ada / pw")));
        // An `@` that is no login's.
        for url in [
            "https://medium.test/@ada/post",
            "http://localhost:3000/?to=ada@b.test",
            "http://[::1]:3000/@ada",
            "http://[::1]/@ada",
            "http://h:/@ada",
            "data:text/html,<a href='http://ada:pw@h/'>x</a>",
            "about:blank",
            "ftp://ada:pw@h/",
        ] {
            assert_eq!(took(url), (url.to_string(), None));
        }
    }

    #[test]
    fn a_site_has_one_name() {
        for url in ["https://Staging.test/a", "https://staging.test:443", "HTTPS://ada:pw@staging.test:/?q#f"] {
            assert_eq!(site(url), SITE, "{url}");
        }
        assert_eq!(site("http://staging.test:443/"), "http://staging.test:443");
        assert_eq!(site("http://[::1]:80/x"), "http://[::1]");
        assert_eq!(site("http://localhost:3000"), "http://localhost:3000");
        assert_eq!(site("about:blank"), "");
    }

    #[test]
    fn a_person_names_a_site() {
        for (named, site) in [
            ("staging.test", "https://staging.test"),
            ("HTTPS://Staging.test:443/a?b=https://x/", "https://staging.test"),
            ("localhost:3000/admin", "http://localhost:3000"),
            ("http://10.0.0.7", "http://10.0.0.7"),
        ] {
            assert_eq!(super::named(named).unwrap(), site);
        }
        for named in ["", " ", "*.staging.test", "https://*", "file:///tmp/a", "about:blank", "/admin"] {
            assert!(super::named(named).is_err(), "{named:?}");
        }
    }

    #[test]
    fn no_message_quotes_a_login() {
        assert_eq!(shown("https://ada:pw@h/@x"), "https://***@h/@x");
        assert_eq!(shown("https://token@h/"), "https://***@h/");
        assert_eq!(shown("ws://ada:pw@h:1/"), "ws://***@h:1/");
        assert_eq!(shown("https://h/@x"), "https://h/@x");
        assert_eq!(bare("https://ada:pw@h/@x"), "https://h/@x");
        // A password that isn't written as an address wants it: what to do
        // is said, and nothing of it.
        for url in ["https://ada:a/b@h/", "https://ada:a?b@h/", "https://ada:a#b@h/x@y"] {
            let said = from_address(url).err().unwrap().to_string();
            assert!(said.contains("%2F") && !said.contains("ada"), "{said}");
            assert!(!shown(url).contains("ada"), "{}", shown(url));
        }
    }

    #[test]
    fn a_site_gets_its_own_login_and_a_wrong_one_once() {
        for asks in [Asks::Once, Asks::Always] {
            let mut s = SignIn::default();
            assert_eq!(kind(&s.answer(Some(SITE), "r0", SITE)), "Default");
            assert!(s.give(Some(SITE), login("ada")));
            assert!(!s.give(Some(SITE), login("ada")), "no news");
            assert_eq!(s.patterns(), [format!("{SITE}/*")]);
            assert_eq!(s.carry(asks, SITE, "r1", false), None, "{asks:?} asks");
            assert_eq!(s.answer(Some(SITE), "r1", SITE)["username"], "ada");
            assert_eq!(kind(&s.answer(Some("https://elsewhere.test"), "r2", "")), "Default");
            assert_eq!(kind(&s.answer(None, "r3", "")), "Default", "a proxy");
            assert!(!s.refused(asks, SITE));
            // Asked about the same request again.
            assert_eq!(kind(&s.answer(Some(SITE), "r1", "https://staging.test/a")), "CancelAuth");
            assert!(s.refused(asks, "https://staging.test/a#b") && !s.refused(asks, SITE));
            // The next request is a new try, and a new login a new start.
            assert_eq!(kind(&s.answer(Some(SITE), "r4", SITE)), "ProvideCredentials");
            s.give(Some(SITE), login("bob"));
            assert!(!s.refused(asks, "https://staging.test/a"));
        }
    }

    #[test]
    fn set_credentials_answer_any_site_and_a_proxy() {
        let mut s = SignIn::default();
        s.give(Some(SITE), login("ada"));
        s.give(None, login("bob"));
        assert_eq!(s.patterns(), ["*"]);
        assert_eq!(s.answer(Some(SITE), "r1", SITE)["username"], "bob", "the last word");
        assert_eq!(s.answer(Some("https://elsewhere.test"), "r2", "")["username"], "bob");
        // A proxy asks, then the site behind it, about one request.
        assert_eq!(s.answer(None, "r3", "")["username"], "bob");
        assert_eq!(s.answer(Some(SITE), "r3", "")["username"], "bob");
        assert_eq!(kind(&s.answer(None, "r3", "")), "CancelAuth");
        // A site an address names afterwards gets that one.
        s.give(Some(SITE), login("eve"));
        assert_eq!(s.answer(Some(SITE), "r4", SITE)["username"], "eve");
        assert!(s.stop(Asks::Once), "Chrome goes on with what it has");
        assert_eq!(kind(&s.answer(Some(SITE), "r5", SITE)), "Default");
        assert!(s.patterns().is_empty());
    }

    /// Chrome goes on as the first user until it is handed another one, and
    /// takes that over only where the site asks.
    #[test]
    fn another_user_is_handed_to_chrome_until_it_has_the_login() {
        let to = |path: &str| format!("{SITE}{path}");
        let bob = |path: &str| Some(Carry::Address(format!("https://bob:pw@staging.test{path}")));
        let mut s = SignIn::default();
        s.give(Some(SITE), login("ada"));
        s.answer(Some(SITE), "r1", &to("/a"));
        assert_eq!(s.carry(Asks::Once, &to("/a"), "r2", false), None);
        s.give(Some(SITE), login("bob"));
        assert_eq!(s.carry(Asks::Once, &to("/public"), "r3", false), bob("/public"));
        assert_eq!(s.carry(Asks::Once, &to("/b"), "r4", false), bob("/b"));
        assert_eq!(s.carry(Asks::Once, "https://elsewhere.test/a", "r5", false), None);
        assert_eq!(s.carry(Asks::Once, &to("/a"), "r6", false), bob("/a"), "where the site asks");
        assert_eq!(s.carry(Asks::Once, &to("/public"), "r7", false), None, "Chrome has it");
        // A question about a request that took it along: refused, and
        // asked about the address it was sent to. Chrome has none then.
        s.give(Some(SITE), login("eve"));
        assert!(s.carry(Asks::Once, &to("/a"), "r8", false).is_some());
        assert_eq!(kind(&s.answer(Some(SITE), "r8", "https://eve:pw@staging.test/a")), "CancelAuth");
        assert!(s.refused(Asks::Once, &to("/a")));
        assert_eq!(s.carry(Asks::Once, &to("/a"), "r9", false), None);
        // No name: Chrome would see no login in that address.
        s.answer(Some(SITE), "r9", &to("/a"));
        s.give(Some(SITE), Login { user: String::new(), password: "token".into() });
        assert_eq!(s.carry(Asks::Once, &to("/a"), "r10", false), Some(Carry::Header("Basic OnRva2Vu".into())));
        assert!(s.carry(Asks::Once, &to("/a"), "r11", false).is_some(), "Chrome still has eve");
    }

    #[test]
    fn a_login_in_an_address_is_written_as_one() {
        let odd = Login { user: "a da".into(), password: "l@ve:1/2?#%é".into() };
        let url = odd.in_address("http://h:81/x?y");
        assert_eq!(url, "http://a%20da:l%40ve%3A1%2F2%3F%23%25%C3%A9@h:81/x?y");
        assert!(from_address(&url).unwrap() == ("http://h:81/x?y".to_string(), Some(odd)));
    }

    #[test]
    fn a_browser_that_never_asks_gets_a_header_from_the_start() {
        let ada = || Some(Carry::Header("Basic YWRhOnB3".into()));
        for asks in [Asks::Anew, Asks::Never] {
            let mut s = SignIn::default();
            s.give(Some(SITE), login("ada"));
            assert_eq!(s.carry(asks, "https://staging.test/a", "https://staging.test/a", false), ada(), "{asks:?}");
            assert_eq!(s.carry(asks, "https://elsewhere.test", "x", false), None);
            let refused = s.refused(asks, "https://staging.test/a");
            assert_eq!(refused, asks == Asks::Never, "a page that asks, though it got the login");
            // It went with the header: a question now is a refusal.
            assert_eq!(kind(&s.answer(Some(SITE), "https://staging.test/a", "")), "CancelAuth");
        }
        // `set credentials`: no site is known until one asks.
        let mut s = SignIn::default();
        s.give(None, login("ada"));
        assert_eq!(s.carry(Asks::Anew, SITE, "a", false), None);
        assert_eq!(kind(&s.answer(Some(SITE), "a", "a")), "ProvideCredentials");
        // Another request that was on its way before that answer.
        assert_eq!(kind(&s.answer(Some(SITE), "b", "b")), "ProvideCredentials");
        assert_eq!(s.carry(Asks::Anew, SITE, "a", false), ada(), "no question the next time");
        assert_eq!(kind(&s.answer(Some(SITE), "a", "a")), "CancelAuth");
        assert_eq!(s.carry(Asks::Anew, SITE, "a", false), None, "refused: asked again");
    }

    /// `fetch("https://staging.test/api")` in a page of another site: that
    /// one gets no login, and no refusal is made of it.
    #[test]
    fn another_sites_script_gets_no_login() {
        let api = "https://staging.test/api";
        for asks in [Asks::Always, Asks::Anew, Asks::Never] {
            let mut s = SignIn::default();
            s.give(Some(SITE), login("ada"));
            assert_eq!(kind(&s.answer(Some(SITE), "page", SITE)), "ProvideCredentials");
            assert_eq!(s.carry(asks, api, api, true), None, "{asks:?}");
            assert_eq!(kind(&s.answer(Some(SITE), api, api)), "CancelAuth", "{asks:?}");
            assert!(asks == Asks::Never || !s.refused(asks, api));
            // The site's own page asks for the same.
            assert_eq!(s.carry(asks, api, api, false).is_some(), asks != Asks::Always);
        }
        // Chrome uses a login in an address only where it may.
        let mut s = SignIn::default();
        s.give(Some(SITE), login("ada"));
        s.answer(Some(SITE), "r1", SITE);
        s.give(Some(SITE), login("bob"));
        assert!(matches!(s.carry(Asks::Once, api, "r2", true), Some(Carry::Address(_))));
        s.give(Some(SITE), Login { user: String::new(), password: "token".into() });
        assert_eq!(s.carry(Asks::Once, api, "r3", true), None);
        assert!(s.carry(Asks::Once, api, "r4", false).is_some());
    }

    #[test]
    fn a_new_browser_gets_the_logins() {
        let mut s = SignIn::default();
        s.give(None, login("ada"));
        s.give(Some(SITE), login("bob"));
        s.answer(Some(SITE), "r1", SITE);
        let mut next = s.anew();
        assert_eq!(next.carry(Asks::Once, SITE, "r1", false), None);
        assert_eq!(next.answer(Some(SITE), "r1", SITE)["username"], "bob");
        assert_eq!(next.answer(Some("https://elsewhere.test"), "r2", "")["username"], "ada");
        assert!(!s.anew().stop(Asks::Once), "that one has none yet");
    }

    #[test]
    fn requests_are_not_remembered_without_end() {
        let mut s = SignIn::default();
        s.give(None, login("ada"));
        for i in 0..3 * NOTED_MAX {
            assert_eq!(kind(&s.answer(Some(SITE), &format!("r{i}"), SITE)), "ProvideCredentials");
        }
        assert!(s.noted.len() <= NOTED_MAX);
    }
}
