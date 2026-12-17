//! Read one HKCU registration, ordinary owned files and caller-available bytes.
use super::plan::{Access, Proof, Registration, read_proof};
use crate::{
    Result,
    upgrade_preflight::local::{Metadata, Native, wide},
};
use anyhow::ensure;
use std::{
    fs::File,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Storage::FileSystem::GetDiskFreeSpaceExW,
    System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_WOW64_64KEY, REG_SZ, RegCloseKey,
        RegOpenKeyExW, RegQueryValueExW,
    },
};

const KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\VK Display per-user";
const MISSING: &str = "No complete REL-3a ownership registration; do not upgrade in place.";

struct Key(HKEY);
impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: the key was opened by registration and is not shared.
        unsafe {
            RegCloseKey(self.0);
        }
    }
}
impl Key {
    fn string(&self, name: &str) -> Result<String> {
        let mut buf = vec![0u16; 32768];
        let mut bytes = (buf.len() * 2) as u32;
        let mut kind = 0;
        // SAFETY: the open key, field and correctly sized byte buffer stay
        // live for the call. Reject truncated and non-REG_SZ values.
        let status = unsafe {
            RegQueryValueExW(
                self.0,
                wide(name).as_ptr(),
                null(),
                &mut kind,
                buf.as_mut_ptr().cast(),
                &mut bytes,
            )
        };
        ensure!(status == 0, MISSING);
        ensure!(
            kind == REG_SZ && bytes.is_multiple_of(2),
            "The existing uninstall registration does not have the expected string fields."
        );
        let raw = &buf[..bytes as usize / 2];
        let raw = raw.strip_suffix(&[0]).unwrap_or(raw);
        ensure!(!raw.contains(&0), "Unexpected registry string.");
        Ok(String::from_utf16(raw)?)
    }
}
impl Access for Native {
    fn metadata(&self) -> &impl Metadata {
        self
    }
    fn registration(&self) -> Result<Registration> {
        let mut key = null_mut();
        // SAFETY: query-only access; pointer receives one owned registry handle.
        let status = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                wide(KEY).as_ptr(),
                0,
                KEY_QUERY_VALUE | KEY_WOW64_64KEY,
                &mut key,
            )
        };
        ensure!(status == 0, MISSING);
        let key = Key(key);
        Ok(Registration {
            location: key.string("InstallLocation")?,
            version: key.string("DisplayVersion")?,
            footprint: key.string("OwnedFootprintSha256")?,
            uninstaller_digest: key.string("UninstallerSha256")?,
            uninstall_string: key.string("UninstallString")?,
        })
    }
    fn read_owned(&self, path: &str, notes: bool) -> Result<Proof> {
        read_proof(File::open(path)?, notes)
    }
    fn free_bytes(&self, dir: &str) -> Result<u64> {
        let mut free = 0;
        // SAFETY: NUL terminated directory; optional total-byte pointers are null.
        let ok =
            unsafe { GetDiskFreeSpaceExW(wide(dir).as_ptr(), &mut free, null_mut(), null_mut()) };
        if ok == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        Ok(free)
    }
}
