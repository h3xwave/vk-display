//! Observe only the operator-selected processes. A complete capture is not a
//! hardware acceptance result. Keep bounded state even on a seven-day run.

use crate::counters::{counters, logical_cpus};
use crate::observation::{Interrupt, has_extension, local_path, new_file, parse, utc_now};
use serde_json::{Map, Value, json};
use std::{
    collections::BTreeMap,
    io::{self, Write},
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const EXITED: &str = "process_exited_or_missing";
const UNAVAILABLE: &str = "counter_unavailable";
const SCOPE: &str = "User-selected roles; sampled Windows WS or Linux RSS. Shared pages can count twice. No app identity, workload, device, responsiveness or latency verification.";

#[derive(clap::Parser)]
#[command(
    name = "vk-evidence sample-soak",
    no_binary_name = true,
    about = "Observe existing processes only. A complete capture is not an acceptance result.",
    after_help = "Verify PIDs yourself. Read only the last summary: a missing summary, nonzero exit or status other than complete means incomplete data. Stops on process loss, >0.5 s lateness, >=1 s wall/awake divergence or Ctrl+C. Use a known local directory, not a mapped drive or link."
)]
struct Options {
    /// Existing daemon PID.
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
    daemon_pid: u32,
    /// Optional distinct Studio PID.
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
    studio_pid: Option<u32>,
    /// Requested run duration, 1..=604800 (seven days).
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=604800))]
    seconds: u32,
    /// Sample every 1..=60 seconds, no longer than the run.
    #[arg(long, default_value_t=1, value_parser = clap::value_parser!(u32).range(1..=60))]
    interval: u32,
    /// New local .jsonl file. Never append or overwrite.
    #[arg(long)]
    output: String,
}

impl Options {
    fn validate(&self) -> Result<(), String> {
        if !cfg!(any(windows, target_os = "linux")) {
            return Err("Windows or Linux required".into());
        }
        if self.studio_pid == Some(self.daemon_pid) {
            return Err("provide distinct positive process IDs in the 32-bit range".into());
        }
        if self.interval > self.seconds {
            return Err("sample interval cannot exceed run length".into());
        }
        if !has_extension(&self.output, "jsonl")
            || self.output.contains('\0')
            || (cfg!(windows) && !local_path(&self.output))
        {
            return Err(
                "choose a new .jsonl file; Windows UNC, device and stream paths are not allowed"
                    .into(),
            );
        }
        Ok(())
    }
}

fn category(e: io::Error) -> &'static str {
    match e.kind() {
        io::ErrorKind::NotFound => EXITED,
        io::ErrorKind::PermissionDenied => "access_denied",
        #[cfg(windows)]
        _ if e.raw_os_error() == Some(87) => EXITED,
        #[cfg(target_os = "linux")]
        _ if e.raw_os_error() == Some(libc::ESRCH) => EXITED,
        _ => UNAVAILABLE,
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::{
        Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT},
        System::{
            Threading::{
                GetProcessHandleCount, OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_SYNCHRONIZE,
                WaitForSingleObject,
            },
            WindowsProgramming::QueryUnbiasedInterruptTime,
        },
    };

    // Keep a reference to the original process rather than trusting a PID across reads.
    pub(super) struct Binding(OwnedHandle);
    impl Binding {
        pub(super) fn bind(pid: u32) -> Result<Self, &'static str> {
            // SAFETY: we request query/synchronize only and adopt the non-null handle once.
            let handle =
                unsafe { OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_QUERY_INFORMATION, 0, pid) };
            if handle.is_null() {
                return Err(category(io::Error::last_os_error()));
            }
            Ok(Self(unsafe { OwnedHandle::from_raw_handle(handle) }))
        }

        pub(super) fn check(&self) -> Result<Option<u32>, &'static str> {
            let handle = self.0.as_raw_handle();
            // SAFETY: the owned handle is live for the zero-time wait and the counter query.
            match unsafe { WaitForSingleObject(handle, 0) } {
                WAIT_OBJECT_0 => return Err(EXITED),
                WAIT_TIMEOUT => (),
                _ => return Err(UNAVAILABLE),
            }
            let mut count = 0;
            // SAFETY: count points to writable storage for a DWORD.
            if unsafe { GetProcessHandleCount(handle, &mut count) } == 0 {
                return Err(category(io::Error::last_os_error()));
            }
            Ok(Some(count))
        }
    }

    pub(super) fn awake() -> Result<f64, &'static str> {
        let mut ticks = 0;
        // SAFETY: ticks is a writable 64-bit value. This clock excludes suspend.
        if unsafe { QueryUnbiasedInterruptTime(&mut ticks) } == 0 {
            return Err("clock_unavailable");
        }
        Ok(ticks as f64 / 10_000_000.)
    }
}

#[cfg(not(windows))]
mod platform {
    use super::*;
    use std::{fs, sync::OnceLock, time::Instant};

    pub(super) struct Binding {
        path: String,
        original: u64,
    }

    pub(super) fn start_tick(stat: &[u8]) -> Result<u64, &'static str> {
        let end = stat.iter().rposition(|&b| b == b')').ok_or(UNAVAILABLE)?;
        let mut fields = std::str::from_utf8(&stat[end + 1..])
            .map_err(|_| UNAVAILABLE)?
            .split_ascii_whitespace();
        if matches!(fields.next(), Some("Z" | "X" | "x")) {
            return Err(EXITED);
        }
        // Field 3 was the state; field 22 is the process start tick.
        fields
            .nth(18)
            .and_then(|s| s.parse().ok())
            .ok_or(UNAVAILABLE)
    }

    impl Binding {
        pub(super) fn bind(pid: u32) -> Result<Self, &'static str> {
            let path = format!("/proc/{pid}/stat");
            let original = start_tick(&fs::read(&path).map_err(category)?)?;
            Ok(Self { path, original })
        }
        pub(super) fn check(&self) -> Result<Option<u32>, &'static str> {
            self.verify(&fs::read(&self.path).map_err(category)?)
        }
        fn verify(&self, stat: &[u8]) -> Result<Option<u32>, &'static str> {
            if start_tick(stat)? != self.original {
                return Err("pid_reused");
            }
            Ok(None) // Linux file descriptors are not Windows handles.
        }
    }

    pub(super) fn awake() -> Result<f64, &'static str> {
        static ORIGIN: OnceLock<Instant> = OnceLock::new();
        Ok(ORIGIN.get_or_init(Instant::now).elapsed().as_secs_f64())
    }

    #[cfg(test)]
    #[test]
    fn reject_pid_reuse_and_zombies() {
        let b = Binding {
            path: String::new(),
            original: 100,
        };
        let line = |state: &str, tick: u32| {
            format!("3 (fixture) with spaces) {state} {}{tick}", "0 ".repeat(18))
        };
        assert_eq!(b.verify(line("S", 100).as_bytes()), Ok(None));
        assert_eq!(b.verify(line("S", 101).as_bytes()), Err("pid_reused"));
        for state in ["Z", "X", "x"] {
            assert_eq!(b.verify(line(state, 100).as_bytes()), Err(EXITED));
        }
        assert_eq!(b.verify(b"truncated"), Err(UNAVAILABLE));
    }
}

struct Target {
    pid: u32,
    binding: Option<platform::Binding>,
}

impl Target {
    fn new(pid: u32) -> Self {
        Self { pid, binding: None }
    }
    fn read(&mut self) -> Result<Reading, &'static str> {
        if self.binding.is_none() {
            self.binding = Some(platform::Binding::bind(self.pid)?);
        }
        let binding = self.binding.as_ref().ok_or(UNAVAILABLE)?;
        // Bracket the shared preview counters so a restart cannot mix samples.
        binding.check()?;
        let (cpu, memory) = counters(self.pid).map_err(category)?;
        Ok(Reading {
            cpu,
            memory,
            handles: binding.check()?,
        })
    }
}

#[derive(Clone, Copy)]
struct Reading {
    cpu: f64,
    memory: u64,
    handles: Option<u32>,
}

type Row = BTreeMap<&'static str, Reading>;

struct Stats {
    first: Reading,
    last: Reading,
    max_memory: u64,
    max_handles: Option<u32>,
}

impl Stats {
    fn summarize(&self, elapsed: f64, cores: Option<u32>) -> Value {
        let cpu = self.last.cpu - self.first.cpu;
        let pct = (elapsed > 0.).then(|| 100. * cpu / elapsed);
        json!({
            "first_working_set_bytes": self.first.memory, "last_working_set_bytes":self.last.memory,
            "peak_working_set_bytes":self.max_memory,
            "first_handles":self.first.handles, "last_handles":self.last.handles, "peak_handles":self.max_handles,
            "cpu_seconds":cpu, "avg_cpu_pct_of_one_core":pct,
            "avg_cpu_pct_of_host":pct.zip(cores).map(|(p, n)| p / f64::from(n)),
        })
    }
}

trait Observer {
    fn read(&mut self) -> Result<Row, Value>;
    fn awake(&self) -> Result<f64, Value>;
    fn wall(&self) -> f64;
    fn wait(&mut self, seconds: f64) -> bool;
}

struct Live {
    targets: BTreeMap<&'static str, Target>,
    stop: Interrupt,
}

impl Observer for Live {
    fn read(&mut self) -> Result<Row, Value> {
        let mut row = Row::new();
        for (&role, target) in &mut self.targets {
            let item = target
                .read()
                .map_err(|status| json!({"process":role, "status":status}))?;
            row.insert(role, item);
        }
        if self.stop.requested() {
            return Err(json!({"status":"interrupted"}));
        }
        Ok(row)
    }
    fn awake(&self) -> Result<f64, Value> {
        platform::awake().map_err(|status| json!({"status":status}))
    }
    fn wall(&self) -> f64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs_f64()
    }
    fn wait(&mut self, seconds: f64) -> bool {
        self.stop.wait(Duration::from_secs_f64(seconds))
    }
}

// Stream complete rows and keep only the endpoints and running peaks. The
// final summary distinguishes an incomplete window from a failed write.
#[derive(Default)]
struct Report {
    samples: u32,
    elapsed: f64,
    peak: Option<u64>,
    stats: BTreeMap<&'static str, Stats>,
}

fn emit(out: &mut impl Write, data: &Value) -> io::Result<()> {
    writeln!(out, "{data}")?;
    out.flush()
}

impl Report {
    fn record(&mut self, out: &mut impl Write, elapsed: f64, row: Row) -> Result<(), Value> {
        for (&role, item) in &row {
            if self.stats.get(role).is_some_and(|s| item.cpu < s.last.cpu) {
                return Err(json!({"status":"cpu_counter_decreased","process":role}));
            }
        }
        let mut combined = 0_u64;
        let mut details = Map::new();
        for (&role, &item) in &row {
            combined = combined
                .checked_add(item.memory)
                .ok_or_else(|| json!({"status":UNAVAILABLE}))?;
            details.insert(
                role.into(),
                json!({"total_cpu_seconds":item.cpu,
                "working_set_bytes":item.memory, "handles":item.handles}),
            );
        }
        emit(
            out,
            &json!({"kind":"sample", "elapsed_seconds":elapsed, "per_process":details}),
        )
        .map_err(|_| json!({"status":"write_error"}))?;
        self.samples += 1;
        self.elapsed = elapsed;
        self.peak = self.peak.max(Some(combined));
        for (role, item) in row {
            let stats = self.stats.entry(role).or_insert(Stats {
                first: item,
                last: item,
                max_memory: 0,
                max_handles: None,
            });
            stats.last = item;
            stats.max_memory = stats.max_memory.max(item.memory);
            stats.max_handles = stats.max_handles.max(item.handles);
        }
        Ok(())
    }

    fn observe(
        &mut self,
        out: &mut impl Write,
        observer: &mut impl Observer,
        seconds: u32,
        interval: u32,
    ) -> Result<(), Value> {
        let first = observer.read()?;
        let start = observer.awake()?;
        let mut prev = start;
        let mut prev_wall = observer.wall();
        self.record(out, 0., first)?;
        // Absolute deadlines avoid drift. Include the end of a partial interval.
        for step in 1..=seconds.div_ceil(interval) {
            let due = f64::from((step * interval).min(seconds));
            loop {
                let delay = due - (observer.awake()? - start);
                if delay <= 0. {
                    break;
                }
                if !observer.wait(delay) {
                    return Err(json!({"status":"interrupted"}));
                }
            }
            let row = observer.read()?;
            let now = observer.awake()?;
            let wall = observer.wall();
            let gap = now - prev;
            let wall_gap = wall - prev_wall;
            let elapsed = now - start;
            let status = if (gap - wall_gap).abs() >= 1. {
                "sleep_or_clock_change"
            } else if elapsed - due > 0.5 {
                "sample_gap"
            } else {
                self.record(out, elapsed, row)?;
                prev = now;
                prev_wall = wall;
                continue;
            };
            return Err(
                json!({"status":status,"awake_gap_seconds":gap,"wall_gap_seconds":wall_gap}),
            );
        }
        Ok(())
    }
}

fn capture(
    out: &mut impl Write,
    observer: &mut impl Observer,
    roles: &[&str],
    seconds: u32,
    interval: u32,
    cpus: Option<u32>,
) -> io::Result<Value> {
    emit(
        out,
        &json!({
            "kind":"header", "schema":"process-sample-v1", "platform":if cfg!(windows) {"win32"} else {"linux"},
            "started_utc":utc_now(), "processes":roles, "requested_seconds":seconds,
            "interval_seconds":interval, "logical_cpus":cpus, "scope":SCOPE,
        }),
    )?;
    let mut report = Report::default();
    let mut summary = match report.observe(out, observer, seconds, interval) {
        Ok(()) => json!({"status":"complete"}),
        Err(stop) if stop["status"] == "write_error" => {
            return Err(io::Error::other("cannot write sample"));
        }
        Err(stop) => stop,
    };
    let stats: Map<_, _> = report
        .stats
        .iter()
        .map(|(&role, stat)| (role.to_owned(), stat.summarize(report.elapsed, cpus)))
        .collect();
    summary["kind"] = json!("summary");
    summary["requested_seconds"] = seconds.into();
    summary["samples"] = report.samples.into();
    summary["actual_seconds"] = report.elapsed.into();
    summary["per_process"] = Value::Object(stats);
    summary["peak_combined_working_set_bytes"] = report.peak.into();
    emit(out, &summary)?;
    Ok(summary)
}

pub(crate) fn run(args: &[String]) -> Result<bool, String> {
    let Some(options) = parse::<Options>(args)? else {
        return Ok(true);
    };
    options.validate()?;
    let mut live = Live {
        targets: BTreeMap::new(),
        stop: Interrupt::install()?,
    };
    live.targets
        .insert("daemon", Target::new(options.daemon_pid));
    if let Some(pid) = options.studio_pid {
        live.targets.insert("studio", Target::new(pid));
    }
    let roles: Vec<_> = live.targets.keys().copied().collect();
    let mut out = io::BufWriter::new(new_file(Path::new(&options.output))?);
    eprintln!(
        "Sampling for {}s. Ctrl+C ends early. This is not a release gate.",
        options.seconds
    );
    let report = capture(
        &mut out,
        &mut live,
        &roles,
        options.seconds,
        options.interval,
        logical_cpus().ok(),
    )
    .map_err(|_| "cannot write output; check permissions and free space")?;
    println!("{report}");
    Ok(report["status"] == "complete")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Fixture {
        now: f64,
        wall: f64,
        late: f64,
        skew: f64,
        interrupt: bool,
        rows: std::collections::VecDeque<Row>,
    }

    impl Observer for Fixture {
        fn read(&mut self) -> Result<Row, Value> {
            self.rows
                .pop_front()
                .ok_or_else(|| json!({"status":"access_denied","process":"daemon"}))
        }
        fn awake(&self) -> Result<f64, Value> {
            Ok(self.now)
        }
        fn wall(&self) -> f64 {
            self.wall
        }
        fn wait(&mut self, seconds: f64) -> bool {
            self.now += seconds + self.late;
            self.wall += seconds + self.late + self.skew;
            !self.interrupt
        }
    }

    fn sample(cpu: f64, memory: u64, handles: u32) -> Reading {
        Reading {
            cpu,
            memory,
            handles: Some(handles),
        }
    }

    fn records(mut fixture: Fixture) -> Vec<Value> {
        let mut output = Vec::new();
        let report = capture(
            &mut output,
            &mut fixture,
            &["daemon", "studio"],
            3,
            2,
            Some(4),
        )
        .unwrap();
        let rows: Vec<Value> = String::from_utf8(output)
            .unwrap()
            .lines()
            .map(|s| serde_json::from_str(s).unwrap())
            .collect();
        assert_eq!(rows[0]["kind"], "header");
        assert_eq!(rows.last(), Some(&report));
        rows
    }

    #[test]
    fn combined_peak_uses_same_round_and_cpu_uses_actual_duration() {
        let rows = records(Fixture {
            rows: [
                Row::from([("daemon", sample(5., 10, 4)), ("studio", sample(0., 40, 3))]),
                Row::from([
                    ("daemon", sample(5.5, 30, 9)),
                    ("studio", sample(1., 10, 2)),
                ]),
                Row::from([
                    ("daemon", sample(6.5, 15, 6)),
                    ("studio", sample(2., 25, 5)),
                ]),
            ]
            .into(),
            ..Fixture::default()
        });
        assert_eq!(rows.len(), 5);
        let elapsed: Vec<_> = rows[1..4]
            .iter()
            .map(|v| v["elapsed_seconds"].as_f64().unwrap())
            .collect();
        assert_eq!(elapsed, [0., 2., 3.]);
        let report = rows.last().unwrap();
        assert_eq!(report["status"], "complete");
        assert_eq!(report["actual_seconds"], 3.);
        assert_eq!(report["peak_combined_working_set_bytes"], 50);
        let daemon = &report["per_process"]["daemon"];
        assert_eq!(daemon["avg_cpu_pct_of_one_core"], 50.);
        assert_eq!(daemon["avg_cpu_pct_of_host"], 12.5);
        assert_eq!(daemon["peak_working_set_bytes"], 30);
        assert_eq!(daemon["first_handles"], 4);
        assert_eq!(daemon["peak_handles"], 9);
        assert_eq!(daemon["last_handles"], 6);
    }

    #[test]
    fn discontinuities_and_interruption_keep_only_completed_rows() {
        for (late, skew, cpu, interrupt, reason) in [
            (0.6, 0., 1., false, "sample_gap"),
            (0., 10., 1., false, "sleep_or_clock_change"),
            (0., -2., 1., false, "sleep_or_clock_change"),
            (0., 1., 1., false, "sleep_or_clock_change"),
            (0., 0., 0.9, false, "cpu_counter_decreased"),
            (0., 0., 1., true, "interrupted"),
        ] {
            let rows = records(Fixture {
                rows: [
                    Row::from([("daemon", sample(1., 12, 0))]),
                    Row::from([("daemon", sample(cpu, 18, 1))]),
                ]
                .into(),
                late,
                skew,
                interrupt,
                ..Fixture::default()
            });
            let report = rows.last().unwrap();
            assert_eq!(report["status"], reason);
            assert_eq!(report["samples"], 1);
            assert_eq!(report["actual_seconds"], 0.);
            assert!(report["per_process"]["daemon"]["avg_cpu_pct_of_host"].is_null());
        }
    }

    #[test]
    fn access_errors_never_echo_system_details_or_fake_a_sample() {
        let error = io::Error::new(io::ErrorKind::PermissionDenied, "private process details");
        assert_eq!(category(error), "access_denied");
        assert_eq!(category(io::ErrorKind::NotFound.into()), EXITED);
        let rows = records(Fixture::default());
        let report = rows.last().unwrap();
        assert_eq!(report["status"], "access_denied");
        assert_eq!(report["samples"], 0);
        assert_eq!(report["process"], "daemon");
        assert!(report["peak_combined_working_set_bytes"].is_null());
        assert!(!report.to_string().contains("private"));
    }

    #[test]
    fn write_failure_cannot_be_reported_as_incomplete_or_successful() {
        let mut out = [0u8; 10];
        assert!(
            capture(
                &mut out.as_mut_slice(),
                &mut Fixture::default(),
                &["daemon"],
                1,
                1,
                None
            )
            .is_err()
        );
    }
}
