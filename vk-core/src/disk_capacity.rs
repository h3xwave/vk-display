//! Capacity for Windows drive-letter volumes; not a per-volume throughput counter.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiskVolume {
    pub letter: char,
    /// A recognized local root may fail the size query (e.g. media removed).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space: Option<DiskSpace>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiskSpace {
    pub total_bytes: u64,
    pub available_bytes: u64,
}

impl DiskSpace {
    pub fn new(total_bytes: u64, available_bytes: u64) -> Option<Self> {
        (total_bytes > 0 && available_bytes <= total_bytes).then_some(Self {
            total_bytes,
            available_bytes,
        })
    }
}

/// This label only accepts whole-machine counters; they must never read as volume rates.
pub fn machine_io_label(read_bps: Option<f64>, write_bps: Option<f64>) -> String {
    fn rate(bps: Option<f64>) -> String {
        let Some(value) = bps.filter(|v| v.is_finite() && *v >= 0.) else {
            return "--".into();
        };
        if value >= 1_073_741_824. {
            format!("{:.1} GiB/s", value / 1_073_741_824.)
        } else if value >= 1_048_576. {
            format!("{:.1} MiB/s", value / 1_048_576.)
        } else if value >= 1024. {
            format!("{:.1} KiB/s", value / 1024.)
        } else {
            format!("{value:.0} B/s")
        }
    }
    format!("全机读 {} · 写 {}", rate(read_bps), rate(write_bps))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn machine_label_distinguishes_zero_and_no_sample() {
        assert_eq!(machine_io_label(Some(0.), None), "全机读 0 B/s · 写 --");
        assert_eq!(
            machine_io_label(Some(1_572_864.), Some(2048.)),
            "全机读 1.5 MiB/s · 写 2.0 KiB/s"
        );
    }
}
