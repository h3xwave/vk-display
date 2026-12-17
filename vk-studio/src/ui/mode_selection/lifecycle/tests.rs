use super::*;

#[test]
fn confirmed_mode_alone_cannot_claim_monitoring_and_admission_is_once() {
    let pending = Lease::default();
    let mut panel = Panel::new(pending.clone());
    panel.started(true);
    assert!(matches!(panel.stage, Stage::StartUnconfirmed));
    let first = Observation::new(pending.clone());
    assert_eq!(first.is_some(), SUPPORTED);
    assert!(Observation::new(pending).is_none());
}

#[test]
fn panel_does_not_accept_a_late_or_different_session_report() {
    let old = Lease::default();
    let current = Lease::default();
    let mut panel = Panel::new(current.clone());
    assert!(current.enroll());
    panel.started(true);
    panel.complete(Report {
        lease: old,
        conclusion: Conclusion::ReportedPanic,
    });
    assert!(matches!(panel.stage, Stage::Watching));
    panel.stop(StopReason::Maintenance);
    panel.complete(Report {
        lease: current,
        conclusion: Conclusion::ReportedPanic,
    });
    assert!(matches!(panel.stage, Stage::Watching));
}

#[cfg(target_os = "linux")]
mod actual_child {
    use super::*;
    use std::process::{Command, Stdio};

    const INSTANCE: &str = "000102030405060708090a0b0c0d0e0f";

    fn fixture(bytes: &str, code: u8) -> Child {
        Command::new("/bin/sh")
            .args([
                "-c",
                "printf '%s' \"$1\"; exit \"$2\"",
                "output-fixture",
                bytes,
                &code.to_string(),
            ])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap()
    }

    fn observe(bytes: &str, code: u8) -> Conclusion {
        let mut child = fixture(bytes, code);
        child.wait().unwrap();
        let mut observer = Observation::new(Lease::default()).unwrap();
        let (report, done) = observer.poll(&mut child, INSTANCE, true);
        assert!(done);
        report.unwrap().conclusion
    }

    #[test]
    fn a_real_child_requires_both_the_exact_report_and_its_exit_code() {
        let expected = String::from_utf8(panic_receipt(INSTANCE).unwrap().to_vec()).unwrap();
        let other = String::from_utf8(panic_receipt(&"5".repeat(32)).unwrap().to_vec()).unwrap();
        assert_eq!(observe(&expected, PANIC_CODE), Conclusion::ReportedPanic);
        assert_eq!(observe("", PANIC_CODE), Conclusion::UnknownExit);
        assert_eq!(observe(&other, PANIC_CODE), Conclusion::UnknownExit);
        assert_eq!(
            observe(&expected[..expected.len() - 1], PANIC_CODE),
            Conclusion::UnknownExit
        );
        assert_eq!(
            observe(&format!("{expected}extra"), PANIC_CODE),
            Conclusion::UnknownExit
        );
        assert_eq!(observe(&expected, 2), Conclusion::UnknownExit);
        assert_eq!(observe("", 2), Conclusion::UnknownExit);
        assert_eq!(observe("", 0), Conclusion::NormalExit);
    }

    #[test]
    fn a_running_child_or_different_profile_cannot_prove_a_crash() {
        let mut child = Command::new("/bin/sh")
            .args(["-c", "read -r line; exit 0"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let lifetime = child.stdin.take().unwrap();
        let mut observer = Observation::new(Lease::default()).unwrap();
        let (visible, done) = observer.poll(&mut child, INSTANCE, true);
        assert!(visible.is_none() && !done);
        let (visible, done) = observer.poll(&mut child, INSTANCE, false);
        assert!(done && visible.is_none());
        assert_eq!(
            observer.policy.status(),
            Status::Stopped(StopReason::UnownedOrUnknownBackend)
        );
        drop(lifetime);
        assert!(child.wait().unwrap().success());
    }

    #[test]
    fn maintenance_user_quit_window_close_and_opt_out_cancel_before_reading() {
        for reason in [
            StopReason::Maintenance,
            StopReason::UserQuit,
            StopReason::StudioExit,
            StopReason::OptedOut,
        ] {
            let lease = Lease::default();
            let mut observer = Observation::new(lease.clone()).unwrap();
            lease.stop(reason);
            let expected = String::from_utf8(panic_receipt(INSTANCE).unwrap().to_vec()).unwrap();
            let mut child = fixture(&expected, PANIC_CODE);
            child.wait().unwrap();
            let (report, done) = observer.poll(&mut child, INSTANCE, true);
            assert!(done && report.is_none());
            assert_eq!(observer.policy.status(), Status::Stopped(reason));
        }
    }
}
