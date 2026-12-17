//! The only permitted projection of the daemon's recent run context.
use serde::{Deserialize, Serialize};
use std::{io, time::Duration};

pub const WINDOW: Duration = Duration::from_secs(5 * 60);
pub const RETAINED_EVENTS: usize = 64;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecentEventCounts {
    pub daemon_started: u8,
    pub device_fault_observed: u8,
    pub device_fault_cleared: u8,
    pub pending_save_failure_observed: u8,
    pub pending_save_failure_cleared: u8,
}

impl RecentEventCounts {
    pub fn valid(self) -> bool {
        let total = [
            self.daemon_started,
            self.device_fault_observed,
            self.device_fault_cleared,
            self.pending_save_failure_observed,
            self.pending_save_failure_cleared,
        ]
        .into_iter()
        .map(usize::from)
        .sum::<usize>();
        self.daemon_started <= 1 && total <= RETAINED_EVENTS
    }

    /// The exact aggregate JSON used in the Studio preview and optional ZIP entry.
    pub fn to_pretty_json(self) -> io::Result<String> {
        if !self.valid() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid event counts",
            ));
        }
        serde_json::to_string_pretty(&self).map_err(io::Error::other)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_accept_only_known_fields_and_at_most_the_ring_capacity() {
        let empty: RecentEventCounts = serde_json::from_str(
            r#"{"daemon_started":0,"device_fault_observed":0,"device_fault_cleared":0,"pending_save_failure_observed":0,"pending_save_failure_cleared":0}"#,
        )
        .unwrap();
        assert!(empty.valid());
        assert!(
            RecentEventCounts {
                daemon_started: 1,
                device_fault_observed: 63,
                ..empty
            }
            .valid()
        );
        let invalid = RecentEventCounts {
            daemon_started: 1,
            device_fault_observed: 64,
            ..empty
        };
        assert!(!invalid.valid());
        assert!(invalid.to_pretty_json().is_err());
        assert!(
            !RecentEventCounts {
                daemon_started: 2,
                ..empty
            }
            .valid()
        );

        let mut extra = serde_json::to_value(empty).unwrap();
        extra["timestamp"] = serde_json::json!(1234);
        assert!(serde_json::from_value::<RecentEventCounts>(extra).is_err());
    }
}
