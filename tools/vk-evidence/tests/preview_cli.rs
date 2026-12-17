use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn run(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_vk-evidence"))
        .current_dir(root)
        .args(args)
        .output()
        .unwrap()
}

fn fixture(root: &Path, name: &str) {
    fs::create_dir(root.join(name)).unwrap();
    fs::write(root.join(name).join("vk-daemon"), name).unwrap();
    let data = json!({
        "schema":2,"platform":"linux","mode":"isolated mock","cpu_scope":"logical cores",
        "working_set":"Linux RSS","latency_scope":"IPC to framebuffer","latency_poll_ms":5,
        "harness_sha256":"1".repeat(64),"workload_config_sha256":"0".repeat(64),
        "binary_sha256":{"vk-daemon":format!("{:x}", Sha256::digest(name.as_bytes()))},
        "settings":{"seconds":2,"warmup":1,"edits":20,"daemon_only":true},
        "environment":{"context":"test-fixture","build_profile":"release","os_release":"fixture",
            "architecture":"test","logical_cpus":4,"display":"none","software_gl":false},
        "daemon_idle":{"actual_seconds":2.1,"samples":9,"logical_cpus":4,
            "per_process":{"daemon":{"avg_cpu_pct_of_one_core":2,"peak_working_set_bytes":3145728}},
            "peak_combined_working_set_bytes":3145728},
        "edit_to_observable_framebuffer":{"samples_ms":vec![2;20],"p95_ms":2}
    });
    fs::write(root.join(format!("{name}.json")), data.to_string()).unwrap();
}

#[test]
fn comparison_checks_inputs_before_writing_and_refuses_overwrite() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fixture(root, "before");
    fixture(root, "after");
    let args = [
        "measure-preview",
        "compare",
        "before.json",
        "after.json",
        "--before-bin",
        "before",
        "--after-bin",
        "after",
        "--output",
        "comparison.md",
    ];
    let result = run(root, &args);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(result.stdout.is_ascii());
    let output = String::from_utf8(result.stdout).unwrap();
    assert!(output.contains("Local binaries verified."));
    assert!(output.contains("daemon only; no Studio window"));
    assert_eq!(
        output,
        fs::read_to_string(root.join("comparison.md")).unwrap()
    );
    let repeated = run(root, &args);
    assert_eq!(repeated.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&repeated.stderr).contains("cannot create"));
    fs::write(root.join("after/vk-daemon"), "changed binary").unwrap();
    let mismatch = run(root, &args);
    assert_eq!(mismatch.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&mismatch.stderr).contains("do not match the recorded"));
    let report = root.join("after.json");
    let mut incomplete: Value = serde_json::from_slice(&fs::read(&report).unwrap()).unwrap();
    incomplete["environment"]
        .as_object_mut()
        .unwrap()
        .remove("architecture");
    fs::write(&report, incomplete.to_string()).unwrap();
    let rejected = run(root, &args);
    assert_eq!(rejected.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&rejected.stderr)
            .contains("incomplete report: missing 'architecture'")
    );
    assert_eq!(
        output,
        fs::read_to_string(root.join("comparison.md")).unwrap()
    );
}

#[test]
fn incomplete_binary_pair_does_not_create_report() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for name in ["before", "after"] {
        fixture(root, name);
    }
    let result = run(
        root,
        &[
            "measure-preview",
            "compare",
            "before.json",
            "after.json",
            "--after-bin",
            "after",
            "--output",
            "invalid.md",
        ],
    );
    assert_eq!(result.status.code(), Some(2));
    assert!(!root.join("invalid.md").exists());
}

#[test]
fn usage_and_bounds_without_launching_children() {
    let tmp = tempfile::tempdir().unwrap();
    for command in [
        "check-wire",
        "measure-preview",
        "mock-e2e",
        "sample-soak",
        "windows-acceptance",
    ] {
        let help = run(tmp.path(), &[command, "--help"]);
        assert!(
            help.status.success() && !help.stdout.is_empty(),
            "{command}: {}",
            String::from_utf8_lossy(&help.stderr)
        );
    }
    for (flag, value) in [
        ("--seconds", "NaN"),
        ("--edits", "19"),
        ("--warmup", "61"),
        ("--context", "illegal label"),
        ("--build-profile", "unset"),
    ] {
        let invalid = run(
            tmp.path(),
            &[
                "measure-preview",
                "--bin",
                ".",
                flag,
                value,
                "--daemon-only",
            ],
        );
        assert_eq!(invalid.status.code(), Some(2));
    }
    let conflict = run(
        tmp.path(),
        &["mock-e2e", "--bin", ".", "--daemon-only", "--gui"],
    );
    assert_eq!(conflict.status.code(), Some(2));
}
