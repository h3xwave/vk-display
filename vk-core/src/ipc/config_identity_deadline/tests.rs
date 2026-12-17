use super::*;
use std::{
    cell::{Cell, RefCell},
    io::Cursor,
};

struct FakeClock(Cell<Instant>);

impl Default for FakeClock {
    fn default() -> Self {
        Self(Cell::new(Instant::now()))
    }
}

impl FakeClock {
    fn advance(&self, duration: Duration) {
        self.0.set(self.0.get() + duration);
    }
}

impl Clock for FakeClock {
    fn now(&self) -> Instant {
        self.0.get()
    }

    fn sleep(&self, duration: Duration) {
        assert!(duration > Duration::ZERO && duration <= POLL);
        self.advance(duration);
    }
}

struct Mock<'a> {
    clock: &'a FakeClock,
    written: &'a RefCell<Vec<u8>>,
    incoming: Cursor<Vec<u8>>,
    short_write: usize,
    first_blocked_write: bool,
    write_delay: Duration,
    read_delay: Duration,
    silent: bool,
}

impl<'a> Mock<'a> {
    fn new(clock: &'a FakeClock, written: &'a RefCell<Vec<u8>>, incoming: Vec<u8>) -> Self {
        Self {
            clock,
            written,
            incoming: Cursor::new(incoming),
            short_write: usize::MAX,
            first_blocked_write: false,
            write_delay: Duration::ZERO,
            read_delay: Duration::ZERO,
            silent: false,
        }
    }
}

impl Read for Mock<'_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        self.clock.advance(self.read_delay);
        if self.silent {
            return Err(ErrorKind::WouldBlock.into());
        }
        self.incoming.read(out)
    }
}

impl Write for Mock<'_> {
    fn write(&mut self, input: &[u8]) -> io::Result<usize> {
        self.clock.advance(self.write_delay);
        if std::mem::take(&mut self.first_blocked_write) {
            return Ok(0);
        }
        let take = input.len().min(self.short_write);
        self.written.borrow_mut().extend_from_slice(&input[..take]);
        Ok(take)
    }

    fn flush(&mut self) -> io::Result<()> {
        panic!("a probe must not flush or drain")
    }
}

fn reply(value: &impl serde::Serialize) -> Vec<u8> {
    let mut packet = Vec::new();
    write_packet(&mut packet, value).unwrap();
    packet
}

fn request() -> Envelope {
    Envelope {
        key: "f".repeat(32),
        cmd: Request::CheckConfigIdentity {
            expected: serde_json::from_value(serde_json::to_value([13u8; 16]).unwrap()).unwrap(),
        },
    }
}

#[test]
fn config_identity_budget_keeps_the_original_authenticated_frame_with_short_writes() {
    let clock = FakeClock::default();
    let sent = RefCell::new(Vec::new());
    let mut stream = Mock::new(
        &clock,
        &sent,
        reply(&ConfigIdentityReply {
            config_identity_matches: true,
        }),
    );
    stream.first_blocked_write = true;
    stream.short_write = 3;
    let cmd = request();
    let expected = reply(&cmd);
    assert!(exchange(&clock, Duration::from_millis(12), || Ok(stream), cmd).unwrap());
    assert_eq!(*sent.borrow(), expected);
}

#[test]
fn config_identity_budget_includes_open_write_and_complete_reply_and_rejects_at_cutoff() {
    let ms = Duration::from_millis;
    for (connect_ms, write_ms, read_ms, cutoff, success) in [
        (2, 2, 1, 9, true),
        (2, 2, 1, 8, false), // EOF of the complete reply at, not before, the deadline.
        (2, 2, 2, 9, false), // A well-formed true reply after the cutoff.
        (6, 0, 0, 6, false), // No request on a late open.
    ] {
        let clock = FakeClock::default();
        let sent = RefCell::new(Vec::new());
        let mut stream = Mock::new(
            &clock,
            &sent,
            reply(&ConfigIdentityReply {
                config_identity_matches: true,
            }),
        );
        stream.write_delay = ms(write_ms);
        stream.read_delay = ms(read_ms);
        let result = exchange(
            &clock,
            ms(cutoff),
            || {
                clock.advance(ms(connect_ms));
                Ok(stream)
            },
            request(),
        );
        if success {
            assert!(result.unwrap());
        } else {
            assert_eq!(result.unwrap_err().kind(), ErrorKind::TimedOut);
        }
        if connect_ms >= cutoff {
            assert!(sent.borrow().is_empty());
        }
    }
    let clock = FakeClock::default();
    let result = exchange::<_, Cursor<Vec<u8>>>(
        &clock,
        Duration::ZERO,
        || panic!("zero budget must not open a connection"),
        request(),
    );
    assert_eq!(result.unwrap_err().kind(), ErrorKind::TimedOut);
}

#[test]
fn config_identity_budget_never_confirms_old_responses_disconnect_or_oversized_reply() {
    let clock = FakeClock::default();
    let sent = RefCell::new(Vec::new());
    for (incoming, kind) in [
        (reply(&super::super::Response::ok()), ErrorKind::Other),
        (Vec::new(), ErrorKind::UnexpectedEof),
        (
            ((REPLY_LIMIT + 1) as u32).to_le_bytes().to_vec(),
            ErrorKind::InvalidData,
        ),
    ] {
        let stream = Mock::new(&clock, &sent, incoming);
        assert_eq!(
            exchange(&clock, Duration::from_millis(9), || Ok(stream), request())
                .unwrap_err()
                .kind(),
            kind,
        );
    }
    let mut silent = Mock::new(&clock, &sent, Vec::new());
    silent.silent = true;
    let start = clock.now();
    let timeout = Duration::from_millis(5);
    assert_eq!(
        exchange(&clock, timeout, || Ok(silent), request())
            .unwrap_err()
            .kind(),
        ErrorKind::TimedOut,
    );
    assert_eq!(clock.now().duration_since(start), timeout);
}

#[cfg(windows)]
mod native {
    use super::*;
    use crate::config::random_id;
    use interprocess::local_socket::prelude::*;
    use std::{fs, path::PathBuf, thread};

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("vk-probe-{}", random_id().unwrap()));
            fs::create_dir(&dir).unwrap();
            fs::write(
                dir.join("ordinary.toml"),
                crate::config::Config::default().to_toml().unwrap(),
            )
            .unwrap();
            Self(dir)
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    #[test]
    fn config_identity_budget_windows_matches_on_local_fixture_and_discards_late_peer() {
        for late in [false, true] {
            let fixture = Fixture::new();
            let config = fixture.0.join("ordinary.toml");
            let (server, listener) = Endpoint::server(&config).unwrap();
            let client = Endpoint::client(&config).unwrap();
            let expected = client.config_identity(&random_id().unwrap()).unwrap();
            let worker = thread::spawn(move || {
                let end = Instant::now() + Duration::from_secs(3);
                let mut stream = loop {
                    match listener.accept() {
                        Ok(stream) => break stream,
                        Err(e) if e.kind() == ErrorKind::WouldBlock && Instant::now() < end => {
                            thread::sleep(Duration::from_millis(2));
                        }
                        Err(e) => panic!("accepting fixture pipe: {e}"),
                    }
                };
                let Request::CheckConfigIdentity { expected: received } =
                    server.request(&mut stream).unwrap()
                else {
                    panic!("only the authenticated read-only probe may be sent");
                };
                assert_eq!(received, expected);
                if late {
                    thread::sleep(Duration::from_millis(800));
                    // The reply can lose to a now-closed client handle.
                    let _ = server.reply_config_identity(&mut stream, Some(expected), received);
                } else {
                    server
                        .reply_config_identity(&mut stream, Some(expected), received)
                        .unwrap();
                }
            });
            let timeout = if late {
                Duration::from_millis(500)
            } else {
                Duration::from_secs(3)
            };
            let outcome = client.confirm_config_identity_with_timeout(expected, timeout);
            worker.join().unwrap();
            if late {
                assert_eq!(outcome.unwrap_err().kind(), ErrorKind::TimedOut);
            } else {
                assert!(outcome.unwrap());
            }
        }
    }

    #[test]
    fn config_identity_budget_windows_does_not_wait_for_a_held_listener_slot() {
        use windows_sys::Win32::Foundation::ERROR_PIPE_BUSY;
        let fixture = Fixture::new();
        let config = fixture.0.join("ordinary.toml");
        let (server, listener) = Endpoint::server(&config).unwrap();
        // Before accept, the already-connected fixture holder owns the only
        // pending instance. The probe must not wait for an accept or spawn work.
        let holder = open_now(&server.name()).unwrap();
        let expected = server.config_identity(&random_id().unwrap()).unwrap();
        let error = server
            .confirm_config_identity_with_timeout(expected, Duration::from_secs(2))
            .unwrap_err();
        assert_eq!(error.raw_os_error(), Some(ERROR_PIPE_BUSY as i32));
        drop((holder, listener));
    }
}
