//! CLI tests read only local fixture bytes. No installer or signer is executed.
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

const SETUP: &str = "vk-display-v0.2.0-windows-x64-setup.exe";
const ZIP: &str = "vk-display-v0.2.0-windows-x64-portable.zip";
const NOTES: &str = "RELEASE_NOTES.md";
const SUMS: &str = "SHA256SUMS";
const TOOL: &str = env!("CARGO_BIN_EXE_vk-packaging");

fn listed(name: &str, bytes: &[u8]) -> String {
    format!("{:x}  {name}\n", Sha256::digest(bytes))
}
fn write_manifest(path: &Path) -> String {
    let text: String = [SETUP, ZIP, NOTES]
        .iter()
        .map(|n| listed(n, &fs::read(path.join(n)).unwrap()))
        .collect();
    fs::write(path.join(SUMS), &text).unwrap();
    text
}
fn fixture() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join(SETUP), "non-executable setup fixture").unwrap();
    fs::write(tmp.path().join(ZIP), "portable bytes").unwrap();
    fs::write(
        tmp.path().join(NOTES),
        "# VK Display v0.2.0\r\n\r\nSynthetic note, not a release result.\r\n",
    )
    .unwrap();
    write_manifest(tmp.path());
    tmp
}
fn run(path: &Path, tag: &str, code: i32) -> Output {
    let result = Command::new(TOOL)
        .args(["release-materials", "--version", tag, "--directory"])
        .arg(path)
        .output()
        .unwrap();
    assert_eq!(
        result.status.code(),
        Some(code),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    result
}
fn sidecar(path: &Path) -> PathBuf {
    path.join(format!("{ZIP}.sha256"))
}

#[test]
fn materials_match_but_do_not_attest_or_mutate() {
    let tmp = fixture();
    let dir = tmp.path();
    fs::write(sidecar(dir), listed(ZIP, b"portable bytes")).unwrap();
    fs::write(dir.join("SIGNED.txt"), "irrelevant claim").unwrap();
    let sample = || {
        let mut items: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .map(|item| {
                let path = item.unwrap().path();
                (
                    path.clone(),
                    fs::read(&path).unwrap(),
                    path.metadata().unwrap().modified().unwrap(),
                )
            })
            .collect();
        items.sort();
        items
    };
    let before = sample();
    let out = String::from_utf8(run(dir, "0.2.0", 0).stdout).unwrap();
    assert_eq!(sample(), before);
    assert!(out.contains("hashes matched: 3; sidecars matched: 1"));
    assert!(!out.contains("Synthetic note"));
    for name in ["SIGNING", "CI", "NATIVE ACCEPTANCE"] {
        assert!(out.contains(&format!("{name}: UNVERIFIED")))
    }
    assert!(out.contains("No release approval"));
}
#[test]
fn checker_writes_nothing_to_its_own_directory() {
    let tmp = fixture();
    let tool = fs::canonicalize(TOOL).unwrap();
    // Stage the alias on the same filesystem as the built binary. On Unix
    // hard-linking an already closed executable avoids ETXTBSY from executing
    // a fresh writable copy while the test suite starts other processes.
    let dir = tempfile::tempdir_in(tool.parent().unwrap()).unwrap();
    let exe = dir
        .path()
        .join(format!("vk-packaging{}", std::env::consts::EXE_SUFFIX));
    #[cfg(unix)]
    fs::hard_link(&tool, &exe).unwrap();
    #[cfg(not(unix))]
    fs::copy(&tool, &exe).unwrap();
    let result = Command::new(exe)
        .args(["release-materials", "--version", "v0.2.0", "--directory"])
        .arg(tmp.path())
        .output()
        .unwrap();
    assert!(result.status.success());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}
#[test]
fn sidecar_is_optional_but_does_not_replace_root_list() {
    let tmp = fixture();
    let dir = tmp.path();
    let result = run(dir, "v0.2.0", 0);
    assert!(String::from_utf8_lossy(&result.stdout).contains("sidecars matched: 0"));
    fs::rename(dir.join(SUMS), dir.join("SHA256SUMS.txt")).unwrap();
    fs::write(sidecar(dir), listed(ZIP, b"portable bytes")).unwrap();
    let result = run(dir, "v0.2.0", 1);
    assert!(String::from_utf8_lossy(&result.stderr).contains(SUMS));
    assert!(String::from_utf8_lossy(&result.stdout).contains("UNVERIFIED"));
}
#[test]
fn rehash_detects_wrong_sidecar_and_same_size_change() {
    let tmp = fixture();
    let dir = tmp.path();
    for text in [
        listed(SETUP, b"non-executable setup fixture"),
        listed(ZIP, b"wrong"),
    ] {
        fs::write(sidecar(dir), text).unwrap();
        run(dir, "v0.2.0", 1);
    }
    fs::write(sidecar(dir), listed(ZIP, b"portable bytes")).unwrap();
    fs::write(dir.join(ZIP), "Portable bytes").unwrap();
    run(dir, "v0.2.0", 1);
}
#[test]
fn unlisted_content_is_not_requested_or_reported() {
    let tmp = fixture();
    let dir = tmp.path();
    let valid = write_manifest(dir);
    for bad in [
        format!("{valid}{}", listed(ZIP, b"portable bytes")),
        format!("{valid}{}", listed("must-not-be-read.key", b"irrelevant")),
        format!("{valid}not a checksum\n"),
        listed(SETUP, b"non-executable setup fixture"),
    ] {
        fs::write(dir.join(SUMS), bad).unwrap();
        let result = run(dir, "0.2.0", 1);
        assert!(!String::from_utf8_lossy(&result.stdout).contains("must-not-be-read"));
        assert!(!String::from_utf8_lossy(&result.stderr).contains("must-not-be-read"));
    }
}
#[test]
fn checks_heading_and_body_even_when_hash_matches() {
    let tmp = fixture();
    let dir = tmp.path();
    for bad in ["# VK Display v0.1.9\nValid body\n", "# VK Display v0.2.0\n"] {
        fs::write(dir.join(NOTES), bad).unwrap();
        write_manifest(dir);
        run(dir, "0.2.0", 1);
    }
}
#[test]
fn filenames_and_explicit_versions_are_exact() {
    let tmp = fixture();
    let dir = tmp.path();
    fs::rename(dir.join(SETUP), dir.join(SETUP.to_ascii_uppercase())).unwrap();
    run(dir, "v0.2.0", 1);
    run(dir, "v0.3.0", 1);
    for bad in ["latest", "v00.1.0", "0.2.0-rc.01", "0.2", "0.2.0-v..2"] {
        run(dir, bad, 2);
    }
    run(dir, "0.2.0-rc.1+test", 1);
}
#[test]
fn symlinked_material_is_not_followed() {
    let tmp = fixture();
    let dir = tmp.path();
    fs::rename(dir.join(SETUP), dir.join("fixture")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(dir.join("fixture"), dir.join(SETUP)).unwrap();
    #[cfg(windows)]
    if std::os::windows::fs::symlink_file(dir.join("fixture"), dir.join(SETUP)).is_err() {
        return;
    }
    run(dir, "v0.2.0", 2);
}
#[test]
fn portable_recheck_writes_ci_name_only_after_success() {
    let tmp = fixture();
    let dir = tmp.path();
    let out = dir.join("ci-output");
    let call = || {
        Command::new(TOOL)
            .args(["verify-portable", "--output-dir"])
            .arg(dir)
            .arg("--github-output")
            .arg(&out)
            .output()
            .unwrap()
    };
    assert!(!call().status.success());
    assert!(!out.exists());
    fs::write(sidecar(dir), listed(ZIP, b"portable bytes")).unwrap();
    assert!(call().status.success());
    let text = format!("zip={ZIP}\n");
    assert_eq!(fs::read_to_string(&out).unwrap(), text);
    fs::write(
        dir.join("vk-display-v0.3.0-windows-x64-portable.zip"),
        "other",
    )
    .unwrap();
    assert!(!call().status.success());
    assert_eq!(fs::read_to_string(out).unwrap(), text);
}
