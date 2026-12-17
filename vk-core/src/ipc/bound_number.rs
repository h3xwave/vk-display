//! An immutable target for a trusted caller's existing single-value permission.
use super::{ConfigIdentity, Endpoint, NumberInputStatus, Request};
use crate::local_number::Value;
use serde::{Deserialize, Serialize};
use std::fmt;

/// Restricts one already-authorized `cli.value` target. This is neither an
/// authorization grant nor a credential for an external listener.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BoundNumberTarget {
    profile: ConfigIdentity,
    instance: String,
    base: u64,
    generation: u64,
}

impl fmt::Debug for BoundNumberTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("BoundNumberTarget(..)")
    }
}

impl Endpoint {
    /// Explicitly pin the selected saved profile and existing single-value
    /// authorization at caller startup. The caller supplies only metadata it
    /// already received through trusted local IPC; this makes no State request
    /// and cannot enable input or refresh a pinned target.
    pub fn pin_single_number(
        &self,
        instance: &str,
        revision: u64,
        permission: NumberInputStatus,
    ) -> Option<BoundNumberTarget> {
        if !permission.enabled {
            return None;
        }
        Some(BoundNumberTarget {
            profile: self.config_identity(instance)?,
            instance: instance.to_owned(),
            base: revision,
            generation: permission.generation,
        })
    }
}

impl BoundNumberTarget {
    /// Build only a checked single-value submission, without a status lookup,
    /// retry, or downgrade for an older daemon.
    pub fn request(&self, value: Value) -> Request {
        Request::PushBoundNumber {
            target: self.clone(),
            value,
        }
    }

    /// Server-side comparison against this running daemon's startup slot and
    /// current configuration revision, not the transport name alone.
    pub fn matches_current(
        &self,
        profile: Option<ConfigIdentity>,
        instance: &str,
        revision: u64,
    ) -> bool {
        profile == Some(self.profile) && self.instance == instance && self.base == revision
    }

    /// The existing Source must still validate this generation when writing.
    pub fn generation(&self) -> u64 {
        self.generation
    }
}

#[cfg(test)]
mod tests;
