//! A free port for a server that has to be told one: Safari's driver, and
//! the CDP servers Lightpanda, Obscura and Moli.

use std::net::{TcpListener, UdpSocket};
use std::time::Duration;

use anyhow::{bail, Context, Result};

/// A TCP port on 127.0.0.1 that nobody listens on, kept from other navigera
/// processes until it is dropped. Drop it once the server listens.
///
/// A port that is only looked up can be given to two sessions that start
/// together: the slower one's server ends, "address already in use", but by
/// then its session may have had its answer from the other's, and works in
/// the other's browser. So whoever takes a port holds the UDP port of the
/// same number as well, for as long as its server isn't listening. Nothing
/// is left behind when a process is killed.
pub struct FreePort {
    number: u16,
    _mine: Option<UdpSocket>,
}

impl FreePort {
    pub fn pick() -> Result<FreePort> {
        Self::from(|| TcpListener::bind("127.0.0.1:0"), |number| UdpSocket::bind(("127.0.0.1", number)))
    }

    /// The first of the ports `next` finds that `hold` gets. Another session
    /// that holds one is over with it in a moment: with hardly a port left,
    /// that is waited for, ten seconds at most.
    fn from(
        mut next: impl FnMut() -> std::io::Result<TcpListener>,
        hold: impl Fn(u16) -> std::io::Result<UdpSocket>,
    ) -> Result<FreePort> {
        let mut refused = 0;
        for tries in 0..1000 {
            if tries >= 20 {
                std::thread::sleep(Duration::from_millis(10));
            }
            let free = next().context("no free port on 127.0.0.1")?;
            let number = free.local_addr()?.port();
            // While `free` is open no server can start on this port, so one
            // whose server isn't listening yet still holds its UDP port.
            match hold(number) {
                Ok(mine) => return Ok(FreePort { number, _mine: Some(mine) }),
                Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {}
                // Not another session's: UDP isn't to be had on this port
                // (Windows keeps some to itself), or not at all (a sandbox).
                Err(_) => {
                    refused += 1;
                    if refused == 20 {
                        return Ok(FreePort { number, _mine: None });
                    }
                }
            }
        }
        bail!("no free port on 127.0.0.1: all that are left are held by sessions that are starting; try again when fewer start at once")
    }

    pub fn number(&self) -> u16 {
        self.number
    }

    /// Something has this port by now: any program's connection can be given
    /// it until the server listens.
    pub fn taken(&self) -> bool {
        TcpListener::bind(("127.0.0.1", self.number)).is_err()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listener(number: u16) -> std::io::Result<TcpListener> {
        TcpListener::bind(("127.0.0.1", number))
    }

    /// Whether it holds within ten seconds. A program that another test
    /// starts has a copy of each socket open here until it runs, so a port
    /// let go is free only a moment later.
    fn soon(holds: impl Fn() -> bool) -> bool {
        let until = std::time::Instant::now() + Duration::from_secs(10);
        while !holds() {
            if std::time::Instant::now() >= until {
                return false;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        true
    }

    fn free_listener(number: u16) -> std::io::Result<TcpListener> {
        let listening = std::cell::OnceCell::new();
        soon(|| listener(number).map(|l| listening.set(l)).is_ok());
        listening.into_inner().ok_or(std::io::ErrorKind::AddrInUse.into())
    }

    fn udp(number: u16) -> std::io::Result<UdpSocket> {
        UdpSocket::bind(("127.0.0.1", number))
    }

    #[test]
    fn a_port_is_given_once_until_it_is_dropped() {
        // Asked for by its number below, so it is one the system gives to no
        // other program's connection: those start at 32768, or higher.
        let mut numbers = (0..10_000).map(|i| 20_000 + (std::process::id() as u16 % 10_000 + i) % 10_000);
        let next = || numbers.find_map(|number| listener(number).ok()).ok_or(std::io::ErrorKind::AddrInUse.into());
        let mut first = Some(FreePort::from(next, udp).unwrap());
        let number = first.as_ref().unwrap().number();
        // The system offers the first one's port twice, then another.
        let mut offers = 0;
        let mut offer = || {
            offers += 1;
            free_listener(if offers < 3 { number } else { 0 })
        };
        assert_ne!(FreePort::from(&mut offer, udp).unwrap().number(), number);
        assert!(offers >= 3, "{offers}");
        // Nothing but navigera is kept off it: its server can start.
        assert!(soon(|| !first.as_ref().unwrap().taken()));
        let server = free_listener(number).unwrap();
        assert!(first.as_ref().unwrap().taken());
        drop(server);
        // With no other port left, the next one waits until this is let go.
        let mut offers = 0;
        let mut offer = || {
            offers += 1;
            if offers == 60 {
                first = None;
            }
            free_listener(number)
        };
        assert_eq!(FreePort::from(&mut offer, udp).unwrap().number(), number);
        assert!(offers >= 60, "{offers}");
    }

    #[test]
    fn without_udp_there_is_still_a_port() {
        let none = |_| Err(std::io::ErrorKind::PermissionDenied.into());
        let found = FreePort::from(|| listener(0), none).unwrap();
        assert!(soon(|| !found.taken()));
    }
}
