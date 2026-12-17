//! Compare the same workload through a real child process, not an in-process
//! renderer. No tray, USB, private user profile or host name is involved.
use anyhow::{Context, Result, ensure};
use clap::Parser;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    env,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use crate::{
    control::Control,
    counters::{counters, logical_cpus, release},
    support::{Running, Scratch, emit, file_sha256, until},
};

const COLORS: [[u8; 3]; 2] = [[21, 47, 91], [79, 28, 53]];

#[derive(Parser)]
#[command(
    name = "vk-evidence measure-preview",
    about = "Measure a temporary demo profile on Linux or Windows.",
    after_help = "For saved reports: vk-evidence measure-preview compare --help"
)]
struct Args {
    /// Directory of the compiled programs, not an installed user profile.
    #[arg(long)]
    bin: PathBuf,
    #[arg(long, default_value_t = 60.0)]
    seconds: f64,
    #[arg(long, default_value_t = 8.0)]
    warmup: f64,
    #[arg(long, default_value_t = 40)]
    edits: u64,
    /// Skip the visible Studio window, not the IPC latency measurement.
    #[arg(long)]
    daemon_only: bool,
    /// Shared anonymous bench label required for comparison.
    #[arg(long)]
    context: Option<String>,
    #[arg(long, value_parser = ["release", "debug"])]
    build_profile: Option<String>,
    /// New JSON file. Existing files are never overwritten.
    #[arg(long)]
    output: Option<PathBuf>,
}

pub(super) fn valid_context(s: &str) -> bool {
    (1..=80).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub(super) fn valid_settings(seconds: f64, warmup: f64, edits: u64) -> bool {
    (1.0..=7200.0).contains(&seconds)
        && (0.0..=60.0).contains(&warmup)
        && (20..=500).contains(&edits)
}

pub(super) fn binaries(daemon_only: bool, windows: bool) -> Vec<&'static str> {
    let names = if windows {
        ["vk-daemon.exe", "vk-studio.exe"]
    } else {
        ["vk-daemon", "vk-studio"]
    };
    names[..if daemon_only { 1 } else { 2 }].to_vec()
}

fn display(daemon_only: bool) -> String {
    if daemon_only {
        "none".into()
    } else if cfg!(windows) {
        "windows".into()
    } else {
        [("x11", "DISPLAY"), ("wayland", "WAYLAND_DISPLAY")]
            .into_iter()
            .filter_map(|(name, key)| env::var_os(key).filter(|s| !s.is_empty()).map(|_| name))
            .collect::<Vec<_>>()
            .join("+")
    }
}

pub(super) fn p95(samples: &[f64]) -> f64 {
    let mut sorted = samples.to_owned();
    sorted.sort_unstable_by(f64::total_cmp);
    sorted[(sorted.len() * 95).div_ceil(100) - 1]
}

fn round(x: f64, scale: f64) -> f64 {
    (x * scale).round_ties_even() / scale
}

fn sample(processes: &mut [(&str, &mut Running)], seconds: f64) -> Result<Value> {
    let mut read = || -> Result<_> {
        let now = Instant::now();
        let mut rows = Vec::with_capacity(processes.len());
        for (name, process) in &mut *processes {
            process
                .check()
                .with_context(|| format!("{name} exited during resource sampling"))?;
            rows.push(counters(process.0.id())?);
            process.check()?;
        }
        Ok((now, rows))
    };
    let (start, first) = read()?;
    let mut peaks: Vec<_> = first.iter().map(|row| row.1).collect();
    let mut peak_total: u64 = peaks.iter().sum();
    let mut count = 1;
    let (elapsed, last) = loop {
        thread::sleep(Duration::from_secs_f64(
            (seconds - start.elapsed().as_secs_f64()).clamp(0.001, 0.25),
        ));
        let (time, rows) = read()?;
        count += 1;
        peak_total = peak_total.max(rows.iter().map(|row| row.1).sum());
        for (peak, row) in peaks.iter_mut().zip(&rows) {
            *peak = (*peak).max(row.1);
        }
        let elapsed = time.duration_since(start).as_secs_f64();
        if elapsed >= seconds {
            break (elapsed, rows);
        }
    };
    let cores = logical_cpus()?;
    let mut stats = json!({});
    for (i, (name, _)) in processes.iter().enumerate() {
        let cpu = last[i].0 - first[i].0;
        ensure!(cpu >= 0.0, "process CPU counter decreased");
        let one_core = cpu * 100.0 / elapsed;
        stats[*name] = json!({
            "cpu_seconds":round(cpu, 1e4),
            "avg_cpu_pct_of_one_core":round(one_core, 1e4),
            "avg_cpu_pct_of_host":round(one_core / f64::from(cores), 1e4),
            "peak_working_set_bytes":peaks[i],
        });
    }
    Ok(
        json!({"actual_seconds":round(elapsed, 1e3),"samples":count,"logical_cpus":cores,
        "per_process":stats,"peak_combined_working_set_bytes":peak_total}),
    )
}

fn measure_edits(edits: u64, mut edit: impl FnMut([u8; 3]) -> Result<f64>) -> Result<Value> {
    // First establish a known pixel. An unrelated frame can't satisfy the next
    // request just because no edit was actually applied.
    edit(COLORS[1])?;
    let mut samples = Vec::new();
    for i in 0..edits {
        samples.push(round(edit(COLORS[(i % 2) as usize])?, 100.0));
    }
    Ok(json!({"samples_ms":samples,"p95_ms":p95(&samples)}))
}

fn latency(ctl: &Control, mut config: Value, edits: u64) -> Result<Value> {
    let mut current = ctl.state()?;
    measure_edits(edits, |[r, g, b]| {
        config["background"]["solid"] = json!([r, g, b]);
        let frame = ctl.framebuffer(false)?;
        let start = Instant::now();
        current = ctl.edit(&current, &config)?;
        until(2.0, 5, || {
            Ok((frame.pixel() == Some([r, g, b, 255])).then_some(()))
        })?;
        Ok(start.elapsed().as_secs_f64() * 1000.0)
    })
}

fn launch(exe: &Path, scratch: &Scratch, flags: &[&str]) -> Result<Running> {
    Ok(Running(
        Command::new(exe)
            .args(flags)
            .arg("--config")
            .arg(scratch.path().join("config.toml"))
            .current_dir(scratch.path())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .env_remove("VK_DISPLAY_STUDIO_MANAGED_MOCK_INSTANCE")
            .spawn()
            .context("cannot launch mock child")?,
    ))
}

fn capture(a: &Args) -> Result<Value> {
    ensure!(
        valid_settings(a.seconds, a.warmup, a.edits),
        "seconds range 1-7200, warmup range 0-60, edits range 20-500"
    );
    ensure!(
        a.context.as_deref().is_none_or(valid_context),
        "use 1 to 80 letters, digits, dashes or underscores in --context"
    );
    let display = display(a.daemon_only);
    ensure!(
        !display.is_empty(),
        "Studio mode needs an active graphical desktop (e.g. xvfb-run)"
    );
    let names = binaries(a.daemon_only, cfg!(windows));
    let bin = std::path::absolute(&a.bin)?;
    let mut hashes = json!({});
    for name in &names {
        hashes[*name] = file_sha256(&bin.join(name))
            .with_context(|| format!("cannot hash {name}"))?
            .into();
    }
    let mut report = json!({
        "schema": 2,
        "platform": if cfg!(windows) {"win32"} else {"linux"},
        "binary_sha256": hashes,
        "harness_sha256": file_sha256(&env::current_exe()?)?,
        "environment": {
            "context":a.context, "build_profile":a.build_profile, "os_release":release()?,
            "architecture":env::consts::ARCH, "logical_cpus":logical_cpus()?, "display":display,
            "software_gl":env::var("LIBGL_ALWAYS_SOFTWARE").is_ok_and(|v| v=="1" || v.eq_ignore_ascii_case("true")),
        },
        "settings": {"seconds": a.seconds, "warmup": a.warmup, "edits": a.edits, "daemon_only":a.daemon_only},
        "mode": "isolated demo; no USB or tray; static 1 FPS",
        "cpu_scope": "logical-CPU denominator; see also one-core percentage",
        "working_set": "sampled Windows WS / Linux RSS bytes; summed WS can count shared pages twice",
        "latency_scope": "test-client IPC edit to observed RGBA mmap; excludes user input, desktop paint and USB",
        "latency_poll_ms": 5,
    });
    let root = Scratch::new()?;
    let mut daemon = launch(
        &bin.join(names[0]),
        &root,
        &["serve", "--demo", "--no-tray"],
    )?;
    let ctl = Control::ready(&root, &mut daemon)?;
    let state = ctl.state()?;
    let mut config = state["config"].clone();
    config["display"]["fps"] = json!(1);
    config["display"]["dirty_check"] = json!(true);
    config["display"]["flip"] = json!(false);
    config["background"]["path"] = json!("");
    config["background"]["effect"] = json!("off");
    config["background"]["dim"] = json!(0);
    let mut workload = ctl.edit(&state, &config)?["config"].take();
    workload.sort_all_objects();
    report["workload_config_sha256"] =
        format!("{:x}", Sha256::digest(serde_json::to_vec(&workload)?)).into();
    let warmup = Duration::from_secs_f64(a.warmup);
    thread::sleep(warmup);
    report["daemon_idle"] = sample(&mut [("daemon", &mut daemon)], a.seconds)?;
    let mut studio = None;
    if !a.daemon_only {
        let child = studio.insert(launch(&bin.join(names[1]), &root, &[])?);
        thread::sleep(warmup);
        report["studio_idle"] =
            sample(&mut [("daemon", &mut daemon), ("studio", child)], a.seconds)?;
    }
    report["edit_to_observable_framebuffer"] = latency(&ctl, workload, a.edits)?;
    if let Some(mut studio) = studio {
        studio.check()?;
    }
    ctl.accepted(json!({"op":"quit"}))?;
    ensure!(
        daemon
            .wait_until(Instant::now() + Duration::from_secs(5))?
            .success(),
        "demo daemon did not exit cleanly"
    );
    Ok(report)
}

pub(crate) fn run(args: &[String]) -> Result<()> {
    if args.first().is_some_and(|s| s == "compare") {
        return crate::compare::run(&args[1..]);
    }
    let args =
        Args::parse_from(std::iter::once("measure-preview").chain(args.iter().map(String::as_str)));
    let report = capture(&args)?;
    emit(
        args.output.as_deref(),
        &(serde_json::to_string_pretty(&report)? + "\n"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nearest_rank() {
        assert_eq!(p95(&(1..=20).map(f64::from).collect::<Vec<_>>()), 19.0);
        assert_eq!(
            p95(&(1..=40).rev().map(f64::from).collect::<Vec<_>>()),
            38.0
        );
    }

    #[test]
    fn edits_are_distinct_and_warmup_is_not_counted() {
        let mut edits = Vec::new();
        let report = measure_edits(20, |color| {
            assert_ne!(edits.last(), Some(&color));
            edits.push(color);
            Ok(edits.len() as f64)
        })
        .unwrap();
        assert_eq!(edits.len(), 21);
        assert_eq!(report["samples_ms"].as_array().unwrap().len(), 20);
        assert_eq!(report["p95_ms"], 20.0);
    }

    #[test]
    fn refuse_nonfinite_and_out_of_range_settings() {
        for row in [
            (f64::NAN, 1.0, 20),
            (0.5, 1.0, 20),
            (1.0, f64::INFINITY, 20),
            (1.0, 1.0, 501),
        ] {
            assert!(!valid_settings(row.0, row.1, row.2));
        }
        assert!(valid_settings(1.0, 0.0, 20));
        assert!(valid_settings(7200.0, 60.0, 500));
        assert!(!valid_context("bad label"));
        assert!(valid_context("demo-1"));
    }

    #[test]
    fn live_resource_fixture_is_not_a_gui_measurement() {
        if env::var_os("VK_EVIDENCE_SLEEP_FIXTURE").is_some() {
            thread::sleep(Duration::from_secs(10));
            return;
        }
        // Run only a tiny fixture in a child, never a real mock server or Studio.
        let proc = Command::new(env::current_exe().unwrap())
            .args([
                "--exact",
                "measure_preview::tests::live_resource_fixture_is_not_a_gui_measurement",
            ])
            .env("VK_EVIDENCE_SLEEP_FIXTURE", "1")
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let mut child = Running(proc);
        let mut reports = [
            crate::compare::tests::report(true),
            crate::compare::tests::report(true),
        ];
        for report in &mut reports {
            report["settings"]["seconds"] = json!(1);
            let section = sample(&mut [("daemon", &mut child)], 1.0).unwrap();
            report["environment"]["logical_cpus"] = section["logical_cpus"].clone();
            report["daemon_idle"] = section;
        }
        let output = crate::compare::build(&reports[0], &reports[1], None).unwrap();
        assert!(output.contains("daemon only; no Studio window"));
        assert!(output.contains("same binaries"));
        assert!(output.contains("daemon peak working set"));
        assert!(!output.contains("studio peak working set"));
    }
}
