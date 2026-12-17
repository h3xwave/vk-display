//! Reject incomparable samples before rendering or creating any output.
use crate::{
    measure_preview::{binaries, p95, valid_context, valid_settings},
    support::{emit, file_sha256},
};
use anyhow::{Context, Result, ensure};
use clap::Parser;
use serde_json::Value;
use std::{
    fmt::Write,
    fs,
    path::{Path, PathBuf},
};

#[derive(Parser)]
#[command(
    name = "vk-evidence measure-preview compare",
    about = "Compare two mock reports."
)]
struct Args {
    baseline: PathBuf,
    candidate: PathBuf,
    #[arg(long, requires = "after_bin")]
    before_bin: Option<PathBuf>,
    #[arg(long, requires = "before_bin")]
    after_bin: Option<PathBuf>,
    #[arg(long)]
    output: Option<PathBuf>,
}

fn digest(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|s| s.len() == 64 && s.bytes().all(|c| matches!(c,b'a'..=b'f'|b'0'..=b'9')))
}

fn numeric(value: &Value, name: &str) -> Result<f64> {
    value
        .as_f64()
        .filter(|v| v.is_finite() && *v >= 0.0)
        .with_context(|| format!("invalid numeric value: {name}"))
}

fn check(report: &Value) -> Result<()> {
    ensure!(
        report["schema"].as_u64() == Some(2),
        "expected schema 2; resample using this version of the tool"
    );
    let settings = &report["settings"];
    let env = &report["environment"];
    ensure!(
        env["context"].as_str().is_some_and(valid_context),
        "resample with a shared --context label"
    );
    ensure!(
        matches!(env["build_profile"].as_str(), Some("release" | "debug")),
        "resample with --build-profile release or debug"
    );
    ensure!(env["software_gl"].is_boolean(), "invalid software_gl");
    ensure!(
        env["logical_cpus"].as_u64().is_some_and(|n| n > 0),
        "invalid logical CPU count"
    );
    let only = settings["daemon_only"]
        .as_bool()
        .context("invalid measurement mode")?;
    ensure!(
        valid_settings(
            numeric(&settings["seconds"], "seconds")?,
            numeric(&settings["warmup"], "warmup")?,
            settings["edits"].as_u64().context("invalid edit count")?
        ),
        "sample seconds, warmup or edit count out of range"
    );
    ensure!(
        !only || report.get("studio_idle").is_none(),
        "daemon-only report contains Studio measurements"
    );
    ensure!(
        matches!(report["platform"].as_str(), Some("win32" | "linux")),
        "unknown measurement platform"
    );
    let names = binaries(only, report["platform"] == "win32");
    let hashes = &report["binary_sha256"];
    ensure!(
        hashes
            .as_object()
            .is_some_and(|map| map.len() == names.len())
            && names.iter().all(|name| digest(&hashes[*name])),
        "invalid binary SHA-256 inventory"
    );
    for name in ["harness_sha256", "workload_config_sha256"] {
        ensure!(digest(&report[name]), "invalid {name}");
    }
    Ok(())
}

fn match_inputs(before: &Value, after: &Value) -> Result<()> {
    for (prefix, keys) in [
        (
            "settings",
            &["seconds", "warmup", "edits", "daemon_only"][..],
        ),
        (
            "environment",
            &[
                "context",
                "build_profile",
                "os_release",
                "architecture",
                "logical_cpus",
                "display",
                "software_gl",
            ][..],
        ),
        (
            "",
            &[
                "platform",
                "mode",
                "cpu_scope",
                "working_set",
                "latency_scope",
                "latency_poll_ms",
                "harness_sha256",
                "workload_config_sha256",
            ][..],
        ),
    ] {
        let (a, b) = if prefix.is_empty() {
            (before, after)
        } else {
            (&before[prefix], &after[prefix])
        };
        for &key in keys {
            let field = |item: &Value| -> Result<()> {
                let value = item
                    .get(key)
                    .with_context(|| format!("incomplete report: missing '{key}'"))?;
                match key {
                    "latency_poll_ms" => ensure!(numeric(value, key)? > 0.0, "invalid {key}"),
                    "daemon_only" | "software_gl" | "logical_cpus" | "seconds" | "warmup"
                    | "edits" => (),
                    _ => ensure!(
                        value.as_str().is_some_and(|s| !s.is_empty()),
                        "invalid {key}"
                    ),
                }
                Ok(())
            };
            field(a)?;
            field(b)?;
            let equal = if matches!(key, "seconds" | "warmup") {
                a[key].as_f64() == b[key].as_f64()
            } else {
                a[key] == b[key]
            };
            let label = if prefix.is_empty() {
                key.to_string()
            } else {
                format!("{prefix}.{key}")
            };
            ensure!(
                equal,
                "different or missing {label}; resample with the same setup"
            );
        }
    }
    Ok(())
}

#[derive(Debug)]
struct Metric {
    phase: &'static str,
    label: String,
    value: f64,
}

fn metrics(report: &Value) -> Result<Vec<Metric>> {
    let mut rows = vec![];
    for phase in ["daemon_idle", "studio_idle"] {
        if phase == "studio_idle" && report["settings"]["daemon_only"] == true {
            break;
        }
        let sample = &report[phase];
        let elapsed = numeric(&sample["actual_seconds"], "duration")?;
        let requested = numeric(&report["settings"]["seconds"], "seconds")?;
        ensure!(
            elapsed >= 0.001 && requested - elapsed <= 0.0005 + 1e-9,
            "{phase}: actual duration is shorter than requested"
        );
        let count = sample["samples"]
            .as_u64()
            .filter(|c| (2..=1 << 53).contains(c))
            .context("invalid resource sample count")?;
        rows.push(Metric {
            phase,
            label: "Actual duration (s)".into(),
            value: elapsed,
        });
        rows.push(Metric {
            phase,
            label: "Resource samples".into(),
            value: count as f64,
        });
        ensure!(
            sample["logical_cpus"] == report["environment"]["logical_cpus"],
            "{phase}: processor count does not match the environment"
        );
        let expected = if phase == "daemon_idle" {
            &["daemon"][..]
        } else {
            &["daemon", "studio"][..]
        };
        let processes = sample["per_process"]
            .as_object()
            .context("missing processes")?;
        ensure!(
            processes.len() == expected.len()
                && expected.iter().all(|n| processes.contains_key(*n)),
            "{phase}: missing or unexpected processes"
        );
        for &name in expected {
            let row = &processes[name];
            rows.push(Metric {
                phase,
                label: format!("{name} CPU (% of one core)"),
                value: numeric(&row["avg_cpu_pct_of_one_core"], "CPU")?,
            });
            rows.push(Metric {
                phase,
                label: format!("{name} peak working set (MiB)"),
                value: numeric(&row["peak_working_set_bytes"], "peak")? / 1_048_576.0,
            });
        }
        rows.push(Metric {
            phase,
            label: "Combined peak working set (MiB)".into(),
            value: numeric(&sample["peak_combined_working_set_bytes"], "combined peak")?
                / 1_048_576.0,
        });
    }
    let latency = &report["edit_to_observable_framebuffer"];
    let samples = latency["samples_ms"]
        .as_array()
        .context("invalid latency samples")?;
    ensure!(
        Some(samples.len() as u64) == report["settings"]["edits"].as_u64(),
        "latency sample count differs from the stated edit count"
    );
    let raw = samples
        .iter()
        .map(|v| numeric(v, "latency sample"))
        .collect::<Result<Vec<_>>>()?;
    let actual = p95(&raw);
    ensure!(
        actual == numeric(&latency["p95_ms"], "p95")?,
        "recorded p95 disagrees with raw latency samples"
    );
    rows.push(Metric {
        phase: "IPC edit to shared framebuffer",
        label: "p95 (ms)".into(),
        value: actual,
    });
    Ok(rows)
}

pub(super) fn build(before: &Value, after: &Value, bins: Option<(&Path, &Path)>) -> Result<String> {
    check(before).context("baseline")?;
    check(after).context("candidate")?;
    match_inputs(before, after)?;
    let (first, last) = (metrics(before)?, metrics(after)?);
    let settings = &before["settings"];
    let env = &before["environment"];
    let mode = if settings["daemon_only"] == true {
        "daemon only; no Studio window"
    } else {
        "daemon with Studio window"
    };
    let mut out = String::from("# Mock preview comparison\n\n");
    writeln!(
        out,
        "Declared setup: `{}`; {mode}.",
        env["context"].as_str().unwrap()
    )?;
    writeln!(
        out,
        "Build profile: {}; requested {} s per phase, {} s warm-up, {} edits.",
        env["build_profile"].as_str().unwrap(),
        settings["seconds"].as_f64().unwrap(),
        settings["warmup"].as_f64().unwrap(),
        settings["edits"]
    )?;
    out.push_str("Recorded conditions match. The label is a same-setup attestation, not proof of host identity.\n\
        One pair of mock runs, not a performance gate. Compare several alternating runs before drawing conclusions.\n\n\
        | Phase | Metric | Baseline | Candidate | Delta (candidate - baseline) |\n\
        | --- | --- | ---: | ---: | ---: |\n");
    for (old, new) in first.iter().zip(last) {
        let (phase, label, a, b) = (old.phase, &old.label, old.value, new.value);
        let precision = if label == "Resource samples" { 0 } else { 3 };
        writeln!(
            out,
            "| {phase} | {label} | {a:.precision$} | {b:.precision$} | {:+.precision$} |",
            b - a
        )?;
    }
    out.push_str(
        "\nCPU deltas are percentage points. Memory values are sampled peaks.\n\
        Framebuffer p95 excludes user input, Studio painting, USB and the physical panel.\n\n",
    );
    if before["binary_sha256"] == after["binary_sha256"] {
        out.push_str("Both reports identify the same binaries. This is repeatability, not a build change.\n\n");
    }
    out.push_str("## Binary SHA-256\n\n");
    out.push_str(if bins.is_some() {
        "Local binaries verified.\n\n"
    } else {
        "Recorded digests only; local binaries not supplied.\n\n"
    });
    for (title, source, bin) in [
        ("Baseline", before, bins.map(|v| v.0)),
        ("Candidate", after, bins.map(|v| v.1)),
    ] {
        for name in binaries(
            settings["daemon_only"] == true,
            before["platform"] == "win32",
        ) {
            let hash = source["binary_sha256"][name].as_str().unwrap();
            if let Some(path) = bin {
                ensure!(
                    file_sha256(&path.join(name))? == hash,
                    "{title}: local binaries do not match the recorded SHA-256 digests"
                );
            }
            writeln!(out, "- {title} `{name}`: `{hash}`")?;
        }
    }
    Ok(out)
}

pub(super) fn run(args: &[String]) -> Result<()> {
    let a = Args::parse_from(std::iter::once("compare").chain(args.iter().map(String::as_str)));
    let read = |path: &Path| -> Result<Value> { Ok(serde_json::from_slice(&fs::read(path)?)?) };
    let report = build(
        &read(&a.baseline)?,
        &read(&a.candidate)?,
        a.before_bin.as_deref().zip(a.after_bin.as_deref()),
    )?;
    emit(a.output.as_deref(), &report)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use serde_json::json;

    pub(crate) fn report(only: bool) -> Value {
        let process = json!({"avg_cpu_pct_of_one_core":2,"peak_working_set_bytes":3*1024*1024});
        let sample = json!({"actual_seconds":2.1,"samples":9,"logical_cpus":4,"per_process":{"daemon":process},"peak_combined_working_set_bytes":3*1024*1024});
        let mut data = json!({
            "schema":2,"platform":"linux","mode":"isolated mock","cpu_scope":"logical cores",
            "working_set":"Linux RSS","latency_scope":"IPC to framebuffer","latency_poll_ms":5,
            "harness_sha256":"1".repeat(64),"workload_config_sha256":"0".repeat(64),"binary_sha256":{"vk-daemon":"2".repeat(64)},
            "settings":{"seconds":2,"warmup":1,"edits":20,"daemon_only":only},
            "environment":{"context":"test-fixture","build_profile":"release","os_release":"fixture",
                "architecture":"test","logical_cpus":4,"display":if only {"none"} else {"x11"},"software_gl":false},
            "daemon_idle":sample,"edit_to_observable_framebuffer":{"samples_ms":vec![2;20],"p95_ms":2}
        });
        if !only {
            data["binary_sha256"]["vk-studio"] = "3".repeat(64).into();
            data["studio_idle"] = sample;
            data["studio_idle"]["per_process"]["studio"] = process;
        }
        data
    }

    #[test]
    fn signed_delta_and_scope_limits() {
        let before = report(false);
        let mut after = before.clone();
        after["binary_sha256"]["vk-studio"] = "4".repeat(64).into();
        after["edit_to_observable_framebuffer"] = json!({"samples_ms":vec![1.5;20],"p95_ms":1.5});
        let out = build(&before, &after, None).unwrap();
        for expected in [
            "| IPC edit to shared framebuffer | p95 (ms) | 2.000 | 1.500 | -0.500 |",
            "not proof of host identity",
            "not a performance gate",
            "excludes user input, Studio painting, USB",
            "Recorded digests only",
        ] {
            assert!(out.contains(expected), "{expected}");
        }
        assert!(!out.contains("repeatability"));
    }

    #[test]
    fn different_modes_and_inputs_refused() {
        let before = report(false);
        for (path, value, expected) in [
            ("/platform", json!("win32"), "binary SHA-256"),
            (
                "/workload_config_sha256",
                json!("5".repeat(64)),
                "workload_config_sha256",
            ),
            ("/harness_sha256", json!("6".repeat(64)), "harness_sha256"),
            ("/settings/warmup", json!(5), "settings.warmup"),
            ("/settings/seconds", json!(60), "settings.seconds"),
            ("/settings/edits", json!(21), "settings.edits"),
            (
                "/environment/context",
                json!("other"),
                "environment.context",
            ),
            (
                "/environment/build_profile",
                json!("debug"),
                "environment.build_profile",
            ),
            (
                "/environment/display",
                json!("wayland"),
                "environment.display",
            ),
            ("/schema", json!(1), "expected schema 2"),
            ("/environment/context", Value::Null, "--context"),
            ("/daemon_idle/actual_seconds", Value::Null, "duration"),
            ("/edit_to_observable_framebuffer/p95_ms", json!(3), "p95"),
        ] {
            let mut after = before.clone();
            *after.pointer_mut(path).unwrap() = value;
            assert!(
                format!("{:#}", build(&before, &after, None).unwrap_err()).contains(expected),
                "{path}"
            );
        }
        assert!(
            build(&before, &report(true), None)
                .unwrap_err()
                .to_string()
                .contains("settings.daemon_only")
        );
        let mut after = before.clone();
        after["studio_idle"]["per_process"]
            .as_object_mut()
            .unwrap()
            .remove("studio");
        assert!(
            build(&before, &after, None)
                .unwrap_err()
                .to_string()
                .contains("processes")
        );
    }

    #[test]
    fn cannot_compare_partial_samples() {
        let mut before = report(false);
        let mut after = before.clone();
        after["studio_idle"]["actual_seconds"] = json!(0.03);
        assert!(
            build(&before, &after, None)
                .unwrap_err()
                .to_string()
                .contains("shorter than requested")
        );
        before["settings"]["seconds"] = json!(2.0004);
        after["settings"]["seconds"] = json!(2.0004);
        after["studio_idle"]["actual_seconds"] = json!(2.0);
        assert!(
            build(&before, &after, None)
                .unwrap()
                .contains("| studio_idle | Resource samples | 9 | 9 | +0 |")
        );
        after["studio_idle"]["samples"] = json!(2.5);
        assert!(
            build(&before, &after, None)
                .unwrap_err()
                .to_string()
                .contains("invalid resource sample count")
        );
    }
}
