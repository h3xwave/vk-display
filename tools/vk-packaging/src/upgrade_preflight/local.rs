//! Metadata only. Individual calls detect observed redirections, but they
//! cannot pin mappings or make concurrent filesystem changes atomic.
use super::{Mode, windows_path};
use crate::Result;
use anyhow::{bail, ensure};

pub(crate) const CONFIG: &str = "config.toml";
pub(crate) const MARKER: &str = "portable.flag";
use crate::installer::EXES;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Directory,
    File,
    Indirect,
    Device,
}

pub(crate) trait Metadata {
    fn volume(&self, drive: &str) -> Result<String>;
    fn kind(&self, path: &str) -> Result<Option<Kind>>;
    fn long_path(&self, path: &str) -> Result<String>;
    fn is_empty(&self, path: &str) -> Result<bool>;
}

pub(crate) fn join(parent: &str, leaf: &str) -> String {
    format!("{}\\{leaf}", parent.trim_end_matches('\\'))
}

pub(crate) fn parent(path: &str) -> &str {
    &path[..path.rfind('\\').unwrap_or(3).max(3)]
}

pub(crate) fn folded(s: &str) -> String {
    s.to_uppercase().to_lowercase()
}

pub(crate) fn identity(path: &str, volume: &str) -> Vec<String> {
    std::iter::once(volume.to_owned())
        .chain(path[3..].split('\\').filter(|p| !p.is_empty()).map(folded))
        .collect()
}

pub(crate) fn directory_identity(
    fs: &impl Metadata,
    path: &str,
    volume: &str,
) -> Result<(Vec<String>, bool)> {
    let mut here = path[..3].to_owned();
    ensure!(
        fs.kind(&here)? == Some(Kind::Directory),
        "Cannot verify local drive root: {here}"
    );
    let mut parts = path[3..].split('\\').filter(|s| !s.is_empty());
    while let Some(part) = parts.next() {
        let child = join(&here, part);
        match fs.kind(&child)? {
            Some(Kind::Directory) => here = child,
            None => {
                // Expand existing short names before comparing a proposed child.
                let mut id = identity(&fs.long_path(&here)?, volume);
                id.push(folded(part));
                id.extend(parts.map(folded));
                return Ok((id, false));
            }
            Some(kind) => bail!("Expected a direct local directory, found {kind:?}: {child}"),
        }
    }
    Ok((identity(&fs.long_path(&here)?, volume), true))
}

pub(crate) fn regular(fs: &impl Metadata, path: &str) -> Result<bool> {
    match fs.kind(path)? {
        None => Ok(false),
        Some(Kind::File) => Ok(true),
        Some(kind) => bail!("Expected an ordinary local file, found {kind:?}: {path}"),
    }
}

pub(crate) fn overlaps(a: &[String], b: &[String]) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

pub(super) struct Report {
    pub(super) status: &'static str,
    pub(super) detail: String,
    pub(super) config: Option<String>,
}

pub(super) fn inspect(
    mode: Mode,
    target: &str,
    appdata: Option<&str>,
    fs: &impl Metadata,
) -> Report {
    let mut config = None;
    let mut check = || -> Result<(&'static str, &'static str)> {
        let target = windows_path(target, "Target")?;
        ensure!(
            target.len() > 3,
            "Select a dedicated install directory, not the drive root."
        );
        let Some(roaming) = appdata.filter(|s| !s.is_empty()) else {
            bail!("APPDATA is unavailable. Run as the intended Windows user.")
        };
        let profile = join(&windows_path(roaming, "APPDATA")?, "vk-display");
        let vol = fs.volume(&target[..2])?;
        let pvol = if profile[..2].eq_ignore_ascii_case(&target[..2]) {
            vol.clone()
        } else {
            fs.volume(&profile[..2])?
        };
        let (tid, exists) = directory_identity(fs, &target, &vol)?;
        let (pid, profile_exists) = directory_identity(fs, &profile, &pvol)?;
        ensure!(
            !overlaps(&tid, &pid),
            r"The install directory and the per-user profile overlap. Choose a separate directory outside %APPDATA%\vk-display."
        );
        let installed = matches!(mode, Mode::Installed);
        let effective = join(if installed { &profile } else { &target }, CONFIG);
        config = Some(effective.clone());
        if installed && profile_exists {
            regular(fs, &effective)?;
        }
        if !exists {
            return Ok(("CLEAR", "Target does not exist; nothing was created."));
        }
        let marker = regular(fs, &join(&target, MARKER))?;
        let local_config = regular(fs, &join(&target, CONFIG))?;
        let mut present = 0;
        for exe in EXES {
            if regular(fs, &join(&target, exe))? {
                present += 1;
            }
        }
        ensure!(
            !(installed && (marker || local_config)),
            "Found portable.flag or config.toml beside the binaries. Keep that data and choose a different directory for the installed edition."
        );
        if present == EXES.len() {
            ensure!(
                installed || marker,
                "Both executables exist without portable.flag. Do not convert this directory in place; choose a separate portable directory."
            );
            return Ok((
                "REVIEW",
                "Both executable names exist, but their identity and locks are unverified. Confirm this is the intended VK Display copy, back up its configuration, and exit Studio and the matching tray daemon before a separate upgrade.",
            ));
        }
        ensure!(
            present == 0 && !marker && !local_config && fs.is_empty(&target)?,
            "Target is nonempty and does not look like a complete copy in the selected mode. Do not overwrite it; choose a separate empty directory."
        );
        Ok(("CLEAR", "Target directory is empty; nothing was changed."))
    };
    match check() {
        Ok((status, detail)) => Report {
            status,
            detail: detail.into(),
            config,
        },
        Err(e) => Report {
            status: "BLOCKED",
            detail: e.to_string(),
            config,
        },
    }
}

// Azure/OneDrive placeholders, reparse points and devices are not plain files.
fn classify(attrs: u32, error: impl FnOnce() -> std::io::Error) -> Result<Option<Kind>> {
    if attrs == u32::MAX {
        let err = error();
        if matches!(err.raw_os_error(), Some(2 | 3)) {
            return Ok(None);
        }
        return Err(err.into());
    }
    Ok(Some(
        if attrs & (0x400 | 0x1000 | 0x40000 | 0x400000) != 0 {
            Kind::Indirect
        } else if attrs & 0x40 != 0 {
            Kind::Device
        } else if attrs & 0x10 != 0 {
            Kind::Directory
        } else {
            Kind::File
        },
    ))
}

fn direct_volume(raw: &str) -> Result<String> {
    let lower = raw.to_ascii_lowercase();
    ensure!(
        lower
            .strip_prefix(r"\device\harddiskvolume")
            .is_some_and(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit())),
        "Not a directly mapped local disk volume."
    );
    Ok(lower)
}

#[cfg(windows)]
pub(crate) fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

#[cfg(windows)]
pub(crate) struct Native;

#[cfg(windows)]
impl Metadata for Native {
    fn volume(&self, drive: &str) -> Result<String> {
        use windows_sys::Win32::Storage::FileSystem::QueryDosDeviceW;
        let mut buf = vec![0u16; 32768];
        // SAFETY: NUL terminated drive and writable buffer of the declared capacity.
        let n =
            unsafe { QueryDosDeviceW(wide(drive).as_ptr(), buf.as_mut_ptr(), buf.len() as u32) };
        if n == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let end = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
        direct_volume(&String::from_utf16(&buf[..end])?)
    }
    fn kind(&self, path: &str) -> Result<Option<Kind>> {
        use windows_sys::Win32::Storage::FileSystem::GetFileAttributesW;
        let name = wide(path);
        // SAFETY: name is a live, NUL terminated UTF-16 buffer.
        classify(
            unsafe { GetFileAttributesW(name.as_ptr()) },
            std::io::Error::last_os_error,
        )
    }
    fn long_path(&self, path: &str) -> Result<String> {
        use windows_sys::Win32::Storage::FileSystem::GetLongPathNameW;
        let mut buf = vec![0u16; 32768];
        // SAFETY: buffers are distinct and remain alive for the API call.
        let n = unsafe { GetLongPathNameW(wide(path).as_ptr(), buf.as_mut_ptr(), buf.len() as u32) }
            as usize;
        if n == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        ensure!(n < buf.len(), "A directory name is too long to verify.");
        windows_path(&String::from_utf16(&buf[..n])?, "Expanded directory")
    }
    fn is_empty(&self, path: &str) -> Result<bool> {
        Ok(std::fs::read_dir(path)?.next().transpose()?.is_none())
    }
}

#[cfg(windows)]
pub(crate) fn check_local_path(path: &std::path::Path, directory: bool) -> Result<()> {
    let path = windows_path(
        path.to_str()
            .ok_or_else(|| anyhow::anyhow!("invalid path spelling"))?,
        "Selected path",
    )?;
    let volume = Native.volume(&path[..2])?;
    let (_, exists) = directory_identity(
        &Native,
        if directory { &path } else { parent(&path) },
        &volume,
    )?;
    ensure!(
        exists && (directory || regular(&Native, &path)?),
        "Selected path is not an ordinary local file or directory."
    );
    Ok(())
}

#[cfg(test)]
pub(crate) mod fixture;
#[cfg(test)]
mod tests;
