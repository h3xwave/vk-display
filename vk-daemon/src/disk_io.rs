//! Local Windows physical-disk throughput for the daemon sensor worker.
//!
//! Counter definitions: [PhysicalDisk](https://learn.microsoft.com/en-us/previous-versions/aa394308(v=vs.85)).
//! Sampling cadence: [Collecting Performance Data](https://learn.microsoft.com/en-us/windows/win32/perfctrs/collecting-performance-data).
//! Formatting contract: [PdhGetFormattedCounterValue](https://learn.microsoft.com/en-us/windows/win32/api/pdh/nf-pdh-pdhgetformattedcountervalue).
use std::time::{Duration, Instant};

/// Aggregate physical-disk throughput in bytes per second, including fractions.
/// Missing samples are independent of one another and distinct from a true zero.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DiskIoRates {
    pub read_bytes_per_second: Option<f64>,
    pub write_bytes_per_second: Option<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Direction {
    Read,
    Write,
}

impl Direction {
    fn counter_path(self) -> &'static str {
        // No machine prefix: PDH resolves these paths on the local computer.
        match self {
            Self::Read => r"\PhysicalDisk(_Total)\Disk Read Bytes/sec",
            Self::Write => r"\PhysicalDisk(_Total)\Disk Write Bytes/sec",
        }
    }
}

trait PdhApi: Clone {
    type Query: Copy;
    type Counter: Copy;

    fn open(&self) -> Option<Self::Query>;
    fn add(&self, query: Self::Query, direction: Direction) -> Option<Self::Counter>;
    fn collect(&self, query: Self::Query) -> bool;
    fn formatted(&self, counter: Self::Counter) -> Option<f64>;
    fn close(&self, query: Self::Query);
}

struct Counter<H> {
    handle: H,
    primed: bool,
}
impl<H> Counter<H> {
    fn new(handle: H) -> Self {
        Self {
            handle,
            primed: false,
        }
    }
}

const MISSING_COUNTER_RETRY_INTERVAL: Duration = Duration::from_secs(5);

struct Query<P: PdhApi> {
    pdh: P,
    handle: P::Query,
    read: Option<Counter<P::Counter>>,
    write: Option<Counter<P::Counter>>,
    retry_missing_at: Instant,
}

impl<P: PdhApi> Query<P> {
    fn open(pdh: P, now: Instant) -> Option<Self> {
        let handle = pdh.open()?;
        let mut query = Self {
            pdh,
            handle,
            read: None,
            write: None,
            retry_missing_at: now,
        };
        query.register_missing(now);
        (query.read.is_some() || query.write.is_some()).then_some(query)
    }

    fn register_missing(&mut self, now: Instant) {
        if now < self.retry_missing_at || (self.read.is_some() && self.write.is_some()) {
            return;
        }
        // An unavailable direction must not restart a healthy counter or lose its baseline.
        if self.read.is_none() {
            self.read = self.pdh.add(self.handle, Direction::Read).map(Counter::new);
        }
        if self.write.is_none() {
            self.write = self
                .pdh
                .add(self.handle, Direction::Write)
                .map(Counter::new);
        }
        self.retry_missing_at = now + MISSING_COUNTER_RETRY_INTERVAL;
    }
}

impl<P: PdhApi> Drop for Query<P> {
    fn drop(&mut self) {
        // PdhCloseQuery owns and releases every counter associated with this query.
        self.pdh.close(self.handle);
    }
}

// Microsoft calls for at least one second between collections for PDH rate counters.
const MIN_SAMPLE_INTERVAL: Duration = Duration::from_secs(1);

struct Sampler<P: PdhApi> {
    pdh: P,
    max_gap: Duration,
    last_attempt: Option<Instant>,
    query: Option<Query<P>>,
}

impl<P: PdhApi> Sampler<P> {
    fn new(pdh: P, max_gap: Duration) -> Self {
        Self {
            pdh,
            max_gap,
            last_attempt: None,
            query: None,
        }
    }

    fn sample_at(&mut self, now: Instant) -> DiskIoRates {
        if let Some(last) = self.last_attempt {
            let Some(gap) = now.checked_duration_since(last) else {
                return DiskIoRates::default();
            };
            if gap < MIN_SAMPLE_INTERVAL {
                return DiskIoRates::default();
            }
            if gap >= self.max_gap {
                // Discard PDH's previous raw values after a sampling gap.
                self.query = None;
            }
        }
        // The caller-time watermark survives any query initialization/collection failure.
        // Early calls above don't move it and can never postpone a real collection.
        self.last_attempt = Some(now);
        if self.query.is_none() {
            self.query = Query::open(self.pdh.clone(), now);
        }
        let Some(query) = &mut self.query else {
            return DiskIoRates::default();
        };
        query.register_missing(now);
        if !query.pdh.collect(query.handle) {
            self.query = None;
            return DiskIoRates::default();
        }
        let pdh = &query.pdh;
        let rate = |counter: &mut Option<Counter<P::Counter>>| {
            let counter = counter.as_mut()?;
            // Two collections are needed after a counter joins, even in a live query.
            if !counter.primed {
                counter.primed = true;
                return None;
            }
            pdh.formatted(counter.handle)
                .and_then(valid_bytes_per_second)
        };
        DiskIoRates {
            read_bytes_per_second: rate(&mut query.read),
            write_bytes_per_second: rate(&mut query.write),
        }
    }
}

fn valid_bytes_per_second(value: f64) -> Option<f64> {
    // The upper bound is 2^64 (u64::MAX rounded up as f64), not inclusive.
    // Retain fractional rates and only normalize the sign bit of a reported zero.
    (0.0..(u64::MAX as f64))
        .contains(&value)
        .then_some(value.abs())
}

// winperf.h's 64-bit delta rate counter. Both PhysicalDisk paths use this type.
const PERF_COUNTER_BULK_COUNT: u32 = 0x1041_0500;

fn valid_format(result: u32, status: u32, kind: u32) -> bool {
    // ERROR_SUCCESS for the call, then PDH_CSTATUS_VALID_DATA or NEW_DATA for the value.
    result == 0 && matches!(status, 0 | 1) && kind == PERF_COUNTER_BULK_COUNT
}

#[cfg(windows)]
mod windows {
    use super::*;
    use std::ptr;
    use windows_sys::Win32::System::Performance::{
        PDH_FMT_COUNTERVALUE, PDH_FMT_DOUBLE, PDH_HCOUNTER, PDH_HQUERY, PdhAddEnglishCounterW,
        PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterValue, PdhOpenQueryW,
    };

    // pdh.h flags not included in windows-sys 0.61's generated bindings.
    const PDH_FMT_NOSCALE: u32 = 0x1000;
    const PDH_FMT_NOCAP100: u32 = 0x8000;

    #[derive(Clone, Copy)]
    struct NativePdh;

    impl PdhApi for NativePdh {
        type Query = PDH_HQUERY;
        type Counter = PDH_HCOUNTER;

        fn open(&self) -> Option<Self::Query> {
            let mut handle = ptr::null_mut();
            // SAFETY: A null data source opens real-time data; handle is writable.
            let status = unsafe { PdhOpenQueryW(ptr::null(), 0, &mut handle) };
            (status == 0 && !handle.is_null()).then_some(handle)
        }

        fn add(&self, query: Self::Query, direction: Direction) -> Option<Self::Counter> {
            let path: Vec<u16> = direction.counter_path().encode_utf16().chain([0]).collect();
            let mut handle = ptr::null_mut();
            // SAFETY: query is live, path is NUL-terminated UTF-16, and handle is writable.
            let status = unsafe { PdhAddEnglishCounterW(query, path.as_ptr(), 0, &mut handle) };
            (status == 0 && !handle.is_null()).then_some(handle)
        }

        fn collect(&self, query: Self::Query) -> bool {
            // SAFETY: query is kept alive by its unique owning Query.
            unsafe { PdhCollectQueryData(query) == 0 }
        }

        fn formatted(&self, counter: Self::Counter) -> Option<f64> {
            let mut value = PDH_FMT_COUNTERVALUE::default();
            let mut kind = 0;
            // SAFETY: counter is associated with the live query; both outputs are writable.
            let result = unsafe {
                PdhGetFormattedCounterValue(
                    counter,
                    PDH_FMT_DOUBLE | PDH_FMT_NOSCALE | PDH_FMT_NOCAP100,
                    &mut kind,
                    &mut value,
                )
            };
            if !valid_format(result, value.CStatus, kind) {
                return None;
            }
            // SAFETY: successful PDH_FMT_DOUBLE wrote the doubleValue union member.
            Some(unsafe { value.Anonymous.doubleValue })
        }

        fn close(&self, query: Self::Query) {
            // SAFETY: this is the one close for the handle returned by PdhOpenQueryW.
            unsafe { PdhCloseQuery(query) };
        }
    }

    /// A caller-driven, local-only Windows PDH sampler for the physical-disk totals.
    pub struct DiskIoSampler(Sampler<NativePdh>);

    impl DiskIoSampler {
        /// Use the caller's stale horizon as the exclusive maximum sample gap.
        /// It must exceed the one-second minimum interval for rates to be produced.
        /// This is lazy: constructing it neither opens the query nor reads statistics.
        pub fn new(max_gap: Duration) -> Self {
            Self(Sampler::new(NativePdh, max_gap))
        }

        pub fn set_max_gap(&mut self, max_gap: Duration) {
            self.0.max_gap = max_gap;
        }

        /// Return fresh rates only. Calls less than one second after the last real
        /// attempt, or earlier than it, do not collect and return two missing rates.
        pub fn sample_at(&mut self, now: Instant) -> DiskIoRates {
            self.0.sample_at(now)
        }
    }
}

#[cfg(windows)]
pub use windows::DiskIoSampler;

#[cfg(test)]
mod tests;
