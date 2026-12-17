//! Only the optional, read-only identity check uses this transport.
//! There is no background I/O to cancel or drain after the deadline.
use super::{
    ConfigIdentity, ConfigIdentityReply, Endpoint, Envelope, Request, read_packet_bounded,
    write_packet,
};
use std::{
    io::{self, ErrorKind, Read, Write},
    time::{Duration, Instant},
};

#[cfg(windows)]
mod windows;

const POLL: Duration = Duration::from_millis(2);
const REPLY_LIMIT: usize = 128;

pub(super) fn confirm(
    endpoint: &Endpoint,
    expected: ConfigIdentity,
    timeout: Duration,
) -> io::Result<bool> {
    let name = endpoint.name();
    exchange(
        &SystemClock,
        timeout,
        || open_now(&name),
        Envelope {
            key: endpoint.key.clone(),
            cmd: Request::CheckConfigIdentity { expected },
        },
    )
}

// Linux GenericNamespaced is abstract AF_UNIX, with no filesystem path lookup.
// Other Unix name mappings are not part of this probe's contract.
#[cfg(target_os = "linux")]
fn open_now(name: &str) -> io::Result<interprocess::local_socket::Stream> {
    use interprocess::{
        ConnectWaitMode,
        local_socket::{ConnectOptions, GenericNamespaced, ToNsName},
    };

    ConnectOptions::new()
        .name(name.to_ns_name::<GenericNamespaced>()?)
        .wait_mode(ConnectWaitMode::Timeout(Duration::ZERO))
        .nonblocking_stream(true)
        .connect_sync()
}

#[cfg(windows)]
fn open_now(name: &str) -> io::Result<windows::LocalPipe> {
    windows::LocalPipe::open(name)
}

trait Clock {
    fn now(&self) -> Instant;
    fn sleep(&self, duration: Duration);
}

struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Instant {
        Instant::now()
    }

    fn sleep(&self, duration: Duration) {
        std::thread::sleep(duration);
    }
}

fn timeout_error() -> io::Error {
    io::Error::new(ErrorKind::TimedOut, "config identity IPC deadline reached")
}

struct Budget<'a, C> {
    clock: &'a C,
    end: Instant,
}

impl<C: Clock> Budget<'_, C> {
    fn remaining(&self) -> io::Result<Duration> {
        self.end
            .checked_duration_since(self.clock.now())
            .filter(|d| !d.is_zero())
            .ok_or_else(timeout_error)
    }
}

fn exchange<C: Clock, S: Read + Write>(
    clock: &C,
    timeout: Duration,
    open: impl FnOnce() -> io::Result<S>,
    request: Envelope,
) -> io::Result<bool> {
    let end = clock
        .now()
        .checked_add(timeout)
        .ok_or_else(|| io::Error::new(ErrorKind::InvalidInput, "invalid IPC timeout"))?;
    let budget = Budget { clock, end };
    budget.remaining()?;
    let stream = open();
    budget.remaining()?;
    let mut io = ExchangeStream {
        stream: stream?,
        budget,
    };
    write_packet(&mut io, &request)?;
    let reply = read_packet_bounded::<ConfigIdentityReply>(&mut io, REPLY_LIMIT);
    io.budget.remaining()?;
    Ok(reply?.config_identity_matches)
}

struct ExchangeStream<'a, C, S> {
    stream: S,
    budget: Budget<'a, C>,
}

impl<C: Clock, S> ExchangeStream<'_, C, S> {
    fn transfer(
        &mut self,
        write: bool,
        mut op: impl FnMut(&mut S) -> io::Result<usize>,
    ) -> io::Result<usize> {
        loop {
            self.budget.remaining()?;
            let result = op(&mut self.stream);
            let left = self.budget.remaining()?;
            match result {
                Ok(0) if write => {}
                Err(ref e)
                    if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => {}
                _ => return result,
            }
            self.budget.clock.sleep(left.min(POLL));
        }
    }
}

impl<C: Clock, S: Read> Read for ExchangeStream<'_, C, S> {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        self.transfer(false, |s| s.read(output))
    }
}

impl<C: Clock, S: Write> Write for ExchangeStream<'_, C, S> {
    fn write(&mut self, input: &[u8]) -> io::Result<usize> {
        if input.is_empty() {
            return Ok(0);
        }
        self.transfer(true, |s| s.write(input))
    }

    fn flush(&mut self) -> io::Result<()> {
        // Each write already targets the kernel; never wait on the peer to drain.
        Ok(())
    }
}

#[cfg(test)]
mod tests;
