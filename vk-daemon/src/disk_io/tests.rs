use super::*;
use std::{cell::RefCell, rc::Rc};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Call {
    Open,
    Add(u32, Direction),
    Collect(u32),
    Format(u32, Direction),
    Close(u32),
}

struct FakeState {
    enabled: bool,
    register: [bool; 2],
    collect_ok: bool,
    values: [Option<f64>; 2],
    attempts: Vec<Call>,
    next_handle: u32,
    live_handle: Option<u32>,
}

impl Default for FakeState {
    fn default() -> Self {
        Self {
            enabled: true,
            register: [true; 2],
            collect_ok: true,
            values: [Some(10.), Some(20.)],
            attempts: Vec::new(),
            next_handle: 1,
            live_handle: None,
        }
    }
}

#[derive(Clone, Default)]
struct FakePdh(Rc<RefCell<FakeState>>);

impl Direction {
    fn index(self) -> usize {
        match self {
            Self::Read => 0,
            Self::Write => 1,
        }
    }
}

impl PdhApi for FakePdh {
    type Query = u32;
    type Counter = (u32, Direction);

    fn open(&self) -> Option<Self::Query> {
        let mut fake = self.0.borrow_mut();
        fake.attempts.push(Call::Open);
        assert!(fake.live_handle.is_none());
        if !fake.enabled {
            return None;
        }
        let handle = fake.next_handle;
        fake.next_handle += 1;
        fake.live_handle = Some(handle);
        Some(handle)
    }

    fn add(&self, query: Self::Query, direction: Direction) -> Option<Self::Counter> {
        let mut fake = self.0.borrow_mut();
        assert_eq!(fake.live_handle, Some(query));
        fake.attempts.push(Call::Add(query, direction));
        fake.register[direction.index()].then_some((query, direction))
    }

    fn collect(&self, query: Self::Query) -> bool {
        let mut fake = self.0.borrow_mut();
        assert_eq!(fake.live_handle, Some(query));
        fake.attempts.push(Call::Collect(query));
        fake.collect_ok
    }

    fn formatted(&self, (query, direction): Self::Counter) -> Option<f64> {
        let mut fake = self.0.borrow_mut();
        assert_eq!(fake.live_handle, Some(query));
        fake.attempts.push(Call::Format(query, direction));
        fake.values[direction.index()]
    }

    fn close(&self, query: Self::Query) {
        let mut fake = self.0.borrow_mut();
        assert_eq!(fake.live_handle.take(), Some(query));
        fake.attempts.push(Call::Close(query));
    }
}

const GAP: Duration = Duration::from_secs(15);

fn rates(read: Option<f64>, write: Option<f64>) -> DiskIoRates {
    DiskIoRates {
        read_bytes_per_second: read,
        write_bytes_per_second: write,
    }
}

#[test]
fn fixed_english_paths_are_local_and_do_not_enumerate_disks() {
    assert_eq!(
        Direction::Read.counter_path(),
        r"\PhysicalDisk(_Total)\Disk Read Bytes/sec"
    );
    assert_eq!(
        Direction::Write.counter_path(),
        r"\PhysicalDisk(_Total)\Disk Write Bytes/sec"
    );
}

#[test]
fn requires_two_collections_and_distinguishes_zero_from_unavailable() {
    let pdh = FakePdh::default();
    let mut sampler = Sampler::new(pdh.clone(), GAP);
    assert!(pdh.0.borrow().attempts.is_empty());
    let now = Instant::now();
    assert_eq!(sampler.sample_at(now), rates(None, None));
    assert_eq!(
        pdh.0.borrow().attempts,
        [
            Call::Open,
            Call::Add(1, Direction::Read),
            Call::Add(1, Direction::Write),
            Call::Collect(1)
        ]
    );
    pdh.0.borrow_mut().values = [Some(0.), None];
    assert_eq!(
        sampler.sample_at(now + Duration::from_secs(1)),
        rates(Some(0.), None)
    );
    pdh.0.borrow_mut().values = [None, Some(12_345.6)];
    assert_eq!(
        sampler.sample_at(now + Duration::from_secs(2)),
        rates(None, Some(12_345.6))
    );
    let last = pdh.0.borrow().attempts.len();
    assert_eq!(
        pdh.0.borrow().attempts[last - 3..],
        [
            Call::Collect(1),
            Call::Format(1, Direction::Read),
            Call::Format(1, Direction::Write)
        ]
    );
}

#[test]
fn the_first_sample_after_gap_rebuilds_without_formatting_old_data() {
    let pdh = FakePdh::default();
    let mut sampler = Sampler::new(pdh.clone(), GAP);
    let start = Instant::now();
    assert_eq!(sampler.sample_at(start), rates(None, None));
    let last = start + GAP - Duration::from_millis(1);
    assert_eq!(sampler.sample_at(last), rates(Some(10.), Some(20.)));

    // The boundary is exclusive: at the configured stale horizon rebuild and prime.
    let previous_calls = pdh.0.borrow().attempts.len();
    pdh.0.borrow_mut().values = [Some(1111.), Some(2222.)];
    let resumed = last + GAP;
    assert_eq!(sampler.sample_at(resumed), rates(None, None));
    assert_eq!(
        pdh.0.borrow().attempts[previous_calls..],
        [
            Call::Close(1),
            Call::Open,
            Call::Add(2, Direction::Read),
            Call::Add(2, Direction::Write),
            Call::Collect(2)
        ]
    );
    pdh.0.borrow_mut().values = [Some(100.), Some(200.)];
    assert_eq!(
        sampler.sample_at(resumed + Duration::from_secs(1)),
        rates(Some(100.), Some(200.))
    );
}

#[test]
fn repeated_or_earlier_caller_time_does_not_advance_or_publish_a_sample() {
    let pdh = FakePdh::default();
    let mut sampler = Sampler::new(pdh.clone(), GAP);
    let now = Instant::now();
    let at = now + Duration::from_secs(1);
    assert_eq!(sampler.sample_at(at), rates(None, None));
    let n = pdh.0.borrow().attempts.len();
    assert_eq!(sampler.sample_at(at), rates(None, None));
    assert_eq!(sampler.sample_at(now), rates(None, None));
    assert_eq!(pdh.0.borrow().attempts.len(), n);
    assert_eq!(
        sampler.sample_at(at + Duration::from_secs(1)),
        rates(Some(10.), Some(20.))
    );
}

#[test]
fn failed_collection_releases_the_query_against_stale_rates_and_reprimes() {
    let pdh = FakePdh::default();
    let mut sampler = Sampler::new(pdh.clone(), GAP);
    let now = Instant::now();
    assert_eq!(sampler.sample_at(now), rates(None, None));
    pdh.0.borrow_mut().collect_ok = false;
    assert_eq!(
        sampler.sample_at(now + Duration::from_secs(1)),
        rates(None, None)
    );
    assert!(pdh.0.borrow().live_handle.is_none());
    assert_eq!(pdh.0.borrow().attempts.last(), Some(&Call::Close(1)));
    pdh.0.borrow_mut().collect_ok = true;
    assert_eq!(
        sampler.sample_at(now + Duration::from_secs(2)),
        rates(None, None)
    );
    assert_eq!(
        sampler.sample_at(now + Duration::from_secs(3)),
        rates(Some(10.), Some(20.))
    );
    drop(sampler);
    let closed: Vec<_> = pdh
        .0
        .borrow()
        .attempts
        .iter()
        .filter_map(|call| match call {
            Call::Close(handle) => Some(*handle),
            _ => None,
        })
        .collect();
    assert_eq!(closed, [1, 2]);
}

#[test]
fn partial_registration_does_not_hide_the_working_counter_and_owns_one_close() {
    for (register, expected, direction) in [
        ([true, false], rates(Some(10.), None), Direction::Read),
        ([false, true], rates(None, Some(20.)), Direction::Write),
    ] {
        let pdh = FakePdh::default();
        pdh.0.borrow_mut().register = register;
        let mut sampler = Sampler::new(pdh.clone(), GAP);
        let now = Instant::now();
        assert_eq!(sampler.sample_at(now), rates(None, None));
        assert_eq!(sampler.sample_at(now + Duration::from_secs(1)), expected);
        drop(sampler);
        assert_eq!(
            pdh.0.borrow().attempts,
            [
                Call::Open,
                Call::Add(1, Direction::Read),
                Call::Add(1, Direction::Write),
                Call::Collect(1),
                Call::Collect(1),
                Call::Format(1, direction),
                Call::Close(1),
            ]
        );
    }
}

#[test]
fn a_missing_direction_retries_without_interrupting_the_other_and_primes_independently() {
    for (missing, working, partial) in [
        (Direction::Read, Direction::Write, rates(None, Some(20.))),
        (Direction::Write, Direction::Read, rates(Some(10.), None)),
    ] {
        let pdh = FakePdh::default();
        pdh.0.borrow_mut().register[missing.index()] = false;
        let mut sampler = Sampler::new(pdh.clone(), GAP);
        let start = Instant::now();
        let retry = start + MISSING_COUNTER_RETRY_INTERVAL;
        let recovered = retry + MISSING_COUNTER_RETRY_INTERVAL;

        assert_eq!(sampler.sample_at(start), rates(None, None));
        assert_eq!(sampler.sample_at(start + MIN_SAMPLE_INTERVAL), partial);
        assert_eq!(sampler.sample_at(retry), partial); // Registration still fails here.
        pdh.0.borrow_mut().register[missing.index()] = true;
        assert_eq!(sampler.sample_at(retry + MIN_SAMPLE_INTERVAL), partial);

        let before = pdh.0.borrow().attempts.len();
        assert_eq!(sampler.sample_at(recovered), partial); // New counter is only priming.
        assert_eq!(
            pdh.0.borrow().attempts[before..],
            [
                Call::Add(1, missing),
                Call::Collect(1),
                Call::Format(1, working)
            ],
        );
        assert_eq!(
            sampler.sample_at(recovered + MIN_SAMPLE_INTERVAL),
            rates(Some(10.), Some(20.)),
        );
        drop(sampler);
        let state = pdh.0.borrow();
        assert_eq!(
            state
                .attempts
                .iter()
                .filter(|call| **call == Call::Add(1, missing))
                .count(),
            3,
        );
        assert_eq!(
            state
                .attempts
                .iter()
                .filter(|call| **call == Call::Add(1, working))
                .count(),
            1,
        );
        assert_eq!(
            state
                .attempts
                .iter()
                .filter(|call| **call == Call::Open)
                .count(),
            1
        );
        assert_eq!(
            state
                .attempts
                .iter()
                .filter(|call| matches!(call, Call::Close(_)))
                .count(),
            1
        );
    }
}

#[test]
fn failed_query_setup_drops_the_opened_handle_exactly_once() {
    let pdh = FakePdh::default();
    let start = Instant::now();
    pdh.0.borrow_mut().enabled = false;
    let mut sampler = Sampler::new(pdh.clone(), GAP);
    assert_eq!(sampler.sample_at(start), rates(None, None));
    assert_eq!(pdh.0.borrow().attempts, [Call::Open]);
    pdh.0.borrow_mut().enabled = true;
    pdh.0.borrow_mut().register = [false; 2];
    assert_eq!(
        sampler.sample_at(start + Duration::from_secs(1)),
        rates(None, None)
    );
    drop(sampler);
    assert_eq!(
        pdh.0.borrow().attempts,
        [
            Call::Open,
            Call::Open,
            Call::Add(1, Direction::Read),
            Call::Add(1, Direction::Write),
            Call::Close(1)
        ]
    );
    assert!(pdh.0.borrow().live_handle.is_none());
}

#[test]
fn rejects_negative_nonfinite_and_integer_overflow_values_independently() {
    let limit = u64::MAX as f64;
    let last_representable = f64::from_bits(limit.to_bits() - 1);
    assert_eq!(
        valid_bytes_per_second(last_representable),
        Some(last_representable)
    );
    let pdh = FakePdh::default();
    let mut sampler = Sampler::new(pdh.clone(), GAP);
    let now = Instant::now();
    assert_eq!(sampler.sample_at(now), rates(None, None));
    for (i, value) in [
        -0.1,
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        limit,
        f64::MAX,
    ]
    .into_iter()
    .enumerate()
    {
        pdh.0.borrow_mut().values = [Some(value), Some(0.)];
        assert_eq!(
            sampler.sample_at(now + Duration::from_secs((i + 1) as u64)),
            rates(None, Some(0.))
        );
    }
}

#[test]
fn formatting_requires_call_success_valid_cstatus_and_the_documented_rate_type() {
    const PDH_NO_DATA: u32 = 0x8000_07D5;
    const PDH_CSTATUS_NO_INSTANCE: u32 = 0x8000_07D1;
    const PERF_COUNTER_RAWCOUNT: u32 = 0x0001_0000;
    for status in [0, 1] {
        assert!(valid_format(0, status, PERF_COUNTER_BULK_COUNT));
    }
    assert!(!valid_format(PDH_NO_DATA, 0, PERF_COUNTER_BULK_COUNT));
    assert!(!valid_format(
        0,
        PDH_CSTATUS_NO_INSTANCE,
        PERF_COUNTER_BULK_COUNT
    ));
    assert!(!valid_format(0, 0, PERF_COUNTER_RAWCOUNT));
}

#[cfg(windows)]
#[test]
fn native_abi_links_without_reading_the_machine() {
    // Keep a native entry point in the Windows test linker input without calling it.
    std::hint::black_box(
        DiskIoSampler::sample_at as fn(&mut DiskIoSampler, Instant) -> DiskIoRates,
    );
}

#[test]
fn short_calls_do_not_collect_or_postpone_the_next_one_second_boundary() {
    let pdh = FakePdh::default();
    let mut sampler = Sampler::new(pdh.clone(), GAP);
    let start = Instant::now();
    assert_eq!(sampler.sample_at(start), rates(None, None));
    let initial_calls = pdh.0.borrow().attempts.len();
    for millis in [400, 999] {
        assert_eq!(
            sampler.sample_at(start + Duration::from_millis(millis)),
            rates(None, None)
        );
    }
    assert_eq!(pdh.0.borrow().attempts.len(), initial_calls);
    assert_eq!(
        sampler.sample_at(start + Duration::from_secs(1)),
        rates(Some(10.), Some(20.))
    );
    let fresh_calls = pdh.0.borrow().attempts.len();
    assert_eq!(
        sampler.sample_at(start + Duration::from_millis(1500)),
        rates(None, None),
        "a suppressed collection must not publish a new or cached rate"
    );
    assert_eq!(pdh.0.borrow().attempts.len(), fresh_calls);
    assert_eq!(
        sampler.sample_at(start + Duration::from_secs(2)),
        rates(Some(10.), Some(20.))
    );
}

#[test]
fn time_watermark_outlives_failed_collection_and_both_setup_failure_paths() {
    for fail in [Call::Open, Call::Add(1, Direction::Read), Call::Collect(1)] {
        let pdh = FakePdh::default();
        let mut sampler = Sampler::new(pdh.clone(), GAP);
        let start = Instant::now();
        let t = |s| start + Duration::from_secs(s);
        assert_eq!(sampler.sample_at(t(20)), rates(None, None));
        assert_eq!(sampler.sample_at(t(21)), rates(Some(10.), Some(20.)));
        {
            let mut fake = pdh.0.borrow_mut();
            match fail {
                Call::Open => fake.enabled = false,
                Call::Add(..) => fake.register = [false; 2],
                Call::Collect(..) => fake.collect_ok = false,
                _ => unreachable!(),
            }
        }
        // Opening or adding only happens on a new query, after the gap.
        let failed_at = if matches!(fail, Call::Collect(..)) {
            t(22)
        } else {
            t(36)
        };
        assert_eq!(sampler.sample_at(failed_at), rates(None, None));
        assert!(pdh.0.borrow().live_handle.is_none());
        let failed_calls = pdh.0.borrow().attempts.len();
        {
            let mut fake = pdh.0.borrow_mut();
            fake.enabled = true;
            fake.register = [true; 2];
            fake.collect_ok = true;
        }
        for replay in [
            t(7),
            t(8),
            t(20),
            t(21),
            failed_at,
            failed_at + Duration::from_millis(999),
        ] {
            assert_eq!(sampler.sample_at(replay), rates(None, None), "{fail:?}");
        }
        assert_eq!(pdh.0.borrow().attempts.len(), failed_calls, "{fail:?}");
        assert_eq!(
            sampler.sample_at(failed_at + Duration::from_secs(1)),
            rates(None, None),
            "{fail:?}: recovery still requires a new baseline"
        );
        assert_eq!(
            sampler.sample_at(failed_at + Duration::from_secs(2)),
            rates(Some(10.), Some(20.)),
            "{fail:?}: only fresh, properly spaced collections can publish"
        );
    }
}

#[test]
fn small_positive_rates_do_not_become_a_false_zero() {
    let pdh = FakePdh::default();
    let mut sampler = Sampler::new(pdh.clone(), GAP);
    let start = Instant::now();
    assert_eq!(sampler.sample_at(start), rates(None, None));
    pdh.0.borrow_mut().values = [Some(0.125), Some(-0.0)];
    let reading = sampler.sample_at(start + Duration::from_secs(1));
    assert_eq!(reading, rates(Some(0.125), Some(0.)));
    assert_eq!(
        reading.write_bytes_per_second.unwrap().to_bits(),
        0.0_f64.to_bits()
    );
}
