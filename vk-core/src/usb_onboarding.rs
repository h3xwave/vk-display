//! A local, read-only preflight result shared by Studio and its sibling daemon.
//! A ready result is not an authorization token; the USB worker checks again.
use serde::{Deserialize, Serialize};
use std::{
    fmt::{self, Display},
    str::FromStr,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Target(u64);

impl Target {
    /// Hash of the one PnP tuple; raw Windows instance IDs are not exported.
    pub const fn from_hash(value: u64) -> Self {
        Self(value)
    }
}

impl Display for Target {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:016x}", self.0)
    }
}

impl FromStr for Target {
    type Err = Blocker;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s.len() != 16 || !s.bytes().all(lower_hex) {
            return Err(Blocker::RecheckRequired);
        }
        u64::from_str_radix(s, 16)
            .map(Self)
            .map_err(|_| Blocker::RecheckRequired)
    }
}

const fn lower_hex(c: u8) -> bool {
    matches!(c, b'0'..=b'9' | b'a'..=b'f')
}

pub fn valid_instance(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(lower_hex)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Blocker {
    Unsupported,
    NoDevice,
    Ambiguous,
    DescriptorUnknown,
    DriverUnconfirmed,
    OfficialRunning,
    OfficialUnknown,
    OtherOwner,
    InventoryUnknown,
    InterfaceUnavailable,
    ProfileBusy,
    ProfileUnknown,
    RecheckRequired,
}

impl std::error::Error for Blocker {}

impl Display for Blocker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Unsupported => "实体 USB 引导仅支持 Windows",
            Self::NoDevice => "未找到匹配的实体副屏",
            Self::Ambiguous => "不能确认唯一匹配的实体副屏",
            Self::DescriptorUnknown => "设备描述符不足以确认副屏身份",
            Self::DriverUnconfirmed => "无法确认目标接口或其驱动",
            Self::OfficialRunning => "检测到官方软件进程",
            Self::OfficialUnknown => "无法确认官方软件是否在运行",
            Self::OtherOwner => "另一 VK Display 实例占用了设备",
            Self::InventoryUnknown => "无法读取或确认设备清单",
            Self::InterfaceUnavailable => "设备接口不可用、可能正在被占用",
            Self::ProfileBusy => "当前配置已有后台",
            Self::ProfileUnknown => "无法确认当前配置的后台状态",
            Self::RecheckRequired => "检查结果已变化、过期或无法确认启动，请重新检查",
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum Check {
    Ready { target: Target },
    Blocked { reason: Blocker },
}

/// Read the single small JSON response without presenting arbitrary child
/// process output or collecting an unbounded pipe.
pub fn read_check(input: impl std::io::Read) -> Result<Check, Blocker> {
    use std::io::Read;
    let mut limited = input.take(513);
    let mut bytes = Vec::new();
    limited
        .read_to_end(&mut bytes)
        .map_err(|_| Blocker::RecheckRequired)?;
    if bytes.len() > 512 {
        return Err(Blocker::RecheckRequired);
    }
    serde_json::from_slice(&bytes).map_err(|_| Blocker::RecheckRequired)
}

/// Bounds the **spawn** window independently of the UI's own ready-result
/// timeout. Worker logic uses a monotonic deadline after checking the clock.
pub const LAUNCH_WINDOW: Duration = Duration::from_secs(12);

pub fn now_ms() -> Result<u64, Blocker> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|t| t.as_millis().try_into().ok())
        .ok_or(Blocker::RecheckRequired)
}

pub fn launch_remaining(issued: u64, now: u64) -> Result<Duration, Blocker> {
    let elapsed = Duration::from_millis(now.checked_sub(issued).ok_or(Blocker::RecheckRequired)?);
    LAUNCH_WINDOW
        .checked_sub(elapsed)
        .filter(|remaining| !remaining.is_zero())
        .ok_or(Blocker::RecheckRequired)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_known_explicit_wire_outcomes_and_canonical_identifiers() {
        let target = Target::from_hash(0xfedc_ba98_7654_3210);
        assert_eq!(target.to_string(), "fedcba9876543210");
        assert_eq!(target.to_string().parse(), Ok(target));
        for bad in ["", "FEDCBA9876543210", "0000000000000000 ", "010"] {
            assert_eq!(bad.parse::<Target>(), Err(Blocker::RecheckRequired));
        }
        for outcome in [
            Check::Ready { target },
            Check::Blocked {
                reason: Blocker::OfficialUnknown,
            },
        ] {
            let encoded = serde_json::to_vec(&outcome).unwrap();
            assert_eq!(serde_json::from_slice::<Check>(&encoded).unwrap(), outcome);
        }
        assert_eq!(
            read_check(&br#"{"status":"blocked","reason":"official_unknown"}"#[..]),
            Ok(Check::Blocked {
                reason: Blocker::OfficialUnknown
            })
        );
        assert_eq!(
            read_check(&b"untrusted error text"[..]),
            Err(Blocker::RecheckRequired)
        );
        assert_eq!(read_check(&[b' '; 513][..]), Err(Blocker::RecheckRequired));
        for invalid in [
            r#"{"status":"ready"}"#,
            r#"{"status":"ready","target":1,"unknown":false}"#,
            r#"{"status":"blocked","reason":"assume_ok"}"#,
        ] {
            assert!(serde_json::from_str::<Check>(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn launch_window_fails_closed_if_the_clock_changes_or_time_runs_out() {
        assert_eq!(launch_remaining(100, 100), Ok(LAUNCH_WINDOW));
        assert_eq!(
            launch_remaining(100, 101),
            Ok(LAUNCH_WINDOW - Duration::from_millis(1))
        );
        assert_eq!(launch_remaining(101, 100), Err(Blocker::RecheckRequired));
        assert_eq!(launch_remaining(100, 12_100), Err(Blocker::RecheckRequired));
        assert!(valid_instance("10abcdef10abcdef10abcdef10abcdef"));
        assert!(!valid_instance("10abcdef10abcdef10abcdef10ABCDEF"));
    }
}
