//! Project only allowlisted software observations. Raw status replies, identifiers,
//! diagnostic text and local paths must never appear in reports or error strings.

use crate::observation::{Interrupt, has_extension, local_path, new_file, utc_now};
use crate::support::timed_output;
use serde_json::{Map, Value, json};
use std::{
    collections::HashMap,
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

const TIMEOUT: Duration = Duration::from_secs(5);
const SCHEMA: &str = "vk-display/status-snapshot/1";

#[derive(clap::Args)]
#[group(id = "input", required = true, multiple = false)]
pub(crate) struct Input {
    /// Read the local test build's existing daemon via ctl status, never via a shell.
    #[arg(long)]
    daemon: Option<String>,
    /// Offline replay of exactly one saved local reply.
    #[arg(long)]
    from_json: Option<String>,
}

#[derive(clap::Args)]
pub(crate) struct Options {
    #[command(flatten)]
    input: Input,
    /// Configuration used by the existing local daemon.
    #[arg(long, conflicts_with = "from_json")]
    config: Option<String>,
    /// Number of status reads, 1..=20 (default 5).
    #[arg(long, conflicts_with = "from_json", value_parser = clap::value_parser!(u32).range(1..=20))]
    samples: Option<u32>,
    /// Seconds between reads, 1..=10 (default 1).
    #[arg(long, conflicts_with = "from_json", value_parser = clap::value_parser!(u32).range(1..=10))]
    interval: Option<u32>,
}
type Instances = HashMap<String, usize>;
type Reading = Result<Value, &'static str>;

fn counter(value: &Value) -> Option<&Value> {
    (value.is_u64()
        || value
            .as_f64()
            .is_some_and(|n| (0.0..18_446_744_073_709_551_616.0).contains(&n)))
    .then_some(value)
}

fn stage(value: &Value) -> Option<Value> {
    Some(
        json!({"frame_no": value["frame_no"].as_u64()?, "elapsed_us": value["elapsed_us"].as_u64()?}),
    )
}

fn usb_stage(device: &Value, mock: bool, fault: Option<&str>) -> Option<&'static str> {
    if mock {
        return None;
    }
    Some(match device.as_str()? {
        "等待初始化设备" => "initializing",
        "正在连接设备" => "connecting",
        "已取得设备使用权，正在检查设备" => "checking",
        "设备已初始化，等待图像" => "awaiting_image",
        "已发送到 MS9132" => "submission_reported",
        "已暂停，恢复后将安全重连" => "paused",
        s if fault == Some("cooldown") && s.starts_with("传输停止／冷却：") => {
            "transfer_error_cooldown"
        }
        s if fault == Some("cooldown") && s.starts_with("等待设备／冷却：") => {
            "connect_error_cooldown"
        }
        _ => return None,
    })
}

fn project(payload: &[u8], instances: &mut Instances) -> Reading {
    let input = payload.strip_prefix(b"\xef\xbb\xbf").unwrap_or(payload);
    let reply: Value = serde_json::from_slice(input).map_err(|_| "invalid_status")?;
    match reply["ok"].as_bool() {
        Some(true) => (),
        Some(false) => return Err("status_rejected"),
        None => return Err("invalid_status"),
    }
    let state = &reply["state"];
    let mock = state["mock"].as_bool().ok_or("invalid_status")?;
    let index = state["instance"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(|key| {
            let next = instances.len() + 1;
            *instances.entry(key.to_owned()).or_insert(next)
        });
    let version = state["daemon_version"].as_str().filter(|s| {
        s.split('.').count() == 3
            && s.split('.')
                .all(|p| !p.is_empty() && p.bytes().all(|d| d.is_ascii_digit()))
    });
    let build = state["daemon_build"]
        .as_str()
        .filter(|s| matches!(s.len(), 40 | 64) && s.bytes().all(|d| d.is_ascii_hexdigit()));
    let display = &state["config"]["display"];
    let timing = &reply["frame_timing"];
    let doctor = &state["doctor"];
    let mut levels = Map::new();
    for key in ["usb", "bulk", "official", "descriptor"] {
        let value = &doctor["levels"][key];
        if matches!(
            value.as_str(),
            Some("pending" | "ready" | "attention" | "blocked")
        ) {
            levels.insert(key.into(), value.clone());
        }
    }
    let fault = match &state["device_fault"] {
        Value::Null => None,
        Value::String(v)
            if matches!(
                v.as_str(),
                "busy" | "unavailable" | "blocked" | "cooldown" | "worker_stopped"
            ) =>
        {
            Some(v.as_str())
        }
        _ => Some("unrecognized"),
    };
    let paused = state["paused"].as_bool();
    let manual = state["black"].as_bool();
    let session = state["session_lock"]["blanked"].as_bool();
    let sleep = state["sleep_blanked"].as_bool();
    // A paused output may retain its previous black frame. A malformed
    // sleep mask is unknown, even if all the other masks are clear.
    let effective = if [manual, session, sleep].contains(&Some(true)) {
        Some(true)
    } else if manual == Some(false)
        && session == Some(false)
        && paused == Some(false)
        && (state.get("sleep_blanked").is_none() || sleep == Some(false))
    {
        Some(false)
    } else {
        None
    };
    Ok(json!({
        "instance_index": index, "daemon_version": version, "daemon_build": build,
        "output": {
            "mode": if mock {"mock"} else {"usb_configured"},
            "demo": state["demo"].as_bool(),
            "usb_stage": usb_stage(&state["device"], mock, fault),
            "paused": paused, "black": manual, "manual_black": manual,
            "session_blanked": session, "sleep_blanked": sleep, "effective_software_black": effective,
            "frame_no": state["frame_no"].as_u64(),
            "new_frame_fps": counter(&state["new_frame_fps"]),
            "effective_fps": counter(&state["effective_fps"]),
        },
        "display": {"canvas_flip_180":display["flip"].as_bool(), "configured_fps":display["fps"].as_u64()},
        "frame_timing": timing.is_object().then(|| json!({"render":stage(&timing["render"]), "encode":stage(&timing["encode"])})),
        "daemon_resources": {"working_set_bytes":state["working_set"].as_u64(), "cpu_percent_machine":counter(&state["cpu"])},
        "faults": {
            "device_fault":fault, "cooldown_ms":state["cooldown_ms"].as_u64(),
            "descriptor_anomaly":doctor["descriptor_anomaly"].as_bool(),
            "checks":levels, "diagnostic_present":state["diagnostic"].as_str().is_some_and(|s| !s.is_empty()),
        },
    }))
}

fn status_command(daemon: &Path, config: Option<&str>) -> Command {
    let mut cmd = Command::new(daemon);
    cmd.arg("ctl");
    if let Some(path) = config {
        cmd.args(["--config", path]);
    }
    cmd.arg("status").stdin(Stdio::null()).stderr(Stdio::null());
    cmd
}

fn classify(result: io::Result<(bool, Vec<u8>)>, instances: &mut Instances) -> Reading {
    let (ok, payload) = result.map_err(|e| match e.kind() {
        io::ErrorKind::TimedOut => "status_timeout",
        _ => "status_could_not_start",
    })?;
    let reading = project(&payload, instances);
    if !ok && !matches!(reading, Err("status_rejected")) {
        return Err("status_unavailable");
    }
    reading
}

enum Source<'a> {
    Replay(Vec<u8>),
    Local {
        daemon: PathBuf,
        config: Option<&'a str>,
    },
}

impl<'a> Source<'a> {
    fn parse(args: &'a Options) -> Result<(Self, u32, u32), String> {
        match (
            args.input.from_json.as_deref(),
            args.input.daemon.as_deref(),
        ) {
            (Some(file), None) => {
                if !local_path(file) || !has_extension(file, "json") || !Path::new(file).is_file() {
                    return Err("--from-json requires an existing local .json file".into());
                }
                let bytes = fs::read(file).map_err(|_| "cannot read local status reply")?;
                Ok((Self::Replay(bytes), 1, 0))
            }
            (None, Some(exe)) => {
                let count = args.samples.unwrap_or(5);
                let interval = args.interval.unwrap_or(1);
                let path = Path::new(exe);
                if !local_path(exe)
                    || !path.file_name().is_some_and(|n| {
                        n.eq_ignore_ascii_case("vk-daemon")
                            || n.eq_ignore_ascii_case("vk-daemon.exe")
                    })
                    || !path.is_file()
                {
                    return Err(
                        "--daemon requires the local vk-daemon executable from the test build"
                            .into(),
                    );
                }
                let config = args.config.as_deref();
                if config.is_some_and(|s| !local_path(s)) {
                    return Err("--config must be a local path".into());
                }
                let daemon = env::current_dir()
                    .map_err(|_| "cannot resolve executable")?
                    .join(path);
                Ok((Self::Local { daemon, config }, count, interval))
            }
            _ => Err("choose exactly one of --daemon and --from-json".into()),
        }
    }

    fn read(&self, instances: &mut Instances) -> Reading {
        match self {
            Self::Replay(payload) => project(payload, instances),
            Self::Local { daemon, config } => {
                let output = timed_output(&mut status_command(daemon, *config), TIMEOUT);
                classify(output.map(|o| (o.status.success(), o.stdout)), instances)
            }
        }
    }
}

fn capture(
    count: u32,
    interval: u32,
    source: &str,
    mut read: impl FnMut(&mut Instances, Duration) -> Option<Reading>,
) -> Value {
    let mut instances = Instances::new();
    let mut samples = Vec::new();
    let mut successful = 0;
    for i in 0..count {
        let pause = Duration::from_secs(if i == 0 { 0 } else { interval.into() });
        let Some(reading) = read(&mut instances, pause) else {
            break;
        };
        let (status, snapshot) = match reading {
            Ok(snapshot) => {
                successful += 1;
                ("ok", snapshot)
            }
            Err(status) => (status, Value::Null),
        };
        samples.push(json!({"captured_at_utc":utc_now(), "status":status, "snapshot":snapshot}));
    }
    let outcome = if samples.len() != count as usize {
        "interrupted"
    } else if successful == count {
        "complete"
    } else if successful > 0 {
        "partial"
    } else {
        "unavailable"
    };
    json!({
        "schema":SCHEMA, "source":source, "evidence_scope":"software_observations_only",
        "manual_acceptance":"not_evaluated", "result":outcome, "requested_samples":count,
        "interval_seconds":(interval != 0).then_some(interval), "successful_samples":successful,
        "samples":samples,
    })
}

pub(crate) fn sample(args: &Options, file: &Path) -> Result<bool, String> {
    let (source, count, interval) = Source::parse(args)?;
    let name = match source {
        Source::Local { .. } => "local_ctl_status",
        Source::Replay(_) => "replayed_reply",
    };
    let stop = Interrupt::install()?;
    let mut out = new_file(file)?;
    let report = capture(count, interval, name, |indices, pause| {
        if !stop.wait(pause) {
            return None;
        }
        let reading = source.read(indices);
        (!stop.requested()).then_some(reading)
    });
    writeln!(out, "{report:#}").map_err(|_| "cannot write local report")?;
    let result = report["result"].as_str().unwrap_or("unavailable");
    println!(
        "Software observations only: {}/{count} usable status samples ({result}). Manual hardware acceptance not evaluated.",
        report["successful_samples"]
    );
    Ok(result == "complete")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Value {
        json!({
            "ok":true,
            "frame_timing":{"render":{"frame_no":21,"elapsed_us":0},"encode":{"frame_no":18,"elapsed_us":570}},
            "state":{
                "instance":"private-instance", "daemon_version":"0.1.1","daemon_build":"a".repeat(64),
                "mock":false,"demo":false,"frame_no":21,"paused":false,"black":false,"device":"已发送到 MS9132",
                "config":{"display":{"flip":true,"fps":5},"background":{"path":"private-wallpaper.png"}},
                "reading":{"fans":[{"name":"private-fan"}],"music":{"title":"private-track"}},
                "working_set":1234,"cpu":0.0,"effective_fps":2.5,"new_frame_fps":0.0,
                "doctor":{"levels":{"usb":"pending","descriptor":"attention","official":"private-level"},
                    "usb":"private-probe","descriptor_anomaly":false},
                "diagnostic":"private-diagnostic",
            }
        })
    }

    fn output(mut state: Value) -> Value {
        state["mock"] = true.into();
        let bytes = serde_json::to_vec(&json!({"ok":true,"state":state})).unwrap();
        project(&bytes, &mut Instances::new()).unwrap()["output"].take()
    }

    #[test]
    fn software_black_requires_explicit_evidence() {
        for (state, expected) in [
            (
                json!({"black":false,"paused":false}),
                json!([false, null, null]),
            ),
            (json!({"black":true}), json!([true, null, true])),
            (
                json!({"paused":false,"session_lock":{"blanked":false}}),
                json!([null, false, null]),
            ),
            (
                json!({"black":false,"session_lock":{"blanked":false}}),
                json!([false, false, null]),
            ),
            (
                json!({"black":false,"paused":false,"session_lock":{"state":"locked","blanked":false}}),
                json!([false, false, false]),
            ),
            (
                json!({"black":false,"paused":false,"session_lock":{"state":"unknown","blanked":true}}),
                json!([false, true, true]),
            ),
            (
                json!({"black":false,"paused":true,"session_lock":{"state":"locked","blanked":true}}),
                json!([false, true, true]),
            ),
            (
                json!({"black":true,"paused":false,"session_lock":{"state":"unlocked","blanked":false}}),
                json!([true, false, true]),
            ),
            (
                json!({"black":false,"paused":true,"session_lock":{"state":"unlocked","blanked":false}}),
                json!([false, false, null]),
            ),
            (
                json!({"black":false,"paused":false,"session_lock":{"state":"unlocked","blanked":false}}),
                json!([false, false, false]),
            ),
            (
                json!({"session_lock":{"blanked":true}}),
                json!([null, true, true]),
            ),
        ] {
            let out = output(state);
            assert_eq!(
                json!([
                    out["manual_black"],
                    out["session_blanked"],
                    out["effective_software_black"]
                ]),
                expected
            );
            assert_eq!(out["black"], expected[0]);
        }
    }

    #[test]
    fn sleep_mask_is_not_inferred_from_settings() {
        let mut state = json!({"black":false,"paused":false,"session_lock":{"blanked":false},
            "config":{"display":{"blank_on_sleep":true}}});
        let old = output(state.clone());
        assert!(old["sleep_blanked"].is_null());
        assert_eq!(old["effective_software_black"], false);
        for raw in [json!(true), json!(false), json!("true"), json!(null)] {
            state["sleep_blanked"] = raw.clone();
            let out = output(state.clone());
            assert_eq!(out["sleep_blanked"], json!(raw.as_bool()));
            assert_eq!(out["effective_software_black"], json!(raw.as_bool()));
        }
        state["sleep_blanked"] = false.into();
        state["paused"] = true.into();
        assert!(output(state)["effective_software_black"].is_null());
    }

    #[test]
    fn invalid_controls_never_export_session_details() {
        let out = output(
            json!({"black":0,"paused":"false","config":{"display":{"blank_on_lock":true}},
            "session_lock":{"blanked":"false","state":"private-state","session_id":"private-id","path":"private-path"}}),
        );
        for key in [
            "paused",
            "manual_black",
            "black",
            "session_blanked",
            "effective_software_black",
        ] {
            assert!(out[key].is_null());
        }
        assert!(!out.to_string().contains("private"));
        for malformed in [
            Value::Null,
            json!([]),
            json!({"state":"locked","listening":true}),
            json!({"blanked":1}),
        ] {
            let out = output(json!({"black":false,"paused":false,"session_lock":malformed}));
            assert!(out["session_blanked"].is_null());
            assert!(out["effective_software_black"].is_null());
        }
    }

    #[test]
    fn only_shell_free_ctl_status_is_requested() {
        let exe = Path::new("/local test/vk-daemon");
        let cmd = status_command(exe, Some("/copy/test config.json"));
        assert_eq!(cmd.get_program(), exe);
        assert_eq!(
            cmd.get_args().collect::<Vec<_>>(),
            ["ctl", "--config", "/copy/test config.json", "status"]
        );
        assert_eq!(
            status_command(exe, None).get_args().collect::<Vec<_>>(),
            ["ctl", "status"]
        );
        assert_eq!(TIMEOUT, Duration::from_secs(5));
    }

    #[test]
    fn redacted_success_keeps_only_the_allowlist_and_valid_zeroes() {
        let mut data = fixture();
        data["state"]["session_lock"] =
            json!({"blanked":true,"state":"locked","session_id":"private-session"});
        let payload = serde_json::to_vec(&data).unwrap();
        let report = capture(1, 1, "local_ctl_status", |ids, _| {
            Some(classify(Ok((true, payload.clone())), ids))
        });
        assert_eq!(report["result"], "complete");
        assert_eq!(report["manual_acceptance"], "not_evaluated");
        assert_eq!(report["evidence_scope"], "software_observations_only");
        assert!(
            report["samples"][0]["captured_at_utc"]
                .as_str()
                .unwrap()
                .ends_with("+00:00")
        );
        let s = &report["samples"][0]["snapshot"];
        assert_eq!(s["output"]["mode"], "usb_configured");
        assert_eq!(s["output"]["usb_stage"], "submission_reported");
        assert_eq!(s["output"]["new_frame_fps"].as_f64(), Some(0.));
        assert_eq!(s["output"]["manual_black"], false);
        assert_eq!(s["output"]["session_blanked"], true);
        assert_eq!(s["output"]["effective_software_black"], true);
        assert_eq!(
            s["display"],
            json!({"canvas_flip_180":true,"configured_fps":5})
        );
        assert_eq!(s["frame_timing"], data["frame_timing"]);
        assert_eq!(
            s["daemon_resources"],
            json!({"working_set_bytes":1234,"cpu_percent_machine":0.0})
        );
        assert_eq!(
            s["faults"]["checks"],
            json!({"usb":"pending","descriptor":"attention"})
        );
        assert_eq!(s["faults"]["diagnostic_present"], true);
        for forbidden in ["private", "wallpaper", "copy/test", "local test", "reading"] {
            assert!(!report.to_string().contains(forbidden));
        }
    }

    #[test]
    fn missing_values_mock_and_restart_are_distinct() {
        let mut data = fixture();
        data.as_object_mut().unwrap().remove("frame_timing");
        for (key, value) in [
            ("mock", json!(true)),
            ("demo", json!(true)),
            ("device", json!("private-device")),
            ("device_fault", json!("cooldown")),
            ("diagnostic", Value::Null),
            ("cooldown_ms", json!(2500)),
            ("working_set", json!(true)),
        ] {
            data["state"][key] = value;
        }
        let mut ids = Instances::new();
        let mut snapshot = |v: &Value| project(&serde_json::to_vec(v).unwrap(), &mut ids).unwrap();
        let first = snapshot(&data);
        assert_eq!(first["instance_index"], 1);
        assert_eq!(first["output"]["mode"], "mock");
        assert!(first["output"]["usb_stage"].is_null());
        assert!(first["frame_timing"].is_null());
        assert!(first["daemon_resources"]["working_set_bytes"].is_null());
        assert_eq!(first["faults"]["cooldown_ms"], 2500);
        assert_eq!(first["faults"]["device_fault"], "cooldown");
        data["frame_timing"] = json!({"render":{"frame_no":41,"elapsed_us":0},"encode":null});
        assert_eq!(snapshot(&data)["instance_index"], 1);
        data["state"]["instance"] = "private-restarted".into();
        data["state"]["device_fault"] = "private-diagnostic".into();
        let after = snapshot(&data);
        assert_eq!(after["instance_index"], 2);
        assert_eq!(after["frame_timing"]["render"]["elapsed_us"], 0);
        assert!(after["frame_timing"]["encode"].is_null());
        assert_eq!(after["faults"]["device_fault"], "unrecognized");
        assert!(!after.to_string().contains("private"));
        data["state"]["mock"] = false.into();
        data["state"]["device_fault"] = "cooldown".into();
        for (label, expected) in [
            ("传输停止／冷却：private", "transfer_error_cooldown"),
            ("等待设备／冷却：private", "connect_error_cooldown"),
        ] {
            data["state"]["device"] = label.into();
            let result = snapshot(&data);
            assert_eq!(result["output"]["usb_stage"], expected);
            assert!(!result.to_string().contains("private"));
        }
    }

    #[test]
    fn never_export_untrusted_versions_or_malformed_numbers() {
        let mut data = fixture();
        for key in [
            "daemon_version",
            "daemon_build",
            "frame_no",
            "cpu",
            "effective_fps",
            "new_frame_fps",
        ] {
            data["state"][key] = "private".into();
        }
        let s = project(data.to_string().as_bytes(), &mut Instances::new()).unwrap();
        assert!(!s.to_string().contains("private"));
        assert!(s["daemon_version"].is_null());
        assert!(s["daemon_build"].is_null());
        assert!(s["output"]["frame_no"].is_null());
        assert!(counter(&json!(-1)).is_none());
        assert!(counter(&json!(u64::MAX)).is_some());
        assert!(counter(&json!(18_446_744_073_709_551_616.0)).is_none());
    }

    #[test]
    fn failures_do_not_include_diagnostics() {
        for (reply, category) in [
            (Ok((false, vec![])), "status_unavailable"),
            (
                Ok((false, br#"{"ok":false,"error":"private"}"#.to_vec())),
                "status_rejected",
            ),
            (
                Ok((true, br#"{"ok":true,"state":[]}"#.to_vec())),
                "invalid_status",
            ),
            (
                Err(io::Error::new(io::ErrorKind::TimedOut, "private")),
                "status_timeout",
            ),
            (Err(io::Error::other("private")), "status_could_not_start"),
        ] {
            assert_eq!(classify(reply, &mut Instances::new()), Err(category));
        }
    }

    #[test]
    fn partial_and_interrupted_reports_keep_prior_readings() {
        for (count, expected) in [(3, "interrupted"), (2, "partial")] {
            let mut replies = [Ok(json!({})), Err("status_timeout")].into_iter();
            let mut delays = Vec::new();
            let report = capture(count, 5, "local_ctl_status", |_, wait| {
                delays.push(wait.as_secs());
                replies.next()
            });
            assert_eq!(delays, &[0, 5, 5][..count as usize]);
            assert_eq!(report["result"], expected);
            assert_eq!(report["successful_samples"], 1);
            assert_eq!(report["samples"].as_array().unwrap().len(), 2);
        }
    }
}
