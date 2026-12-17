//! Temporary user-selected text face. Theme fonts use separate managed assets.
use serde::{Deserialize, Serialize};
use std::{fmt, io};

pub(crate) const MAX_BYTES: u64 = 16 * 1024 * 1024;

/// This path only travels in the explicit local configure request.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Choice(String);

impl fmt::Debug for Choice {
    fn fmt(&self, fmt: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt.debug_struct("TextFontChoice").finish_non_exhaustive()
    }
}

impl Choice {
    pub fn new(path: String) -> Option<Self> {
        crate::local_file::windows_path_with_extension(&path, "ttf").then_some(Self(path))
    }

    pub(crate) fn read(&self) -> io::Result<Vec<u8>> {
        if !crate::local_file::windows_path_with_extension(&self.0, "ttf") {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        #[cfg(windows)]
        {
            read_anchored(std::path::Path::new(&self.0))
        }
        #[cfg(not(windows))]
        {
            Err(io::ErrorKind::Unsupported.into())
        }
    }
}

/// Generated profile filenames are already constrained by their type and
/// may live below a long configuration path. Keep the same fixed-drive,
/// stable handle and size checks as for an explicit local choice.
#[cfg(windows)]
pub(crate) fn read_anchored(path: &std::path::Path) -> io::Result<Vec<u8>> {
    use std::io::Read as _;
    let source = crate::local_file::AnchoredFile::attach(path)?;
    let file = source.read_stable()?;
    let bytes = file.metadata()?.len();
    if bytes == 0 || bytes > MAX_BYTES {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut data = Vec::with_capacity(bytes as usize);
    file.take(MAX_BYTES + 1).read_to_end(&mut data)?;
    if data.len() as u64 != bytes {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(data)
}

/// Visual/runtime result only: no file, font name or access information.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    /// Runtime operation ordering only; never a filesystem grant.
    pub generation: u64,
    pub custom: bool,
    pub loading: bool,
    pub failed: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub theme_failed: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn published_runtime_result_has_only_coarse_visual_flags() {
        let choice = Choice::new(r"D:\Public\Normal.ttf".into()).unwrap();
        assert!(!format!("{choice:?}").contains("Normal.ttf"));
        let status = Status {
            generation: 0,
            custom: true,
            loading: true,
            failed: false,
            theme_failed: false,
        };
        assert_eq!(
            serde_json::to_value(status).unwrap(),
            serde_json::json!({"generation": 0, "custom": true, "loading": true, "failed": false})
        );
    }
}
