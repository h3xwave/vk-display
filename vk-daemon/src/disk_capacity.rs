//! Enumerate drive letters without opening devices, traversing directories or probing remote roots.
use vk_core::disk_capacity::{DiskSpace, DiskVolume};

fn collect(
    mask: u32,
    mut local: impl FnMut(&[u16; 4]) -> bool,
    mut space: impl FnMut(&[u16; 4]) -> Option<DiskSpace>,
) -> Vec<DiskVolume> {
    (0..26_u8)
        .filter(|&i| mask & (1 << i) != 0)
        .filter_map(|i| {
            let letter = b'A' + i;
            let root = [u16::from(letter), b':' as u16, b'\\' as u16, 0];
            local(&root).then(|| DiskVolume {
                letter: char::from(letter),
                space: space(&root),
            })
        })
        .collect()
}

#[cfg(windows)]
pub fn read() -> Vec<DiskVolume> {
    use windows_sys::Win32::{
        Storage::FileSystem::{GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives},
        System::WindowsProgramming::{DRIVE_FIXED, DRIVE_REMOVABLE},
    };
    // GetLogicalDrives returns zero on failure: don't invent any volumes.
    let mask = unsafe { GetLogicalDrives() };
    collect(
        mask,
        // SAFETY: root always points to a NUL-terminated X:\\ root.
        |root| {
            matches!(
                unsafe { GetDriveTypeW(root.as_ptr()) },
                DRIVE_FIXED | DRIVE_REMOVABLE
            )
        },
        |root| {
            let mut available = 0;
            let mut total = 0;
            // SAFETY: root is NUL-terminated and both outputs point to live u64s.
            // Use the paired caller-visible values so quotas never mix with volume-wide free space.
            let ok = unsafe {
                GetDiskFreeSpaceExW(
                    root.as_ptr(),
                    &mut available,
                    &mut total,
                    std::ptr::null_mut(),
                )
            };
            if ok == 0 {
                return None;
            }
            DiskSpace::new(total, available)
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_local_drive_roots_are_read_and_full_is_not_missing() {
        let mut calls = Vec::new();
        let disks = collect(
            (1 << 2) | (1 << 3) | (1 << 4) | (1 << 6),
            |root| root[0] != b'D' as u16,
            |root| {
                assert_eq!(root[1..], [b':' as u16, b'\\' as u16, 0]);
                calls.push(root[0]);
                (root[0] != b'E' as u16)
                    .then(|| DiskSpace::new(4096, 0))
                    .flatten()
            },
        );
        assert_eq!(calls, [b'C' as u16, b'E' as u16, b'G' as u16]);
        assert_eq!(disks[0].space.unwrap().available_bytes, 0);
        assert!(disks[1].space.is_none());
        assert_eq!(disks[2].letter, 'G');
    }
}
