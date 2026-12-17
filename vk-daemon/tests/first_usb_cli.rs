//! Public entry points, with no device enumeration or access in any test.
use std::{fs, path::PathBuf, process::Command};
use vk_core::usb_onboarding::{Blocker, Check, Target, now_ms, read_check};

struct Scratch(PathBuf);
impl Scratch {
    fn empty() -> Self {
        let p = std::env::temp_dir().join(format!(
            "vk-first-usb-test-{}",
            vk_core::config::random_id().unwrap()
        ));
        fs::create_dir(&p).unwrap();
        Self(p)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn stale_confirmation_or_a_mock_mixed_with_usb_never_reaches_the_profile() {
    let root = Scratch::empty();
    let path = root.0.join("scoped.toml");
    for (issued_ms, mixed) in [(0, false), (now_ms().unwrap(), true)] {
        let mut daemon = Command::new(env!("CARGO_BIN_EXE_vk-daemon"));
        daemon.args(["serve", "--config"]).arg(&path).arg("--usb");
        if mixed {
            daemon.arg("--demo");
        }
        let result = daemon
            .arg("--studio-usb-confirmed")
            .arg(Target::from_hash(76).to_string())
            .arg("98".repeat(16))
            .arg(issued_ms.to_string())
            .output()
            .unwrap();
        assert!(!result.status.success());
        assert_eq!(
            read_check(&result.stdout[..]),
            Ok(Check::Blocked {
                reason: Blocker::RecheckRequired,
            })
        );
        assert_eq!(fs::read_dir(&root.0).unwrap().count(), 0);
    }
}

#[cfg(not(windows))]
#[test]
fn linux_preflight_reports_unsupported_without_creating_a_profile() {
    let root = Scratch::empty();
    let result = Command::new(env!("CARGO_BIN_EXE_vk-daemon"))
        .arg("usb-preflight")
        .current_dir(&root.0)
        .output()
        .unwrap();
    assert!(result.status.success());
    assert_eq!(
        read_check(&result.stdout[..]),
        Ok(Check::Blocked {
            reason: Blocker::Unsupported,
        })
    );
    assert_eq!(fs::read_dir(&root.0).unwrap().count(), 0);
}
