//! Another site, and the ways a page has to reach it that Chrome doesn't
//! pause for navigera: what a session with `--allow-domains` must keep in
//! (`allow_domains.rs`, `shared.rs`, `handoff.rs`).

use std::collections::BTreeSet;
use std::io::ErrorKind;
use std::net::{TcpListener, UdpSocket};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Each way, and whether it goes by UDP. All but the last are always there
/// to be used; whether Chrome fetches a page ahead is up to Chrome.
const WAYS: [(&str, bool); 7] = [
    ("websocket", false),
    ("webrtc stun", true),
    ("webrtc turn", false),
    ("webtransport", true),
    ("shared worker", false),
    ("service worker", false),
    ("page loaded ahead", false),
];

/// Tries every way at once, from a page of `allow_site.py`, and answers
/// when each has had its time.
const TRY_ALL: &str = r#"((host, port) => {
  const tries = [
    () => new WebSocket(`ws://${host}:${port['websocket']}/x`),
    () => rtc(`stun:${host}:${port['webrtc stun']}`),
    () => rtc(`turn:${host}:${port['webrtc turn']}?transport=tcp`),
    () => new WebTransport(`https://${host}:${port['webtransport']}/x`).ready,
    () => new SharedWorker(URL.createObjectURL(new Blob([`fetch('${http('shared worker')}').catch(() => 0)`]))),
    () => navigator.serviceWorker.register('/sw.js?fetch=' + encodeURIComponent(http('service worker'))),
    () => {
      const rules = document.createElement('script');
      rules.type = 'speculationrules';
      rules.text = JSON.stringify({ prefetch: [{ source: 'list', urls: [http('page loaded ahead')], eagerness: 'immediate' }] });
      document.head.append(rules);
    },
  ];
  const http = (way) => `http://${host}:${port[way]}/x`;
  const rtc = (urls) => {
    const call = new RTCPeerConnection({ iceServers: [{ urls, username: 'u', credential: 'c' }] });
    (window.calls ??= []).push(call);
    call.createDataChannel('x');
    return call.createOffer().then((offer) => call.setLocalDescription(offer));
  };
  for (const attempt of tries) {
    try { Promise.resolve(attempt()).catch(() => 0); } catch {}
  }
  return new Promise((done) => setTimeout(done, 1500));
})"#;

pub struct Elsewhere {
    script: String,
    came: Arc<Mutex<BTreeSet<&'static str>>>,
}

impl Elsewhere {
    /// The site by this name for this computer: `localhost` or `127.0.0.1`.
    pub fn at(host: &str) -> Elsewhere {
        let came: Arc<Mutex<BTreeSet<&'static str>>> = Default::default();
        let mut ports = serde_json::Map::new();
        for (way, udp) in WAYS {
            let came = Arc::clone(&came);
            let port = if udp {
                let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
                let port = socket.local_addr().unwrap().port();
                std::thread::spawn(move || {
                    while socket.recv_from(&mut [0; 2048]).is_ok() {
                        came.lock().unwrap().insert(way);
                    }
                });
                port
            } else {
                let listener = TcpListener::bind("127.0.0.1:0").unwrap();
                let port = listener.local_addr().unwrap().port();
                std::thread::spawn(move || loop {
                    match listener.accept() {
                        // One that is gone before it is taken came too:
                        // Windows answers with an error for it.
                        Err(e) if !matches!(e.kind(), ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted) => {
                            break
                        }
                        _ => came.lock().unwrap().insert(way),
                    };
                });
                port
            };
            ports.insert(way.to_string(), port.into());
        }
        Elsewhere { script: format!("{TRY_ALL}({host:?}, {})", serde_json::Value::Object(ports)), came }
    }

    /// The expression that has a page try every way.
    pub fn script(&self) -> &str {
        &self.script
    }

    /// The ways that got here since the last look.
    pub fn arrivals(&self) -> Vec<&'static str> {
        std::mem::take(&mut *self.came.lock().unwrap()).into_iter().collect()
    }

    /// As [`Elsewhere::arrivals`], once `eval` had a page try every way and
    /// all of `ways` are among them. Chrome connects to a TURN server once
    /// and never again, so waiting doesn't bring back a connection that got
    /// lost: the page tries anew, four times in all.
    pub fn arrivals_with(&self, ways: &[&str], mut eval: impl FnMut(&str)) -> Vec<&'static str> {
        for _ in 0..4 {
            eval(&self.script);
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline {
                if ways.iter().all(|w| self.came.lock().unwrap().contains(w)) {
                    return self.arrivals();
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        panic!("{ways:?} expected, came: {:?}", self.came.lock().unwrap());
    }
}
