//! Compare configured references without resolving or opening anything on disk.
use std::path::{Component, PathBuf};

pub(super) struct Reference(PathBuf);

impl Reference {
    pub(super) fn new(path: PathBuf) -> Option<Self> {
        if !path.is_absolute() || path.components().any(|part| part == Component::ParentDir) {
            return None;
        }
        #[cfg(windows)]
        if !windows::ordinary(&path) {
            return None;
        }
        Some(Self(path))
    }

    pub(super) fn equals(&self, other: &Self) -> Option<bool> {
        #[cfg(windows)]
        return windows::compare(&self.0, &other.0, false);
        #[cfg(not(windows))]
        Some(self.0 == other.0)
    }

    pub(super) fn is_under(&self, directory: &Self) -> Option<bool> {
        #[cfg(windows)]
        return windows::compare(&self.0, &directory.0, true);
        #[cfg(not(windows))]
        Some(self.0.starts_with(&directory.0))
    }
}

#[cfg(windows)]
mod windows {
    use std::{
        os::windows::ffi::OsStrExt,
        path::{Component, Path, Prefix},
    };
    use windows_sys::Win32::Globalization::{CSTR_EQUAL, CompareStringOrdinal};

    pub(super) fn ordinary(path: &Path) -> bool {
        matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
            && path.components().all(|part| match part {
                Component::Normal(name) => {
                    let bytes = name.as_encoded_bytes();
                    !bytes.ends_with(b".")
                        && !bytes.ends_with(b" ")
                        && !bytes.iter().any(|b| *b < 32 || b"<>:\"|?*".contains(b))
                        // A potential DOS short alias can't be compared to a long
                        // spelling without opening the path. Don't guess.
                        && !name.to_str().is_some_and(looks_like_short_alias)
                }
                _ => true,
            })
    }

    fn looks_like_short_alias(name: &str) -> bool {
        let base = name.split('.').next().unwrap_or_default();
        base.len() <= 8
            && base.rsplit_once('~').is_some_and(|(prefix, suffix)| {
                !prefix.is_empty()
                    && !suffix.is_empty()
                    && suffix.bytes().all(|b| b.is_ascii_digit())
            })
    }

    pub(super) fn compare(path: &Path, reference: &Path, prefix: bool) -> Option<bool> {
        let mut components = path.components();
        for expected in reference.components() {
            let Some(actual) = components.next() else {
                return Some(false);
            };
            if actual == expected {
                continue;
            }
            match (actual, expected) {
                (Component::Normal(left), Component::Normal(right)) => {
                    let left: Vec<_> = left.encode_wide().collect();
                    let right: Vec<_> = right.encode_wide().collect();
                    // SAFETY: each length describes the corresponding live buffer.
                    // Win32 ordinal ignore-case is independent of the UI locale.
                    let result = unsafe {
                        CompareStringOrdinal(
                            left.as_ptr(),
                            left.len().try_into().ok()?,
                            right.as_ptr(),
                            right.len().try_into().ok()?,
                            1,
                        )
                    };
                    if result == 0 {
                        return None;
                    }
                    if result != CSTR_EQUAL {
                        return Some(false);
                    }
                }
                (Component::Prefix(a), Component::Prefix(b)) if matches!((a.kind(), b.kind()), (Prefix::Disk(a), Prefix::Disk(b)) if a.eq_ignore_ascii_case(&b)) =>
                    {}
                _ => return Some(false),
            }
        }
        Some(prefix || components.next().is_none())
    }
}
