#![cfg(windows)]
// Exercise only the metadata preflight against disposable files; no installer.
#[test]
fn three_cli_states_are_read_only() {
    let folder = tempfile::tempdir().unwrap();
    let target = folder.path().join("VK Portable");
    let profile = folder.path().join("Profile");
    let run = |mode: &str, code: i32, label: &str| {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_vk-packaging"))
            .args(["upgrade-preflight", "--mode", mode, "--target"])
            .arg(&target)
            .env("APPDATA", &profile)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(code), "{out:?}");
        assert!(String::from_utf8(out.stdout).unwrap().starts_with(label));
    };
    run("portable", 0, "CLEAR:");
    assert!(!target.exists());
    std::fs::create_dir(&target).unwrap();
    run("portable", 0, "CLEAR:");
    let names = [
        "vk-daemon.exe",
        "vk-studio.exe",
        "portable.flag",
        "config.toml",
    ];
    for name in names {
        std::fs::write(target.join(name), b"fixture").unwrap();
    }
    let snapshot = || {
        names.map(|name| {
            let p = target.join(name);
            (
                std::fs::read(&p).unwrap(),
                p.metadata().unwrap().modified().unwrap(),
            )
        })
    };
    let before = snapshot();
    run("portable", 1, "REVIEW:");
    run("installed", 2, "BLOCKED:");
    assert_eq!(before, snapshot());
    assert!(!profile.exists());
}
