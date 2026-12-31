//! A TCP connection that goes on after its process was paused.

use std::io::{ErrorKind, Read, Result, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

/// On Linux a read with a time limit ends with "Interrupted system call" when
/// the process is stopped and goes on: Ctrl+Z and `fg`, a debugger. Nothing
/// is wrong with the connection then, so the same read is made again.
pub struct Steady(pub TcpStream);

/// `call` until it isn't interrupted. Each try has the whole time limit to
/// itself, so one interrupted again and again ends once `limit` has passed,
/// as a read that had no answer in time.
fn again<T>(limit: impl Fn() -> Result<Option<Duration>>, mut call: impl FnMut() -> Result<T>) -> Result<T> {
    let started = Instant::now();
    loop {
        match call() {
            Err(e) if e.kind() == ErrorKind::Interrupted => {
                if limit()?.is_some_and(|limit| started.elapsed() >= limit) {
                    return Err(ErrorKind::TimedOut.into());
                }
            }
            done => return done,
        }
    }
}

impl Read for Steady {
    fn read(&mut self, buf: &mut [u8]) -> Result<usize> {
        again(|| self.0.read_timeout(), || (&self.0).read(buf))
    }
}

impl Write for Steady {
    fn write(&mut self, buf: &[u8]) -> Result<usize> {
        again(|| self.0.write_timeout(), || (&self.0).write(buf))
    }

    fn flush(&mut self) -> Result<()> {
        self.0.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_interrupted_call_is_made_again_but_not_for_ever() {
        let hour = || Ok(Some(Duration::from_secs(3600)));
        let mut calls = 0;
        let read = again(hour, || {
            calls += 1;
            if calls < 4 {
                Err(ErrorKind::Interrupted.into())
            } else {
                Ok(7)
            }
        });
        assert_eq!((read.unwrap(), calls), (7, 4));
        // Nothing but an interruption is tried again.
        let mut calls = 0;
        let failed = again(hour, || {
            calls += 1;
            Err::<(), _>(ErrorKind::ConnectionReset.into())
        });
        assert_eq!((failed.unwrap_err().kind(), calls), (ErrorKind::ConnectionReset, 1));
        // Interrupted for as long as the limit is.
        let short = || Ok(Some(Duration::from_millis(5)));
        let over = again(short, || Err::<(), _>(ErrorKind::Interrupted.into()));
        assert_eq!(over.unwrap_err().kind(), ErrorKind::TimedOut);
    }
}
