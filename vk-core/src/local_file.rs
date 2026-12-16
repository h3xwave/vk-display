//! Fixed-volume, handle-relative ordinary file access for explicitly selected
//! Windows data files. Callers separately validate file type and bound their reads.

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::AnchoredFile;
#[cfg(windows)]
pub(crate) use windows::StagedFile;

#[cfg(not(windows))]
mod unsupported {
    use std::{fs::File, io, path::Path};

    pub struct AnchoredFile(());

    impl AnchoredFile {
        pub fn attach(_: &Path) -> io::Result<Self> {
            Err(io::ErrorKind::Unsupported.into())
        }
        pub fn read(&self) -> io::Result<File> {
            Err(io::ErrorKind::Unsupported.into())
        }
        pub fn profile_companion(&self, _: &str) -> io::Result<(Self, String)> {
            Err(io::ErrorKind::Unsupported.into())
        }
        pub fn resolves_profile_name(&self, _: &str, _: &str) -> bool {
            false
        }
        pub fn write_owned(&self, _: &[u8], _: impl FnOnce(&mut File) -> bool) -> io::Result<()> {
            Err(io::ErrorKind::Unsupported.into())
        }
        pub fn clear_owned(&self, _: impl FnOnce(&mut File) -> bool) -> io::Result<()> {
            Err(io::ErrorKind::Unsupported.into())
        }
    }
}
#[cfg(not(windows))]
pub use unsupported::AnchoredFile;

/// Syntax only. The Windows reader also checks the actual drive and file type.
pub(crate) fn windows_path_with_extension(path: &str, extension: &str) -> bool {
    let [drive, b':', b'\\' | b'/', ..] = path.as_bytes() else {
        return false;
    };
    if !drive.is_ascii_alphabetic() || path.encode_utf16().count() > 255 {
        return false;
    }
    let mut parts = path[3..].split(['\\', '/']).peekable();
    while let Some(part) = parts.next() {
        if part.is_empty()
            || part.ends_with(['.', ' '])
            || part
                .chars()
                .any(|ch| ch.is_control() || "<>:\"|?*".contains(ch))
            || reserved_name(part)
        {
            return false;
        }
        if parts.peek().is_none() {
            return part
                .rsplit_once('.')
                .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case(extension));
        }
    }
    false
}

fn reserved_name(part: &str) -> bool {
    let stem = part
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|s| {
            matches!(
                s,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
}
