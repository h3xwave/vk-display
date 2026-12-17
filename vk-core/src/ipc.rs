mod bound_number;
#[cfg(any(windows, target_os = "linux"))]
mod config_identity_deadline;
mod diagnostic_profile;
mod shared;
use crate::{
    config::{Config, MAX_CONFIG, random_id},
    diagnostics::context::RecentEventCounts,
    monitor::{HwinfoIssue, LhmIssue, Reading},
};
pub use bound_number::BoundNumberTarget;
pub use diagnostic_profile::{ConfigIdentity, DiagnosticProfile};
use interprocess::local_socket::{
    GenericNamespaced, Listener, ListenerNonblockingMode, ListenerOptions, Stream, prelude::*,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
pub use shared::{FrameReader, FrameWriter};
use std::{
    ffi::OsString,
    fs::{self, OpenOptions},
    io::{self, ErrorKind, Read, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const IO_LIMIT: usize = MAX_CONFIG * 2;
const TIMEOUT: Duration = Duration::from_millis(1800);
/// Local launch provenance for a software child; not a profile path or wire field.
pub const MANAGED_MOCK_INSTANCE_ENV: &str = "VK_DISPLAY_STUDIO_MANAGED_MOCK_INSTANCE";
const PACKET_TIMEOUT: Duration = Duration::from_millis(700);
#[cfg(windows)]
const WINDOWS_WRITE_CHUNK: usize = 256;
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Envelope {
    pub key: String,
    pub cmd: Request,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    State,
    Probe,
    /// A read-only comparison with the resolved startup slot of this daemon.
    CheckConfigIdentity {
        expected: ConfigIdentity,
    },
    ShowBanner {
        instance: String,
        base: u64,
        text: String,
    },
    /// Re-read just the already configured image after a same-path import.
    ReloadImage {
        instance: String,
        base: u64,
        card: usize,
        #[serde(default, skip_serializing_if = "crate::image_card::ImageSlot::is_main")]
        slot: crate::image_card::ImageSlot,
    },
    /// Explicit Studio setting for this daemon run; never a Config edit.
    SetNumberInput {
        instance: String,
        base: u64,
        generation: u64,
        enabled: bool,
    },
    /// Runtime permission for aggregate default-output spectrum only.
    SetOutputSpectrum {
        instance: String,
        base: u64,
        generation: u64,
        allowed: bool,
    },
    PushNumber {
        instance: String,
        base: u64,
        generation: u64,
        value: crate::local_number::Value,
    },
    /// Submit one value with a trusted caller's frozen startup profile and consent.
    PushBoundNumber {
        target: BoundNumberTarget,
        value: crate::local_number::Value,
    },
    /// Additional, explicit consent while the local number switch is enabled.
    SetNumberPairInput {
        instance: String,
        base: u64,
        generation: u64,
        enabled: bool,
    },
    PushNumberPair {
        instance: String,
        base: u64,
        generation: u64,
        values: crate::local_number::Pair,
    },
    /// An explicit local choice for the running daemon, never a Config edit.
    SetTextFont {
        instance: String,
        base: u64,
        generation: u64,
        choice: Option<crate::text_font::Choice>,
    },
    /// An explicit device-settings action. Never accepted through Config/Update.
    SetLocalJson {
        instance: String,
        settings: Option<crate::local_json::Settings>,
    },
    SensorPage {
        offset: usize,
    },
    Frame,
    OutputFrame,
    SimulateDoctor {
        mode: DemoDoctor,
    },
    /// Deterministic demo only; never changes the host session.
    SimulateSessionLock {
        locked: bool,
    },
    /// Deterministic demo only; never changes Windows power state.
    SimulateSystemSleep {
        suspended: bool,
    },
    Update {
        instance: String,
        base: u64,
        config: Box<Config>,
        /// A confirmed preset selection, not an ordinary device/draft edit.
        /// Only sent to daemons that advertise the foreground-page source.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        manual_preset: bool,
    },
    /// Runtime hold only: does not edit the saved rotation plan.
    HoldPageRotation {
        instance: String,
        base: u64,
        hold: bool,
    },
    Save,
    Pause,
    Resume,
    Black,
    Reconnect,
    Quit,
    /// Retire a Studio-managed software daemon only if the confirmed revision is still saved.
    QuitMockAt {
        instance: String,
        revision: u64,
    },
    MediaControl {
        instance: String,
        session: String,
        action: MediaAction,
    },
    Autostart {
        enable: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected: Option<AutostartTarget>,
    },
    /// Dedicated, authenticated local opt-in; not a status/CLI request.
    DiagnosticContext {
        instance: String,
        profile: DiagnosticProfile,
        include_recent_events: bool,
    },
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaAction {
    Previous,
    TogglePlayPause,
    Next,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaControlError {
    SessionChanged,
    Unsupported,
    TimedOut,
    NotConfirmed,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaControls {
    pub session: String,
    pub previous: bool,
    pub toggle: bool,
    pub next: bool,
    pub pending: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<MediaControlError>,
}
impl MediaControls {
    pub fn supports(&self, action: MediaAction) -> bool {
        match action {
            MediaAction::Previous => self.previous,
            MediaAction::TogglePlayPause => self.toggle,
            MediaAction::Next => self.next,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutostartTarget {
    pub instance: String,
    pub mock: bool,
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DemoDoctor {
    Normal,
    Conflict,
    Descriptor,
    Cooldown,
}
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct Doctor {
    pub usb: String,
    pub bulk: String,
    pub official: String,
    pub descriptor: String,
    #[serde(default)]
    pub levels: DoctorLevels,
    #[serde(default)]
    pub descriptor_anomaly: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection_evidence: Option<ConnectionEvidence>,
}

/// Small, positive scan facts for the connection guide, not device identity
/// or proof that an observed process is actually using the peripheral.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionEvidence {
    NoMatchingDevice,
    OfficialProcessObserved,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CheckLevel {
    #[default]
    Pending,
    Ready,
    Attention,
    Blocked,
}
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct DoctorLevels {
    pub usb: CheckLevel,
    pub bulk: CheckLevel,
    pub official: CheckLevel,
    pub descriptor: CheckLevel,
}
#[derive(Debug)]
pub struct DeviceCensus {
    pub parents: usize,
    pub hid: usize,
    pub bulk: usize,
    pub libusb0: usize,
    pub generic: usize,
}
impl Doctor {
    pub fn census(&mut self, c: DeviceCensus) {
        use CheckLevel::{Attention, Blocked, Ready};
        self.connection_evidence = (c.parents == 0 && c.hid == 0 && c.bulk == 0 && c.generic == 0)
            .then_some(ConnectionEvidence::NoMatchingDevice);
        self.usb = format!(
            "匹配父设备 {} / MI_00 {} / MI_03 {}",
            c.parents, c.hid, c.bulk
        );
        self.levels.usb = match (c.parents, c.hid, c.bulk) {
            (1, 1, 1) => Ready,
            (0, 0, 0) => {
                self.usb.push_str("；请检查副屏供电与 USB 连接。");
                Attention
            }
            _ => {
                self.usb
                    .push_str("；设备或接口不唯一／不完整，不应开始推流。");
                Blocked
            }
        };
        (self.levels.bulk, self.bulk) = match (c.bulk, c.libusb0) {
            (1, 1) => (Ready, "唯一 MI_03 已绑定 libusb0".into()),
            (0, _) => (Attention, "未找到 MI_03，无法核对驱动。".into()),
            _ => (
                Blocked,
                "无法确认唯一的 MI_03 / libusb0。只核对该接口，不改 MI_00 或父设备驱动。".into(),
            ),
        };
        self.levels.descriptor = Attention;
        self.descriptor_anomaly = c.parents == 0 && c.generic > 0;
        self.descriptor = if self.descriptor_anomaly {
            format!(
                "未找到预期副屏；系统有 {} 个通用 VID_0000&PID_0005，不能判定是副屏或锁死。不要软件复位；仅在确认是副屏后，可断开其全部供电 30 秒再接回。",
                c.generic
            )
        } else {
            "此项仅读取 Windows 枚举，不验证芯片、面板身份或锁死状态。不建议软件复位。".into()
        };
    }
    pub fn census_unavailable(&mut self, error: impl std::fmt::Display) {
        self.connection_evidence = None;
        self.descriptor_anomaly = false;
        self.levels.usb = CheckLevel::Blocked;
        self.usb = format!("设备枚举失败：{error}；可重新检测。");
        self.levels.bulk = CheckLevel::Pending;
        self.bulk = "枚举失败，驱动未检查".into();
        self.levels.descriptor = CheckLevel::Pending;
        self.descriptor = "枚举失败，描述符未检查".into();
    }
}

#[cfg(test)]
mod doctor_tests {
    use super::*;

    #[test]
    fn candidate_interfaces_do_not_prove_panel_identity() {
        let mut d = Doctor::default();
        d.census(DeviceCensus {
            parents: 1,
            hid: 1,
            bulk: 1,
            libusb0: 1,
            generic: 1,
        });
        assert_eq!(d.levels.usb, CheckLevel::Ready);
        assert_eq!(d.levels.bulk, CheckLevel::Ready);
        assert_eq!(d.levels.descriptor, CheckLevel::Attention);
        assert!(!d.descriptor.contains("断开其全部供电"));
        assert!(!d.descriptor_anomaly);
    }

    #[test]
    fn incomplete_inventory_does_not_assume_generic_usb_is_the_panel() {
        let mut d = Doctor::default();
        d.census(DeviceCensus {
            parents: 0,
            hid: 0,
            bulk: 0,
            libusb0: 0,
            generic: 2,
        });
        assert_eq!(d.levels.usb, CheckLevel::Attention);
        assert_eq!(d.levels.descriptor, CheckLevel::Attention);
        assert!(d.descriptor.contains("不能判定"));
        d.census(DeviceCensus {
            parents: 2,
            hid: 1,
            bulk: 1,
            libusb0: 0,
            generic: 0,
        });
        assert_eq!(d.levels.usb, CheckLevel::Blocked);
        assert_eq!(d.levels.bulk, CheckLevel::Blocked);
        d.census_unavailable("test");
        assert_eq!(d.levels.usb, CheckLevel::Blocked);
        assert_eq!(d.levels.bulk, CheckLevel::Pending);
        assert_eq!(d.levels.descriptor, CheckLevel::Pending);
    }

    #[test]
    fn old_doctor_message_defaults_to_unchecked() {
        let old: Doctor = serde_json::from_str(
            r#"{"usb":"USB","bulk":"Driver","official":"App","descriptor":"Unknown"}"#,
        )
        .unwrap();
        assert_eq!(old.levels.usb, CheckLevel::Pending);
        assert_eq!(old.usb, "USB");
        assert_eq!(old.connection_evidence, None);
        let old_wire = serde_json::to_value(&old).unwrap();
        assert!(old_wire.get("connection_evidence").is_none());
    }

    #[test]
    fn compatible_connection_evidence_is_fixed_optional_and_does_not_change_older_fields() {
        // Exactly the old Doctor wire projection. Like an old Studio, it
        // reads the existing statuses and ignores additive field names.
        #[derive(Deserialize)]
        struct PreviousDoctor {
            usb: String,
            bulk: String,
            official: String,
            descriptor: String,
            #[serde(default)]
            levels: DoctorLevels,
            #[serde(default)]
            descriptor_anomaly: bool,
        }

        let mut d = Doctor::default();
        d.census(DeviceCensus {
            parents: 0,
            hid: 0,
            bulk: 0,
            libusb0: 0,
            generic: 0,
        });
        assert_eq!(
            d.connection_evidence,
            Some(ConnectionEvidence::NoMatchingDevice)
        );
        let mut value = serde_json::to_value(&d).unwrap();
        assert_eq!(value["connection_evidence"], "no_matching_device");
        let older: PreviousDoctor = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(older.usb, d.usb);
        assert_eq!(older.bulk, d.bulk);
        assert_eq!(older.official, d.official);
        assert_eq!(older.descriptor, d.descriptor);
        assert_eq!(older.levels.usb, d.levels.usb);
        assert_eq!(older.descriptor_anomaly, d.descriptor_anomaly);
        value["connection_evidence"] = serde_json::json!("future_evidence");
        let newer: Doctor = serde_json::from_value(value).unwrap();
        assert_eq!(newer.connection_evidence, Some(ConnectionEvidence::Unknown));

        d.census(DeviceCensus {
            parents: 0,
            hid: 0,
            bulk: 1,
            libusb0: 0,
            generic: 0,
        });
        assert_eq!(d.connection_evidence, None);
        d.census(DeviceCensus {
            parents: 0,
            hid: 0,
            bulk: 0,
            libusb0: 0,
            generic: 2,
        });
        assert_eq!(d.connection_evidence, None);
        d.census(DeviceCensus {
            parents: 0,
            hid: 0,
            bulk: 0,
            libusb0: 0,
            generic: 0,
        });
        d.census_unavailable("incomplete scan");
        assert_eq!(d.connection_evidence, None);
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageRotationStatus {
    pub held: bool,
    pub ready: bool,
    /// The current visible software output is an app-selected page, not
    /// merely a match waiting to be rendered. No device readback is implied.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub foreground_presented: bool,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionLockState {
    #[default]
    Unknown,
    Locked,
    Unlocked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionLockStatus {
    pub listening: bool,
    pub blanked: bool,
    #[serde(default)]
    pub state: SessionLockState,
}

impl SessionLockStatus {
    pub fn confirmed_unlocked(self) -> bool {
        self.listening && self.state == SessionLockState::Unlocked
    }
}

/// Runtime authorization only; never the underlying display data.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimePermission {
    pub enabled: bool,
    pub generation: u64,
}

pub type NumberInputStatus = RuntimePermission;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct State {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daemon_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daemon_build: Option<String>,
    pub instance: String,
    pub revision: u64,
    pub persisted: bool,
    pub config: Config,
    pub reading: Reading,
    pub device: String,
    pub frame_no: u64,
    /// Absent on older daemons that do not implement page rotation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_rotation: Option<PageRotationStatus>,
    /// Absent when the Windows foreground source is unavailable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_pages_ready: Option<bool>,
    /// Local overlay capability only; live text is never part of status.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub banner_supported: bool,
    /// Capability only; no level, mute state, notification text, or endpoint identity.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub volume_banner_supported: bool,
    /// Missing on older daemons; this never exposes the current route.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub output_route_banner_supported: bool,
    pub paused: bool,
    #[serde(default)]
    pub black: bool,
    /// Automatic masking, separate from the user's manual Black/Pause state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_lock: Option<SessionLockStatus>,
    /// Only the software output mask, not Windows power or a physical display readback.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sleep_blanked: Option<bool>,
    #[serde(default)]
    pub demo: bool,
    pub mock: bool,
    pub diagnostic: Option<String>,
    pub doctor: Doctor,
    pub working_set: Option<u64>,
    pub cpu: Option<f32>,
    /// Successful output submissions per second (including static USB resends).
    pub effective_fps: f32,
    /// Distinct rendered frames per second; absent with older daemons.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_frame_fps: Option<f32>,
    /// Latest same-connection window of successful ordinary Windows USB frames.
    /// Unknown when absent; zero is a measured idle window. Not device feedback.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usb_host_submit_fps: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample_age_ms: Option<u64>,
    #[serde(default)]
    pub sample_stale: bool,
    /// Optional Studio-only guidance from an already acquired sample.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hwinfo_issue: Option<HwinfoIssue>,
    /// Local Studio guidance; never contains the endpoint or a sensor value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lhm_issue: Option<LhmIssue>,
    /// A bounded category, not a vendor error or a device identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_fault: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cooldown_ms: Option<u64>,
    pub autostart: Option<bool>,
    /// The daemon verifies the identity and state the user confirmed.
    #[serde(default)]
    pub autostart_guarded: bool,
    #[serde(default)]
    pub autostart_pending: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub autostart_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_controls: Option<MediaControls>,
    /// Only support and enabled state are public; not names, paths or data.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_json_configured: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number_input: Option<NumberInputStatus>,
    /// Capability/consent only, while the base number switch is enabled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number_pair_input: Option<bool>,
    /// Capability and opt-in only; no acoustic data or endpoint identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_spectrum_permission: Option<RuntimePermission>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_font: Option<crate::text_font::Status>,
}
impl State {
    pub fn output_is_black(&self) -> bool {
        self.black
            || self.session_lock.is_some_and(|status| status.blanked)
            || self.sleep_blanked == Some(true)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SensorPage {
    pub rows: Vec<crate::monitor::SensorRow>,
    pub offset: usize,
    pub total: usize,
}
impl SensorPage {
    pub const SIZE: usize = 32;
    pub fn from_rows(rows: &[crate::monitor::SensorRow], offset: usize) -> Self {
        let total = rows.len();
        let last = total.saturating_sub(1) / Self::SIZE * Self::SIZE;
        let offset = (offset / Self::SIZE * Self::SIZE).min(last);
        Self {
            rows: rows.iter().skip(offset).take(Self::SIZE).cloned().collect(),
            offset,
            total,
        }
    }
}
/// The last measured stage for a real frame, before window presentation or USB output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrameStageTime {
    pub frame_no: u64,
    pub elapsed_us: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrameTiming {
    /// Last published image drawn by the renderer; excludes a blank clear frame.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub render: Option<FrameStageTime>,
    /// Last real USB-path pixel conversion, whether or not its transfer succeeded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encode: Option<FrameStageTime>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Response {
    pub ok: bool,
    pub error: Option<String>,
    pub state: Option<State>,
    pub frame_id: Option<String>,
    /// Identity for all pixels ever written to this frame ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_page: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sensors: Option<SensorPage>,
    /// Included with status only after a sample. The two stages can lag independently.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_timing: Option<FrameTiming>,
}
impl Response {
    pub fn ok() -> Self {
        Self {
            ok: true,
            error: None,
            state: None,
            frame_id: None,
            frame_page: None,
            sensors: None,
            frame_timing: None,
        }
    }
    pub fn err(msg: impl ToString) -> Self {
        Self {
            ok: false,
            error: Some(msg.to_string()),
            ..Self::ok()
        }
    }
}
#[cfg(test)]
#[test]
fn frame_timing_is_optional_and_keeps_independent_frame_numbers() {
    let old: Response =
        serde_json::from_str(r#"{"ok":true,"error":null,"state":null,"frame_id":null}"#).unwrap();
    assert!(old.frame_timing.is_none());
    assert!(old.frame_page.is_none());
    let mut reply = Response::ok();
    assert!(
        serde_json::to_value(&reply)
            .unwrap()
            .get("frame_timing")
            .is_none()
    );
    reply.frame_timing = Some(FrameTiming {
        render: Some(FrameStageTime {
            frame_no: 9,
            elapsed_us: 600,
        }),
        encode: Some(FrameStageTime {
            frame_no: 7,
            elapsed_us: 0,
        }),
    });
    let wire = serde_json::to_value(&reply).unwrap();
    assert_eq!(wire["frame_timing"]["render"]["frame_no"], 9);
    assert_eq!(wire["frame_timing"]["encode"]["frame_no"], 7);
    assert_eq!(wire["frame_timing"]["encode"]["elapsed_us"], 0);
    let decoded: Response = serde_json::from_value(wire).unwrap();
    assert_eq!(decoded.frame_timing, reply.frame_timing);
}

// Separate wire reply so no event counts can enter State or an ordinary Response.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DiagnosticContextReply {
    event_counts: Option<RecentEventCounts>,
}

// Unique reply: an old daemon's generic success or State must never match.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ConfigIdentityReply {
    config_identity_matches: bool,
}

impl ConfigIdentityReply {
    fn compare(actual: Option<ConfigIdentity>, expected: ConfigIdentity) -> Self {
        Self {
            config_identity_matches: actual == Some(expected),
        }
    }
}

pub struct Endpoint {
    root: PathBuf,
    profile_name: Option<OsString>,
    key: String,
}
impl Endpoint {
    pub fn server(config: &Path) -> io::Result<(Self, Listener)> {
        let root = config.parent().unwrap_or(Path::new("."));
        let root = if root.as_os_str().is_empty() {
            Path::new(".")
        } else {
            root
        };
        let mut d = fs::DirBuilder::new();
        d.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            d.mode(0o700);
        }
        d.create(root)?;
        let p = key_path(config);
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        match opts.open(&p) {
            Ok(mut f) => {
                f.write_all(random_id()?.as_bytes())?;
                f.sync_all()?;
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
        let e = Self::client(config)?;
        let name = e.name().to_ns_name::<GenericNamespaced>()?;
        let listen = ListenerOptions::new().name(name).create_sync()?;
        listen.set_nonblocking(ListenerNonblockingMode::Accept)?;
        Ok((e, listen))
    }
    pub fn client(config: &Path) -> io::Result<Self> {
        let root = config
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let p = key_path(config);
        let md = fs::symlink_metadata(&p)?;
        if !md.is_file() || md.len() != 32 {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "invalid IPC key file",
            ));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if md.permissions().mode() & 0o077 != 0 {
                return Err(io::Error::new(
                    ErrorKind::PermissionDenied,
                    "IPC key is not private",
                ));
            }
        }
        let key = fs::read_to_string(p)?;
        if !valid_id(&key) {
            return Err(io::Error::new(ErrorKind::InvalidData, "invalid IPC key"));
        }
        Ok(Self {
            root: root.to_owned(),
            profile_name: config.file_name().map(ToOwned::to_owned),
            key,
        })
    }
    fn name(&self) -> String {
        format!("vk_display_ctl_{}", self.key)
    }
    pub fn root(&self) -> &Path {
        &self.root
    }
    pub fn send(&self, cmd: Request) -> io::Result<Response> {
        self.transact(cmd)
    }
    /// Check the selected config slot for a caller's already-known instance.
    /// No config, status, or authorization data is requested or returned.
    /// An older daemon or an I/O error cannot confirm a match.
    pub fn confirm_config_identity(&self, instance: &str) -> io::Result<bool> {
        let Some(expected) = self.config_identity(instance) else {
            return Ok(false);
        };
        let reply: ConfigIdentityReply =
            self.transact(Request::CheckConfigIdentity { expected })?;
        Ok(reply.config_identity_matches)
    }

    /// Confirm an already-computed configuration proof under one IPC budget.
    ///
    /// The local connection is attempted once without waiting for a busy
    /// listener. The authenticated request and its complete typed reply share
    /// the same deadline; a reply at or after it never confirms a match.
    /// Creating the endpoint and computing the proof are separate local file
    /// operations and are not part of this IPC budget. This is for the local
    /// endpoint on Windows or Linux only, not arbitrary pipe/socket paths or a
    /// real-time OS scheduling guarantee.
    #[cfg(any(windows, target_os = "linux"))]
    pub fn confirm_config_identity_with_timeout(
        &self,
        expected: ConfigIdentity,
        timeout: Duration,
    ) -> io::Result<bool> {
        config_identity_deadline::confirm(self, expected, timeout)
    }

    /// Only call on an explicit local opt-in. No capability probe or status
    /// poll calls this operation; legacy daemons may not recognize it.
    pub fn diagnostic_context(
        &self,
        instance: String,
        include_recent_events: bool,
    ) -> io::Result<Option<RecentEventCounts>> {
        if !include_recent_events {
            return Ok(None);
        }
        let Some(profile) = self.diagnostic_profile(&instance) else {
            return Ok(None);
        };
        let reply: DiagnosticContextReply = self.transact(Request::DiagnosticContext {
            instance,
            profile,
            include_recent_events,
        })?;
        if reply.event_counts.is_some_and(|counts| !counts.valid()) {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "invalid event counts",
            ));
        }
        Ok(reply.event_counts)
    }
    /// The first-connection guide must not wait for a busy backend to go
    /// away. Connect without waiting, then use the same authorized State
    /// request and bounded I/O as an ordinary status poll.
    #[cfg(windows)]
    pub fn try_state(&self) -> io::Result<Response> {
        use interprocess::{
            ConnectWaitMode,
            os::windows::named_pipe::{DuplexPipeStream, pipe_mode::Bytes},
        };
        let path = format!(r"\\.\pipe\{}", self.name());
        let pipe = DuplexPipeStream::<Bytes>::connect_by_path_with_wait_mode(
            path.as_str(),
            ConnectWaitMode::Timeout(Duration::ZERO),
        )?;
        self.transact_on(Stream::NamedPipe(pipe.into()), Request::State)
    }

    fn transact<T: DeserializeOwned>(&self, cmd: Request) -> io::Result<T> {
        let stream = Stream::connect(self.name().to_ns_name::<GenericNamespaced>()?)?;
        self.transact_on(stream, cmd)
    }

    fn transact_on<T: DeserializeOwned>(&self, mut f: Stream, cmd: Request) -> io::Result<T> {
        f.set_nonblocking(true)?;
        let mut f = Deadline::new(&mut f, TIMEOUT);
        write_packet(
            &mut f,
            &Envelope {
                key: self.key.clone(),
                cmd,
            },
        )?;
        read_packet(&mut f)
    }
    pub fn request(&self, s: &mut Stream) -> io::Result<Request> {
        s.set_nonblocking(true)?;
        let v: Envelope = read_packet(&mut Deadline::new(s, PACKET_TIMEOUT))?;
        if v.key != self.key {
            return Err(io::Error::new(
                ErrorKind::PermissionDenied,
                "IPC access denied",
            ));
        }
        Ok(v.cmd)
    }
    pub fn reply(&self, s: &mut Stream, r: &Response) -> io::Result<()> {
        write_packet(&mut Deadline::new(s, PACKET_TIMEOUT), r)
    }

    /// Reply to a dedicated identity request accepted by `request`. The
    /// comparison is only against the daemon's resolved startup slot.
    pub fn reply_config_identity(
        &self,
        s: &mut Stream,
        actual: Option<ConfigIdentity>,
        expected: ConfigIdentity,
    ) -> io::Result<()> {
        write_packet(
            &mut Deadline::new(s, PACKET_TIMEOUT),
            &ConfigIdentityReply::compare(actual, expected),
        )
    }

    /// Reply only to the dedicated diagnostic request accepted by `request`.
    pub fn reply_diagnostic_context(
        &self,
        s: &mut Stream,
        event_counts: Option<RecentEventCounts>,
    ) -> io::Result<()> {
        write_packet(
            &mut Deadline::new(s, PACKET_TIMEOUT),
            &DiagnosticContextReply {
                event_counts: event_counts.filter(|counts| counts.valid()),
            },
        )
    }
}
struct Deadline<'a> {
    inner: &'a mut Stream,
    end: Instant,
}
impl<'a> Deadline<'a> {
    fn new(inner: &'a mut Stream, duration: Duration) -> Self {
        Self {
            inner,
            end: Instant::now() + duration,
        }
    }
    fn transfer(
        &mut self,
        mut f: impl FnMut(&mut Stream) -> io::Result<usize>,
        write: bool,
    ) -> io::Result<usize> {
        loop {
            match f(self.inner) {
                Ok(0) if write => {}
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => {}
                other => return other,
            }
            if Instant::now() >= self.end {
                return Err(io::Error::new(ErrorKind::TimedOut, "IPC timeout"));
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}
impl Read for Deadline<'_> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        if b.is_empty() {
            return Ok(0);
        }
        #[cfg(windows)]
        return self.transfer(|s| read_pipe_if_ready(s, b), false);
        #[cfg(not(windows))]
        self.transfer(|s| s.read(b), false)
    }
}
#[cfg(windows)]
fn read_pipe_if_ready(s: &mut Stream, b: &mut [u8]) -> io::Result<usize> {
    use std::{
        os::windows::io::{AsHandle, AsRawHandle},
        ptr::null_mut,
    };
    use windows_sys::Win32::{Foundation::ERROR_NO_DATA, System::Pipes::PeekNamedPipe};
    let Stream::NamedPipe(pipe) = s;
    let mut bytes = 0;
    // With PIPE_NOWAIT, some unready reads are surfaced by the Rust pipe
    // wrapper as EOF. Peek first, and do not consume any bytes until ready.
    let ok = unsafe {
        PeekNamedPipe(
            pipe.as_handle().as_raw_handle(),
            null_mut(),
            0,
            null_mut(),
            &mut bytes,
            null_mut(),
        )
    };
    if ok == 0 {
        let e = io::Error::last_os_error();
        if e.raw_os_error() != Some(ERROR_NO_DATA as i32) {
            return Err(e);
        }
    }
    if bytes == 0 {
        return Err(ErrorKind::WouldBlock.into());
    }
    let available = b.len().min(bytes as usize);
    match s.read(&mut b[..available]) {
        Ok(0) => Err(ErrorKind::WouldBlock.into()),
        r => r,
    }
}
impl Write for Deadline<'_> {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        if b.is_empty() {
            return Ok(0);
        }
        // Byte-mode named pipes use a 512-byte default buffer in interprocess.
        // In non-blocking mode a request exceeding available capacity can
        // report zero bytes. Progress in bounded chunks instead of repeatedly
        // attempting to fit the whole serialized configuration at once.
        #[cfg(windows)]
        let b = &b[..b.len().min(WINDOWS_WRITE_CHUNK)];
        self.transfer(|s| s.write(b), true)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
fn key_path(c: &Path) -> PathBuf {
    c.with_extension("ipc-key")
}
fn valid_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| matches!(b,b'0'..=b'9'|b'a'..=b'f'))
}
fn write_packet<T: Serialize>(out: &mut impl Write, data: &T) -> io::Result<()> {
    let bytes = serde_json::to_vec(data).map_err(io::Error::other)?;
    if bytes.len() > IO_LIMIT {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "IPC packet too large",
        ));
    }
    out.write_all(&(bytes.len() as u32).to_le_bytes())?;
    out.write_all(&bytes)
}
fn read_packet<T: DeserializeOwned>(input: &mut impl Read) -> io::Result<T> {
    read_packet_bounded(input, IO_LIMIT)
}
fn read_packet_bounded<T: DeserializeOwned>(input: &mut impl Read, max: usize) -> io::Result<T> {
    let mut h = [0; 4];
    input.read_exact(&mut h)?;
    let l = u32::from_le_bytes(h) as usize;
    if l == 0 || l > max {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "bad IPC packet length",
        ));
    }
    let mut bytes = vec![0; l];
    input.read_exact(&mut bytes)?;
    serde_json::from_slice(&bytes).map_err(io::Error::other)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn retiring_a_mock_requires_a_revision() {
        for request in [
            r#"{"op":"quit_mock","instance":"demo"}"#,
            r#"{"op":"quit_mock_at","instance":"demo"}"#,
        ] {
            assert!(serde_json::from_str::<Request>(request).is_err());
        }
    }

    #[test]
    fn declared_size_must_be_bounded() {
        assert!(read_packet::<Envelope>(&mut &u32::MAX.to_le_bytes()[..]).is_err());
        assert!(read_packet::<Envelope>(&mut &[0; 4][..]).is_err());
    }

    #[test]
    fn config_identity_reply_is_boolean_only_and_rejects_legacy_replies() {
        struct TimedOut;

        impl Read for TimedOut {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(ErrorKind::TimedOut.into())
            }
        }

        let expected: ConfigIdentity =
            serde_json::from_value(serde_json::to_value([11; 16]).unwrap()).unwrap();
        let other: ConfigIdentity =
            serde_json::from_value(serde_json::to_value([12; 16]).unwrap()).unwrap();
        for (actual, matches) in [(None, false), (Some(other), false), (Some(expected), true)] {
            let reply = ConfigIdentityReply::compare(actual, expected);
            assert_eq!(
                serde_json::to_value(&reply).unwrap(),
                serde_json::json!({"config_identity_matches": matches})
            );
            let mut frame = Vec::new();
            write_packet(&mut frame, &reply).unwrap();
            assert_eq!(
                read_packet::<ConfigIdentityReply>(&mut &frame[..])
                    .unwrap()
                    .config_identity_matches,
                matches
            );
        }
        for legacy in [
            serde_json::to_value(Response::ok()).unwrap(),
            serde_json::json!({"event_counts": null}),
            serde_json::json!({"config_identity_matches": true, "state": null}),
        ] {
            let mut frame = Vec::new();
            write_packet(&mut frame, &legacy).unwrap();
            assert!(read_packet::<ConfigIdentityReply>(&mut &frame[..]).is_err());
        }
        assert_eq!(
            read_packet::<ConfigIdentityReply>(&mut TimedOut)
                .err()
                .unwrap()
                .kind(),
            ErrorKind::TimedOut
        );
        assert_eq!(
            serde_json::to_value(Request::State).unwrap(),
            serde_json::json!({"op":"state"})
        );
    }

    #[cfg(windows)]
    #[test]
    fn config_identity_client_handles_legacy_close_and_pipe_read_timeout() {
        for timeout in [false, true] {
            let dir = std::env::temp_dir().join(random_id().unwrap());
            let config = dir.join("fixture.toml");
            let (server, listener) = Endpoint::server(&config).unwrap();
            fs::write(&config, Config::default().to_toml().unwrap()).unwrap();
            let worker = std::thread::spawn(move || {
                let end = Instant::now() + Duration::from_secs(3);
                let mut stream = loop {
                    match listener.accept() {
                        Ok(stream) => break stream,
                        Err(e) if e.kind() == ErrorKind::WouldBlock && Instant::now() < end => {
                            std::thread::sleep(Duration::from_millis(3));
                        }
                        Err(e) => panic!("unable to accept identity test connection: {e}"),
                    }
                };
                assert!(matches!(
                    server.request(&mut stream).unwrap(),
                    Request::CheckConfigIdentity { .. }
                ));
                if timeout {
                    std::thread::sleep(TIMEOUT + Duration::from_millis(250));
                }
                // A legacy server closes on an unknown op without issuing a reply.
            });
            let result = Endpoint::client(&config)
                .unwrap()
                .confirm_config_identity(&random_id().unwrap());
            worker.join().unwrap();
            fs::remove_dir_all(dir).unwrap();
            let error = result.expect_err("no reply cannot confirm an identity");
            if timeout {
                assert_eq!(error.kind(), ErrorKind::TimedOut);
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn named_pipe_waits_for_delayed_response() {
        let dir = std::env::temp_dir().join(random_id().unwrap());
        let cfg = dir.join("named-test.toml");
        let (server, listener) = Endpoint::server(&cfg).unwrap();
        let worker = std::thread::spawn(move || {
            let end = Instant::now() + Duration::from_secs(3);
            let mut s = loop {
                match listener.accept() {
                    Ok(c) => break c,
                    Err(e) if e.kind() == ErrorKind::WouldBlock && Instant::now() < end => {
                        std::thread::sleep(Duration::from_millis(3))
                    }
                    Err(e) => panic!("unable to accept test connection: {e}"),
                }
            };
            assert!(matches!(server.request(&mut s).unwrap(), Request::Probe));
            std::thread::sleep(Duration::from_millis(100));
            server.reply(&mut s, &Response::ok()).unwrap();
        });
        let x = Endpoint::client(&cfg).unwrap().send(Request::Probe);
        worker.join().unwrap();
        assert!(x.unwrap().ok);
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[cfg(windows)]
    #[test]
    fn named_pipe_handles_full_config_and_large_reply() {
        let dir = std::env::temp_dir().join(random_id().unwrap());
        let cfg = dir.join("large-named-test.toml");
        let (server, listener) = Endpoint::server(&cfg).unwrap();
        let mut draft = Config::default();
        draft.background.path = format!("{}.png", "a".repeat(1800));
        let reply = "status:".to_owned() + &"x".repeat(11_000);
        let expected = reply.clone();
        let worker = std::thread::spawn(move || {
            let end = Instant::now() + Duration::from_secs(4);
            let mut s = loop {
                match listener.accept() {
                    Ok(c) => break c,
                    Err(e) if e.kind() == ErrorKind::WouldBlock && Instant::now() < end => {
                        std::thread::sleep(Duration::from_millis(3))
                    }
                    Err(e) => panic!("unable to accept test connection: {e}"),
                }
            };
            let Request::Update { config, .. } = server.request(&mut s).unwrap() else {
                panic!("wrong request")
            };
            assert!(config.background.path.len() > 1800);
            server.reply(&mut s, &Response::err(reply)).unwrap();
        });
        let read = Endpoint::client(&cfg).unwrap().send(Request::Update {
            instance: "local".into(),
            base: 1,
            config: Box::new(draft),
            manual_preset: false,
        });
        worker.join().unwrap();
        assert_eq!(read.unwrap().error, Some(expected));
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[cfg(test)]
mod manual_preset_tests {
    use super::*;

    #[test]
    fn old_rotation_status_has_no_rendered_foreground_page() {
        let old = serde_json::json!({"held": false, "ready": true});
        let status: PageRotationStatus = serde_json::from_value(old.clone()).unwrap();
        assert!(!status.foreground_presented);
        assert_eq!(serde_json::to_value(status).unwrap(), old);
        let shown = PageRotationStatus {
            foreground_presented: true,
            ..status
        };
        assert_eq!(
            serde_json::to_value(shown).unwrap()["foreground_presented"],
            true
        );
    }

    #[test]
    fn ordinary_update_uses_original_wire_shape_and_missing_intent_is_false() {
        let ordinary = serde_json::to_value(Request::Update {
            instance: "session".into(),
            base: 12,
            config: Box::default(),
            manual_preset: false,
        })
        .unwrap();
        assert_eq!(ordinary.as_object().unwrap().len(), 4);
        assert!(ordinary.get("manual_preset").is_none());
        assert!(matches!(
            serde_json::from_value(ordinary.clone()).unwrap(),
            Request::Update {
                base: 12,
                manual_preset: false,
                ..
            }
        ));

        let explicit = serde_json::to_value(Request::Update {
            instance: "session".into(),
            base: 12,
            config: Box::default(),
            manual_preset: true,
        })
        .unwrap();
        assert_eq!(explicit["manual_preset"], true);
        assert!(matches!(
            serde_json::from_value(explicit).unwrap(),
            Request::Update {
                base: 12,
                manual_preset: true,
                ..
            }
        ));
    }
}

#[cfg(test)]
mod sensor_page_tests {
    use super::*;
    #[test]
    fn huge_offsets_clamp_to_the_last_page() {
        let rows = vec![
            crate::monitor::SensorRow {
                source: "test".into(),
                group: String::new(),
                name: String::new(),
                value: "1".into(),
                unit: String::new(),
            };
            65
        ];
        let p = SensorPage::from_rows(&rows, usize::MAX);
        assert_eq!((p.offset, p.total, p.rows.len()), (64, 65, 1));
        assert!(SensorPage::from_rows(&[], 99).rows.is_empty());
        assert_eq!(SensorPage::from_rows(&rows, 35).offset, 32);
    }
}

#[cfg(test)]
#[test]
fn only_the_dedicated_local_reply_has_event_counts() {
    let ordinary = serde_json::to_value(Response::ok()).unwrap();
    assert_eq!(
        ordinary,
        serde_json::json!({
            "ok": true,
            "error": null,
            "state": null,
            "frame_id": null
        })
    );
    assert!(serde_json::from_value::<DiagnosticContextReply>(ordinary).is_err());
    let reply = serde_json::to_value(DiagnosticContextReply {
        event_counts: Some(RecentEventCounts::default()),
    })
    .unwrap();
    assert_eq!(reply.as_object().unwrap().len(), 1);
    assert_eq!(reply["event_counts"].as_object().unwrap().len(), 5);
    assert!(serde_json::from_value::<Response>(reply).is_err());
    let request = serde_json::to_value(Request::DiagnosticContext {
        instance: "synthetic-current-run".into(),
        profile: serde_json::from_str("[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]").unwrap(),
        include_recent_events: true,
    })
    .unwrap();
    assert_eq!(
        request,
        serde_json::json!({
            "op": "diagnostic_context",
            "instance": "synthetic-current-run",
            "profile": [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            "include_recent_events": true
        })
    );
    let mut legacy = request;
    legacy.as_object_mut().unwrap().remove("profile");
    assert!(serde_json::from_value::<Request>(legacy).is_err());
}
