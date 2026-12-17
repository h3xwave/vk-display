//! Allowlisted JSON for a user-initiated, local diagnostic export.
//!
//! Capture once, preview the complete JSON, then save those same bytes only
//! after the user chooses to export. Label `output_policy` as the requested
//! output state, not physical screen feedback. Capture and encoding read no
//! files, enumerate no devices and never serialize a complete IPC state.
use crate::{
    HEIGHT, WIDTH,
    ipc::{CheckLevel, State},
};
use serde::Serialize;

mod bundle;
pub mod context;

const PUBLIC_STUDIO_VERSION: &str = concat!(
    env!("CARGO_PKG_VERSION_MAJOR"),
    ".",
    env!("CARGO_PKG_VERSION_MINOR"),
    ".",
    env!("CARGO_PKG_VERSION_PATCH"),
);

#[derive(Debug, Serialize)]
pub struct DiagnosticSnapshot {
    schema_version: u8,
    studio_version: &'static str,
    daemon_connected: bool,
    supported_display: SupportedDisplay,
    #[serde(skip_serializing_if = "Option::is_none")]
    backend: Option<Backend>,
}

impl DiagnosticSnapshot {
    /// Capture only a current daemon status. A cached status from a disconnected
    /// backend is deliberately ignored.
    pub fn capture(online: bool, last_status: Option<&State>) -> Self {
        let backend = last_status.filter(|_| online).map(Backend::capture);
        Self {
            schema_version: 1,
            studio_version: PUBLIC_STUDIO_VERSION,
            daemon_connected: backend.is_some(),
            supported_display: SupportedDisplay {
                landscape_pixels: [WIDTH, HEIGHT],
                usb_controller_family: "MS9132",
            },
            backend,
        }
    }

    /// Format the whole export as plain JSON, suitable for in-app preview.
    pub fn to_pretty_json(&self) -> serde_json::Result<String> {
        serde_json::to_string_pretty(self)
    }
    /// Save this frozen snapshot and a static contents list as a bounded,
    /// user-initiated local ZIP. Neither an existing file nor a linked
    /// parent is used as an output location.
    pub fn save_zip(&self, destination: &std::path::Path) -> std::io::Result<()> {
        bundle::save(self, destination)
    }

    /// Save the frozen snapshot with explicitly approved event counts. No
    /// underlying events, timestamps or additional configuration are included.
    pub fn save_zip_with_context(
        &self,
        destination: &std::path::Path,
        counts: context::RecentEventCounts,
    ) -> std::io::Result<()> {
        bundle::save_with_context(self, destination, counts)
    }
}

#[derive(Debug, Serialize)]
struct SupportedDisplay {
    landscape_pixels: [usize; 2],
    /// App support, not a claim about the hardware connected to this machine.
    usb_controller_family: &'static str,
}

#[derive(Debug, Serialize)]
struct Backend {
    /// Relative to the public Studio release; never the raw daemon string.
    version_status: VersionStatus,
    mode: BackendMode,
    /// Requested output state; not a physical screen readback.
    output_policy: OutputPolicy,
    sample: Sample,
    #[serde(skip_serializing_if = "Option::is_none")]
    submitted_fps: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    rendered_fps: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    device_fault: Option<DeviceFault>,
    checks: Checks,
}

impl Backend {
    fn capture(state: &State) -> Self {
        let rendered_fps = state.new_frame_fps.and_then(reported_fps);
        // Both rates are sampled together in current daemons. A zero without
        // a render sample is also the initial/default submission sentinel.
        // Older daemons can still provide a useful nonzero submission rate.
        let submitted_fps = reported_fps(state.effective_fps)
            .filter(|_| state.effective_fps > 0.0 || rendered_fps.is_some());
        Self {
            version_status: VersionStatus::from_wire(state.daemon_version.as_deref()),
            mode: if state.demo {
                BackendMode::Sample
            } else if state.mock {
                BackendMode::Simulation
            } else {
                BackendMode::Usb
            },
            output_policy: if state.output_is_black() {
                OutputPolicy::Black
            } else if state.paused {
                OutputPolicy::Paused
            } else {
                OutputPolicy::Enabled
            },
            sample: if state.sample_stale {
                Sample::Stale
            } else if state.sample_age_ms.is_some() {
                Sample::Recent
            } else {
                Sample::Unknown
            },
            submitted_fps,
            rendered_fps,
            device_fault: state.device_fault.as_deref().map(DeviceFault::from_code),
            checks: Checks {
                usb_inventory: state.doctor.levels.usb,
                output_driver: state.doctor.levels.bulk,
                companion_conflict: state.doctor.levels.official,
                descriptor: state.doctor.levels.descriptor,
            },
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum BackendMode {
    Sample,
    Simulation,
    Usb,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum OutputPolicy {
    Black,
    Paused,
    Enabled,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum Sample {
    Stale,
    Recent,
    Unknown,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum DeviceFault {
    Busy,
    Unavailable,
    Cooldown,
    Blocked,
    WorkerStopped,
    Unknown,
}

impl DeviceFault {
    fn from_code(code: &str) -> Self {
        match code {
            "busy" => Self::Busy,
            "unavailable" => Self::Unavailable,
            "cooldown" => Self::Cooldown,
            "blocked" => Self::Blocked,
            "worker_stopped" => Self::WorkerStopped,
            _ => Self::Unknown,
        }
    }
}

#[derive(Debug, Serialize)]
struct Checks {
    usb_inventory: CheckLevel,
    output_driver: CheckLevel,
    companion_conflict: CheckLevel,
    descriptor: CheckLevel,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum VersionStatus {
    MatchesStudio,
    Different,
    Unknown,
}

impl VersionStatus {
    fn from_wire(version: Option<&str>) -> Self {
        let Some(version) = version else {
            return Self::Unknown;
        };
        if version == PUBLIC_STUDIO_VERSION {
            return Self::MatchesStudio;
        }
        let mut fields = version.split('.');
        let canonical_number = |field: &str| {
            !field.is_empty()
                && (field.len() == 1 || !field.starts_with('0'))
                && field.bytes().all(|byte| byte.is_ascii_digit())
                && field.parse::<u64>().is_ok()
        };
        if (0..3).all(|_| fields.next().is_some_and(canonical_number)) && fields.next().is_none() {
            Self::Different
        } else {
            Self::Unknown
        }
    }
}

fn reported_fps(value: f32) -> Option<f32> {
    // Keep the daemon's observed rate, not frame timestamps or frame counts.
    // A slow but active stream is distinct from a measured zero.
    if !(0.0..=1_000.0).contains(&value) {
        return None;
    }
    if value == 0.0 {
        return Some(0.0);
    }
    let rounded = (value * 10.0).round() / 10.0;
    Some(if rounded == 0.0 { value } else { rounded })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        config::Config,
        ipc::{Doctor, DoctorLevels},
        monitor::Reading,
    };
    use serde_json::{Value, json};

    #[test]
    fn usb_host_rate_from_older_state_is_absent_and_measured_zero_is_not() {
        let mut value = serde_json::to_value(state()).unwrap();
        assert!(value.get("usb_host_submit_fps").is_none());
        let older: State = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(older.usb_host_submit_fps, None);
        assert_eq!(older.effective_fps, 29.987);
        value["usb_host_submit_fps"] = serde_json::json!(0.);
        let measured: State = serde_json::from_value(value).unwrap();
        assert_eq!(measured.usb_host_submit_fps, Some(0.));
        assert_eq!(
            serde_json::to_value(measured).unwrap()["usb_host_submit_fps"],
            0.
        );
    }

    fn state() -> State {
        State {
            daemon_version: Some(PUBLIC_STUDIO_VERSION.into()),
            daemon_build: None,
            instance: String::new(),
            revision: 1,
            persisted: true,
            config: Config::default(),
            reading: Reading::default(),
            device: String::new(),
            frame_no: 1,
            page_rotation: None,
            app_pages_ready: None,
            banner_supported: false,
            volume_banner_supported: false,
            output_route_banner_supported: false,
            paused: false,
            black: false,
            session_lock: None,
            sleep_blanked: None,
            demo: false,
            mock: true,
            diagnostic: None,
            doctor: Doctor {
                levels: DoctorLevels {
                    usb: CheckLevel::Ready,
                    bulk: CheckLevel::Blocked,
                    official: CheckLevel::Attention,
                    descriptor: CheckLevel::Pending,
                },
                ..Doctor::default()
            },
            working_set: None,
            cpu: None,
            effective_fps: 29.987,
            new_frame_fps: Some(0.0),
            usb_host_submit_fps: None,
            sample_age_ms: Some(18),
            sample_stale: false,
            hwinfo_issue: None,
            lhm_issue: None,
            device_fault: None,
            cooldown_ms: None,
            autostart: None,
            autostart_guarded: false,
            autostart_pending: false,
            autostart_error: None,
            media_controls: None,
            number_input: None,
            number_pair_input: None,
            output_spectrum_permission: None,
            text_font: None,
            local_json_configured: None,
        }
    }

    fn read(snapshot: DiagnosticSnapshot) -> Value {
        serde_json::from_str(&snapshot.to_pretty_json().unwrap()).unwrap()
    }

    #[test]
    fn volume_banner_capability_is_optional_and_does_not_change_the_diagnostic_export() {
        let mut status = state();
        let without = serde_json::to_value(&status).unwrap();
        assert!(without.get("volume_banner_supported").is_none());
        assert!(without.get("output_route_banner_supported").is_none());
        assert!(
            !serde_json::from_value::<State>(without)
                .unwrap()
                .volume_banner_supported
        );
        let diagnostic = read(DiagnosticSnapshot::capture(true, Some(&status)));
        status.volume_banner_supported = true;
        status.output_route_banner_supported = true;
        let with = serde_json::to_value(&status).unwrap();
        assert_eq!(with["volume_banner_supported"], Value::Bool(true));
        assert_eq!(with["output_route_banner_supported"], Value::Bool(true));
        assert_eq!(
            read(DiagnosticSnapshot::capture(true, Some(&status))),
            diagnostic
        );
    }

    #[test]
    fn entire_export_matches_the_allowlist() {
        assert_eq!(
            read(DiagnosticSnapshot::capture(true, Some(&state()))),
            json!({
                "schema_version": 1,
                "studio_version": PUBLIC_STUDIO_VERSION,
                "daemon_connected": true,
                "supported_display": {
                    "landscape_pixels": [960, 360],
                    "usb_controller_family": "MS9132"
                },
                "backend": {
                    "version_status": "matches_studio",
                    "mode": "simulation",
                    "output_policy": "enabled",
                    "sample": "recent",
                    "submitted_fps": 30.0,
                    "rendered_fps": 0.0,
                    "checks": {
                        "usb_inventory": "ready",
                        "output_driver": "blocked",
                        "companion_conflict": "attention",
                        "descriptor": "pending"
                    }
                }
            })
        );
    }

    #[test]
    fn changing_identifying_or_private_values_leaves_the_export_identical() {
        let mut host = state();
        let expected = DiagnosticSnapshot::capture(true, Some(&host))
            .to_pretty_json()
            .unwrap();
        host.config.background.path = "C:/Users/DiagnoseMe/work.jpg".into();
        host.instance = "machine-id-DiagnoseMe".into();
        host.revision = 7777;
        host.frame_no = 8888;
        host.daemon_build = Some("local-build-DiagnoseMe".into());
        host.device = "USB\\SERIAL-DiagnoseMe".into();
        host.reading.cpu_name = "private-sensor-DiagnoseMe".into();
        host.reading.down = Some(123_456_123);
        host.diagnostic = Some("logs at 192.168.123.111 DiagnoseMe".into());
        host.autostart_error = Some("C:/Users/DiagnoseMe".into());
        host.doctor.usb = "USB descriptor DiagnoseMe".into();
        host.doctor.bulk = "driver path DiagnoseMe".into();
        host.doctor.official = "program name DiagnoseMe".into();
        host.doctor.descriptor = "USB device serial DiagnoseMe".into();
        host.doctor.connection_evidence =
            Some(crate::ipc::ConnectionEvidence::OfficialProcessObserved);
        host.hwinfo_issue = Some(crate::monitor::HwinfoIssue::SampleExpired);
        host.lhm_issue = Some(crate::monitor::LhmIssue::ResponseUnusable);
        host.working_set = Some(12_345_678);
        host.cpu = Some(18.5);
        assert_eq!(
            DiagnosticSnapshot::capture(true, Some(&host))
                .to_pretty_json()
                .unwrap(),
            expected
        );
    }

    #[test]
    fn offline_ignores_old_backend_status_and_missing_status_stays_offline() {
        let offline = read(DiagnosticSnapshot::capture(false, Some(&state())));
        assert_eq!(
            offline,
            json!({
                "schema_version": 1,
                "studio_version": PUBLIC_STUDIO_VERSION,
                "daemon_connected": false,
                "supported_display": {
                    "landscape_pixels": [960, 360],
                    "usb_controller_family": "MS9132"
                }
            })
        );
        assert_eq!(read(DiagnosticSnapshot::capture(true, None)), offline);
    }

    #[test]
    fn malformed_versions_untrusted_codes_and_bad_fps_never_escape() {
        let mut state = state();
        state.daemon_version = Some("0.1.1 C:/Users/DiagnoseMe".into());
        state.device_fault = Some("serial-DiagnoseMe".into());
        state.effective_fps = f32::NAN;
        state.new_frame_fps = Some(f32::INFINITY);
        state.paused = true;
        state.black = true;
        state.demo = true;
        state.sample_stale = true;
        let result = read(DiagnosticSnapshot::capture(true, Some(&state)));
        let backend = &result["backend"];
        assert_eq!(backend["version_status"], "unknown");
        assert_eq!(backend["device_fault"], "unknown");
        assert_eq!(backend["output_policy"], "black");
        assert_eq!(backend["mode"], "sample");
        assert_eq!(backend["sample"], "stale");
        for absent in ["version", "submitted_fps", "rendered_fps"] {
            assert!(backend.get(absent).is_none(), "{absent}");
        }
        assert_eq!(reported_fps(-1.0), None);
        assert_eq!(reported_fps(1_000.1), None);
    }

    #[test]
    fn numeric_daemon_strings_are_only_reported_as_a_fixed_category() {
        let mut state = state();
        let snapshot = |state: &State| DiagnosticSnapshot::capture(true, Some(state));
        let active = read(snapshot(&state));
        assert_eq!(active["backend"]["version_status"], "matches_studio");
        // First example is a short representation of the RFC 5737 example
        // IP 192.0.2.1; the second can be a private numbered identifier.
        let mut different = Vec::new();
        for raw in ["192.0.513", "48321.52240.60109"] {
            state.daemon_version = Some(raw.into());
            let text = snapshot(&state).to_pretty_json().unwrap();
            assert!(!text.contains(raw));
            let value: Value = serde_json::from_str(&text).unwrap();
            assert_eq!(value["backend"]["version_status"], "different");
            different.push(text);
        }
        assert_eq!(different[0], different[1]);
        for raw in [None, Some("1.2.+3"), Some("1.2.3.4"), Some("01.2.3")] {
            state.daemon_version = raw.map(str::to_owned);
            let unknown = read(snapshot(&state));
            assert_eq!(unknown["backend"]["version_status"], "unknown");
        }
    }

    #[test]
    fn startup_zero_is_omitted_but_measured_zero_and_legacy_nonzero_survive() {
        let mut state = state();
        let snapshot = |state: &State| read(DiagnosticSnapshot::capture(true, Some(state)));
        state.effective_fps = 0.0;
        for unmeasured in [None, Some(f32::NAN)] {
            state.new_frame_fps = unmeasured;
            let output = snapshot(&state);
            assert!(output["backend"].get("submitted_fps").is_none());
            assert!(output["backend"].get("rendered_fps").is_none());
        }
        state.new_frame_fps = Some(0.0);
        let output = snapshot(&state);
        assert_eq!(output["backend"]["submitted_fps"], 0.0);
        assert_eq!(output["backend"]["rendered_fps"], 0.0);

        state.effective_fps = 12.4;
        state.new_frame_fps = None;
        let output = snapshot(&state);
        assert_eq!(output["backend"]["submitted_fps"], 12.4);
        assert!(output["backend"].get("rendered_fps").is_none());
    }

    #[test]
    fn measured_zero_slow_nonzero_and_normal_rates_stay_distinct() {
        let mut state = state();
        let snapshot = |s: &State| read(DiagnosticSnapshot::capture(true, Some(s)));
        for (observed, expected) in [(0.0, 0.0), (0.04, 0.04), (29.987, 30.0)] {
            state.effective_fps = observed;
            state.new_frame_fps = Some(observed);
            let both = snapshot(&state);
            assert_eq!(both["backend"]["submitted_fps"], expected);
            assert_eq!(both["backend"]["rendered_fps"], expected);
            if observed > 0.0 {
                state.new_frame_fps = None;
                let legacy = snapshot(&state);
                assert_eq!(legacy["backend"]["submitted_fps"], expected);
                assert!(legacy["backend"].get("rendered_fps").is_none());
            }
        }
        state.effective_fps = 0.04;
        state.new_frame_fps = Some(0.0);
        let distinct = snapshot(&state);
        assert_eq!(distinct["backend"]["submitted_fps"], 0.04);
        assert_eq!(distinct["backend"]["rendered_fps"], 0.0);
    }
}
