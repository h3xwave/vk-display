use crate::protocol::{FLASH, KEEP, POWER, Report, SCAN, SETUP, TIMING, ramp};
use crate::{BULK_EP, CHUNK, FOOTER, FRAME_BYTES, HEADER, PIXEL_BYTES};
use std::io::{self, ErrorKind};

/// Intentionally has no reset, detach, driver-install, or recovery command.
pub trait Transport {
    fn hid_set(&mut self, payload: Report) -> io::Result<()>;
    fn hid_get(&mut self) -> io::Result<Report>;
    fn bulk_out(&mut self, endpoint: u8, payload: &[u8]) -> io::Result<usize>;
}

pub struct Panel<T> {
    transport: T,
    lit: bool,
    usable: bool,
}

impl<T: Transport> Panel<T> {
    pub fn connect(mut transport: T) -> io::Result<Self> {
        // Identify the actual panel before sending any configuration commands.
        let id = identify(&mut transport)?;
        for report in POWER {
            transfer(&mut transport, report)?;
        }
        if identify(&mut transport)? != id {
            return Err(mismatch());
        }
        for report in SETUP.into_iter().chain(ramp()) {
            transfer(&mut transport, report)?;
        }
        if identify(&mut transport)? != id {
            return Err(mismatch());
        }
        for report in [KEEP].into_iter().chain(TIMING) {
            transfer(&mut transport, report)?;
        }
        Ok(Self {
            transport,
            lit: false,
            usable: true,
        })
    }

    pub fn frame(&mut self, frame: &[u8]) -> io::Result<()> {
        if !self.usable {
            return Err(io::Error::new(
                ErrorKind::NotConnected,
                "drop panel and wait before reconnect",
            ));
        }
        if frame.len() != FRAME_BYTES || frame[..8] != HEADER || frame[8 + PIXEL_BYTES..] != FOOTER
        {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "invalid VK03 frame",
            ));
        }
        self.usable = false; // Error/short write poisons the stream; never resume partial bytes.
        for part in frame.chunks(CHUNK).chain(std::iter::once(&[][..])) {
            if self.transport.bulk_out(BULK_EP, part)? != part.len() {
                return Err(io::Error::new(ErrorKind::WriteZero, "short bulk write"));
            }
        }
        if !self.lit {
            for report in SCAN {
                transfer(&mut self.transport, report)?;
            }
            self.lit = true;
        }
        self.usable = true;
        Ok(())
    }

    pub fn keepalive(&mut self) -> io::Result<()> {
        if !self.lit || !self.usable {
            return Err(io::Error::new(
                ErrorKind::NotConnected,
                "panel not streaming",
            ));
        }
        self.usable = false;
        transfer(&mut self.transport, KEEP)?;
        self.usable = true;
        Ok(())
    }
}

fn transfer(t: &mut impl Transport, report: Report) -> io::Result<Option<Report>> {
    t.hid_set(report)?;
    if matches!(report[0], 0xb5 | 0xf5) {
        Ok(Some(t.hid_get()?))
    } else {
        Ok(None)
    }
}

fn mismatch() -> io::Error {
    io::Error::new(
        ErrorKind::Unsupported,
        "unsupported or changing panel identity: VK03 MCVKC03 0360*0960 required",
    )
}

fn identify(t: &mut impl Transport) -> io::Result<[u8; 29]> {
    let mut id = [0u8; 29];
    for (i, r) in FLASH.into_iter().enumerate() {
        let raw = transfer(t, r)?.ok_or_else(mismatch)?;
        if i == 0 {
            if raw[..3] != [0x5a, 0xa5, 0x1a] {
                return Err(mismatch());
            }
            id[..5].copy_from_slice(&raw[3..]);
        } else {
            let off = 5 + (i - 1) * 8;
            id[off..off + 8].copy_from_slice(&raw);
        }
    }
    let len = id
        .iter()
        .position(|x| matches!(x, 0 | 255))
        .unwrap_or(id.len());
    if !id[..len].starts_with(b"MCVKC030360*0960") {
        return Err(mismatch());
    }
    id[len..].fill(0);
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{RGBA_BYTES, Rotation, encode};
    use std::{cell::RefCell, rc::Rc};
    #[derive(Debug, Eq, PartialEq)]
    enum Event {
        Set(Report),
        Get,
        Bulk(u8, usize),
    }
    #[derive(Default)]
    struct State {
        events: Vec<Event>,
        wrong: bool,
        short_on: Option<usize>,
        last: Report,
    }
    #[derive(Clone, Default)]
    struct Mock(Rc<RefCell<State>>);
    impl Transport for Mock {
        fn hid_set(&mut self, p: Report) -> io::Result<()> {
            let mut s = self.0.borrow_mut();
            s.events.push(Event::Set(p));
            s.last = p;
            Ok(())
        }
        fn hid_get(&mut self) -> io::Result<Report> {
            let mut s = self.0.borrow_mut();
            s.events.push(Event::Get);
            Ok(match s.last {
                [0xf5, 0, 0x1f, 0xe0, ..] => [0x5a, 0xa5, 0x1a, b'M', b'C', b'V', b'K', b'C'],
                [0xf5, 0, 0x1f, 0xe8, ..] if s.wrong => *b"030320*0",
                [0xf5, 0, 0x1f, 0xe8, ..] => *b"030360*0",
                [0xf5, 0, 0x1f, 0xf0, ..] => *b"960S1234",
                [0xf5, 0, 0x1f, 0xf8, ..] => *b"5678\0\0\0\0",
                _ => [0; 8],
            })
        }
        fn bulk_out(&mut self, ep: u8, p: &[u8]) -> io::Result<usize> {
            let mut s = self.0.borrow_mut();
            s.events.push(Event::Bulk(ep, p.len()));
            if s.short_on == Some(p.len()) && !p.is_empty() {
                Ok(p.len() - 1)
            } else {
                Ok(p.len())
            }
        }
    }
    fn black() -> Vec<u8> {
        let mut out = vec![0; FRAME_BYTES];
        encode(&vec![0; RGBA_BYTES], &mut out, Rotation::Cw90).unwrap();
        out
    }
    #[test]
    fn timeline_and_chunk_boundary() {
        let m = Mock::default();
        let mut p = Panel::connect(m.clone()).unwrap();
        let n = {
            let s = m.0.borrow();
            let set = s
                .events
                .iter()
                .filter_map(|e| {
                    if let Event::Set(r) = e {
                        Some(*r)
                    } else {
                        None
                    }
                })
                .collect::<Vec<_>>();
            assert_eq!(set.len(), FLASH.len() + crate::protocol::COLD_SET_COUNT);
            let (preflight, cold) = set.split_at(FLASH.len());
            let expected: Vec<_> = POWER
                .into_iter()
                .chain(FLASH)
                .chain(SETUP)
                .chain(ramp())
                .chain(FLASH)
                .chain([KEEP])
                .chain(TIMING)
                .collect();
            assert_eq!(preflight, FLASH);
            assert_eq!(cold, expected.as_slice());
            assert!(
                s.events
                    .windows(2)
                    .any(|w| w == [Event::Set([0xb5, 0xc0, 0x7c, 0, 0, 0, 0, 0]), Event::Get])
            );
            assert!(
                s.events
                    .contains(&Event::Set([0xa6, 2, 0xa0, 0, 1, 0x68, 3, 0xc0]))
            );
            s.events.len()
        };
        let b = black();
        p.frame(&b).unwrap();
        p.keepalive().unwrap();
        let s = m.0.borrow();
        assert!(
            s.events[n..n + 10]
                .iter()
                .all(|e| *e == Event::Bulk(4, 65_536))
        );
        assert_eq!(
            &s.events[n + 10..],
            &[
                Event::Bulk(4, 35_856),
                Event::Bulk(4, 0),
                Event::Set([0xb5, 0xf5, 7, 0, 0, 0, 0, 0]),
                Event::Get,
                Event::Set([0xb6, 0xf5, 7, 0, 0, 0, 0, 0]),
                Event::Set([0xa6, 5, 1, 0, 0, 0, 0, 0]),
                Event::Set([0xb5, 0xc5, 0x55, 0, 0, 0, 0, 0]),
                Event::Get,
                Event::Set([0xb5, 0, 0x32, 0, 0, 0, 0, 0]),
                Event::Get
            ]
        );
    }
    #[test]
    fn refuses_other_model_before_mutating() {
        let m = Mock::default();
        m.0.borrow_mut().wrong = true;
        assert!(Panel::connect(m.clone()).is_err());
        assert!(
            m.0.borrow()
                .events
                .iter()
                .all(|e| matches!(e, Event::Set([0xf5, ..]) | Event::Get))
        );
    }
    #[test]
    fn short_write_does_not_retry_or_enable() {
        let m = Mock::default();
        let mut p = Panel::connect(m.clone()).unwrap();
        m.0.borrow_mut().short_on = Some(CHUNK);
        let b = black();
        assert_eq!(p.frame(&b).unwrap_err().kind(), ErrorKind::WriteZero);
        let n = m.0.borrow().events.len();
        assert_eq!(m.0.borrow().events[n - 1], Event::Bulk(4, CHUNK));
        assert_eq!(p.frame(&b).unwrap_err().kind(), ErrorKind::NotConnected);
        assert!(p.keepalive().is_err());
        assert_eq!(m.0.borrow().events.len(), n);
    }
    #[test]
    fn corrupt_frame_is_rejected_before_io() {
        let m = Mock::default();
        let mut p = Panel::connect(m.clone()).unwrap();
        let n = m.0.borrow().events.len();
        let mut f = black();
        f[FRAME_BYTES - 1] = 1;
        assert!(p.frame(&f).is_err());
        assert_eq!(n, m.0.borrow().events.len());
    }
}
