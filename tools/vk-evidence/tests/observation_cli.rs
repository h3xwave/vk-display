//! Synthetic worksheets and an observation of this test process only.
//! No USB, real daemon, installed service, or live operator records.

use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};

fn invoke(dir: &Path, code: i32, args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_vk-evidence"))
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap()
    );
    assert_eq!(out.status.code(), Some(code), "{args:?}: {text}");
    text
}

fn worksheet(dir: &Path, code: i32, args: &[&str]) -> String {
    let mut command = vec!["windows-acceptance"];
    command.extend_from_slice(args);
    invoke(dir, code, &command)
}

fn read(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

const FORM: &str = "本地记录.json";
const INIT: &[&str] = &["init", FORM, "--bench", "W11-A", "--build", "test-only"];

#[test]
fn init_never_overwrites_and_check_is_read_only() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    worksheet(root, 0, INIT);
    let prior = fs::read(root.join(FORM)).unwrap();
    assert!(worksheet(root, 2, INIT).contains("already exists"));
    let blocked = worksheet(root, 1, &["check", FORM]);
    assert!(blocked.contains("BLOCKED") && blocked.contains("Untested: identity"));
    assert_eq!(fs::read(root.join(FORM)).unwrap(), prior);
    assert_eq!(fs::read_dir(root).unwrap().count(), 1);
}

#[test]
fn complete_bom_manual_form_is_not_hardware_verification() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    worksheet(root, 0, INIT);
    let path = root.join(FORM);
    let mut form = read(&path);
    form["environment"] = json!({"date":"2026-02-11","windows":"Windows 11 x64",
        "os_build":"26100.1","driver":"libusb0 1.2.6.0","panel":"MCVKC03 360x960",
        "daemon_version":"test-only","studio_version":"test-only"});
    for (key, row) in form["cases"].as_object_mut().unwrap() {
        row["status"] = "已通过".into();
        row["source"] = "真机实测".into();
        row["observation"] = "synthetic-only".into();
        row["evidence"] = "FIXTURE-0".into();
        if row.get("observed_ms").is_some() {
            row["observed_ms"] = if key == "cooldown" {
                2500.into()
            } else {
                1.into()
            };
        }
    }
    fs::write(&path, format!("\u{feff}{form}")).unwrap();
    let complete = worksheet(root, 0, &["check", FORM]);
    assert!(
        complete.contains("reported passed by the operator") && complete.contains("No hardware")
    );
    assert!(!complete.contains("FIXTURE-0"));
    form["environment"]["panel"] = "unverified".into();
    fs::write(&path, form.to_string()).unwrap();
    assert!(worksheet(root, 1, &["check", FORM]).contains("environment: panel"));
    form["cases"]["owner"]["status"] = "失败".into();
    fs::write(&path, form.to_string()).unwrap();
    assert!(worksheet(root, 1, &["check", FORM]).contains("Failed: owner"));
    form["cases"]["identity"]["evidence"] = "".into();
    fs::write(&path, form.to_string()).unwrap();
    assert!(worksheet(root, 2, &["check", FORM]).contains("identity"));
}

#[test]
fn reject_malformed_and_nested_duplicate_fields() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for (bad, reason) in [
        ("{", "line 1"),
        (
            r#"{"cases":{"identity":{"status":"PRIVATE-FIXTURE","status":""}}}"#,
            "duplicate",
        ),
        (
            r#"{"cases":{"identity":{"status":"PRIVATE-FIXTURE","sta\u0074us":""}}}"#,
            "duplicate",
        ),
    ] {
        fs::write(root.join(FORM), bad).unwrap();
        let text = worksheet(root, 2, &["check", FORM]);
        assert!(text.contains(reason) && !text.contains("PRIVATE-FIXTURE"));
    }
}

#[test]
fn offline_replay_never_changes_source_or_worksheet_or_leaks_data() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    worksheet(root, 0, INIT);
    let prior = fs::read(root.join(FORM)).unwrap();
    let reply = json!({"ok":true,"state":{"mock":true,"demo":true,"black":false,
        "session_lock":{"blanked":true,"state":"unknown","session_id":"private-session"},
        "reading":{"music":{"title":"private-song"}}},"frame_timing":{"render":{"frame_no":21,"elapsed_us":0}}});
    let raw = reply.to_string();
    fs::write(root.join("reply.json"), &raw).unwrap();
    let args = ["sample", "out.json", "--from-json", "reply.json"];
    assert!(worksheet(root, 0, &args).contains("Manual hardware acceptance not evaluated"));
    let report = read(&root.join("out.json"));
    assert_eq!(report["schema"], "vk-display/status-snapshot/1");
    assert_eq!(report["source"], "replayed_reply");
    let snapshot = &report["samples"][0]["snapshot"];
    assert_eq!(snapshot["output"]["mode"], "mock");
    assert_eq!(snapshot["output"]["black"], false);
    assert_eq!(snapshot["output"]["manual_black"], false);
    assert_eq!(snapshot["output"]["session_blanked"], true);
    assert_eq!(snapshot["output"]["effective_software_black"], true);
    assert!(snapshot["frame_timing"]["encode"].is_null());
    assert!(!report.to_string().contains("private"));
    assert!(worksheet(root, 2, &args).contains("already exists"));
    assert_eq!(read(&root.join("out.json")), report);
    assert_eq!(fs::read(root.join(FORM)).unwrap(), prior);
    assert_eq!(fs::read_to_string(root.join("reply.json")).unwrap(), raw);
    assert!(worksheet(root, 1, &["check", FORM]).contains("BLOCKED"));
}

#[test]
fn replay_is_exclusive_and_invalid_payload_leaves_only_a_category() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("reply.json"), "private-invalid-json").unwrap();
    for flag in ["--config", "--samples", "--interval", "--daemon"] {
        worksheet(
            root,
            2,
            &["sample", FORM, "--from-json", "reply.json", flag, "2"],
        );
    }
    for (flag, value) in [
        ("--samples", "0"),
        ("--samples", "21"),
        ("--interval", "0"),
        ("--interval", "11"),
    ] {
        worksheet(
            root,
            2,
            &["sample", FORM, "--daemon", "vk-daemon.exe", flag, value],
        );
    }
    worksheet(root, 2, &["sample", FORM]);
    assert!(!root.join(FORM).exists());
    let result = worksheet(root, 1, &["sample", FORM, "--from-json", "reply.json"]);
    assert!(result.contains("unavailable"));
    let report = read(&root.join(FORM));
    assert_eq!(report["samples"][0]["status"], "invalid_status");
    assert!(!report.to_string().contains("private"));
}

#[test]
fn malformed_identifiers_and_output_names_do_not_create_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for name in ["report.txt", "report.json:extra.json"] {
        worksheet(
            root,
            2,
            &["init", name, "--bench", "W11-A", "--build", "test-only"],
        );
    }
    worksheet(
        root,
        2,
        &["init", FORM, "--bench", "bad/path", "--build", "test-only"],
    );
    assert_eq!(fs::read_dir(root).unwrap().count(), 0);
}

#[test]
fn followup_declarations_only_no_autofill_or_overwrite() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let path = root.join(FORM);
    worksheet(root, 0, &["init-followup", FORM]);
    let prior = fs::read(&path).unwrap();
    worksheet(root, 2, &["init-followup", FORM]);
    assert_eq!(fs::read(&path).unwrap(), prior);
    worksheet(root, 1, &["check-followup", FORM]);
    let mut form = read(&path);
    form["physical_vk03m"] = true.into();
    form["windows"] = "Windows 10 x64".into();
    for name in ["session_lock", "seven_day_soak"] {
        for (key, value) in form[name].as_object_mut().unwrap() {
            *value = match key.as_str() {
                "status" => "已通过".into(),
                "source" => "真机实测".into(),
                "elapsed_seconds" => 604800.into(),
                "write_errors" | "sleep_wake_events" | "hotplug_events" => 0.into(),
                _ => true.into(),
            }
        }
    }
    let text = format!("\u{feff}{form}");
    fs::write(&path, &text).unwrap();
    let result = worksheet(root, 0, &["check-followup", FORM]);
    assert!(result.contains("No hardware") && result.contains("Manual self-reports only"));
    assert_eq!(fs::read_to_string(&path).unwrap(), text);
    form["seven_day_soak"]["elapsed_seconds"] = 604799.into();
    fs::write(&path, form.to_string()).unwrap();
    assert!(worksheet(root, 1, &["check-followup", FORM]).contains("604800"));
}

#[test]
fn duplicate_or_oversize_followup_is_not_echoed() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for bad in [
        r#"{"schema":"PRIVATE-FIXTURE","schema":"duplicate"}"#.to_owned(),
        format!("PRIVATE-FIXTURE{}", " ".repeat(8192)),
    ] {
        fs::write(root.join(FORM), bad).unwrap();
        let output = worksheet(root, 2, &["check-followup", FORM]);
        assert!(!output.contains("PRIVATE-FIXTURE"));
    }
}

#[test]
fn soak_requires_distinct_pids_valid_intervals_and_new_jsonl_path() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for flags in [
        "--daemon-pid 0",
        "--daemon-pid 4294967297",
        "--daemon-pid 1 --studio-pid 1",
        "--daemon-pid 1 --interval 0",
        "--daemon-pid 1 --interval 2",
    ] {
        let mut args = vec!["sample-soak", "--seconds", "1", "--output", "unused.jsonl"];
        args.extend(flags.split_ascii_whitespace());
        invoke(root, 2, &args);
    }
    let text = invoke(
        root,
        2,
        &[
            "sample-soak",
            "--daemon-pid",
            "1",
            "--seconds",
            "1",
            "--output",
            "report.txt",
        ],
    );
    assert!(text.contains("choose a new .jsonl file"));
    assert_eq!(fs::read_dir(root).unwrap().count(), 0);
}

#[test]
#[cfg(any(windows, target_os = "linux"))]
fn soak_observes_only_this_test_and_preserves_existing_output() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let own_pid = std::process::id().to_string();
    let args = [
        "sample-soak",
        "--daemon-pid",
        &own_pid,
        "--seconds",
        "1",
        "--output",
        "local.jsonl",
    ];
    let result = Command::new(env!("CARGO_BIN_EXE_vk-evidence"))
        .current_dir(root)
        .args(args)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let data = fs::read_to_string(root.join("local.jsonl")).unwrap();
    assert!(!data.contains("\"pid\"") && !data.contains("observation_cli"));
    let report: Value = serde_json::from_str(data.lines().last().unwrap()).unwrap();
    assert_eq!(
        report,
        serde_json::from_slice::<Value>(&result.stdout).unwrap()
    );
    assert_eq!(report["status"], "complete");
    assert_eq!(report["samples"], 2);
    assert!((1.0..2.0).contains(&report["actual_seconds"].as_f64().unwrap()));
    let stats = &report["per_process"]["daemon"];
    assert!(stats["peak_working_set_bytes"].as_u64().unwrap() > 0);
    assert_eq!(stats["peak_handles"].is_null(), !cfg!(windows));
    invoke(root, 2, &args);
    assert_eq!(fs::read_to_string(root.join("local.jsonl")).unwrap(), data);
}
