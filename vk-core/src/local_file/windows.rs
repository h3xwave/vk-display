//! Only the fixed volume root is opened by an absolute name. Every remaining
//! operation uses one name relative to an already checked directory handle.
use std::{
    ffi::{OsStr, OsString},
    fs::{File, OpenOptions},
    io::{self, Seek, Write},
    mem::{size_of, size_of_val},
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        fs::{MetadataExt, OpenOptionsExt},
        io::{AsRawHandle, FromRawHandle},
    },
    path::{Component, Path, Prefix},
    ptr::{null, null_mut},
};
use windows_sys::{
    Wdk::{
        Foundation::OBJECT_ATTRIBUTES,
        Storage::FileSystem::{
            FILE_CREATE, FILE_OPEN, FILE_OPEN_REPARSE_POINT, FILE_SYNCHRONOUS_IO_NONALERT,
            NtCreateFile,
        },
    },
    Win32::{
        Foundation::{
            INVALID_HANDLE_VALUE, OBJ_CASE_INSENSITIVE, RtlNtStatusToDosError, UNICODE_STRING,
        },
        Storage::FileSystem::{
            DELETE, FILE_ATTRIBUTE_DEVICE, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_REPARSE_POINT,
            FILE_DISPOSITION_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
            FILE_GENERIC_WRITE, FILE_READ_ATTRIBUTES, FILE_READ_DATA, FILE_SHARE_DELETE,
            FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TRAVERSE, FILE_TYPE_DISK, FileDispositionInfo,
            GetDriveTypeW, GetFileType, GetFinalPathNameByHandleW,
            GetVolumeNameForVolumeMountPointW, SYNCHRONIZE, SetFileInformationByHandle,
            VOLUME_NAME_GUID,
        },
        System::{
            IO::IO_STATUS_BLOCK, SystemInformation::GetSystemWindowsDirectoryW,
            WindowsProgramming::DRIVE_FIXED,
        },
    },
};

const DIR_ACCESS: u32 = FILE_TRAVERSE | FILE_READ_ATTRIBUTES | SYNCHRONIZE;
const DIRECTORY_SHARE: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE;
const FILE_SHARE: u32 = DIRECTORY_SHARE | FILE_SHARE_DELETE;
const READ_ACCESS: u32 = FILE_READ_DATA | FILE_READ_ATTRIBUTES | SYNCHRONIZE;
const MAX_NAME: usize = 255;

/// A verified parent on a fixed local volume and one literal child name.
pub struct AnchoredFile {
    dir: File,
    name: Vec<u16>,
}

impl AnchoredFile {
    /// Pin a trustworthy ordinary parent. No leaf is read here.
    pub fn attach(path: &Path) -> io::Result<Self> {
        let leaf = path.file_name().ok_or_else(ordinary_only)?;
        let dir = directory(path.parent().ok_or_else(ordinary_only)?)?;
        if is_windows_directory(&dir)? {
            return Err(ordinary_only());
        }
        Ok(Self {
            dir,
            name: one_name(leaf)?,
        })
    }

    /// Reopen the same filename only, without opening its original absolute
    /// pathname again. Normal writers may atomically replace it between ticks.
    pub fn read(&self) -> io::Result<File> {
        open_relative(
            &self.dir,
            &self.name,
            READ_ACCESS,
            FILE_SHARE,
            FILE_OPEN,
            false,
        )
    }

    /// Derive a companion relative to this same checked directory, using the
    /// existing profile's actual directory-entry name rather than the spelling
    /// used by the caller or the file ID changed by ordinary atomic saves.
    pub fn profile_companion(&self, suffix: &str) -> io::Result<(Self, String)> {
        let owner = self.actual_basename(&self.name)?;
        let name = one_name(OsStr::new(&format!("{owner}{suffix}")))?;
        Ok((
            Self {
                dir: self.dir.try_clone()?,
                name,
            },
            owner,
        ))
    }

    /// Compare historical spellings using the anchored parent filesystem's
    /// matching rules. Case-sensitive directories retain two distinct names.
    pub fn resolves_profile_name(&self, saved: &str, actual: &str) -> bool {
        one_name(OsStr::new(saved))
            .and_then(|name| self.actual_basename(&name))
            .is_ok_and(|name| name == actual)
    }

    fn actual_basename(&self, name: &[u16]) -> io::Result<String> {
        let profile = open_relative(
            &self.dir,
            name,
            FILE_READ_ATTRIBUTES | SYNCHRONIZE,
            FILE_SHARE,
            FILE_OPEN,
            false,
        )?;
        let path = normalized_path(&profile)?;
        Path::new(&path)
            .file_name()
            .and_then(OsStr::to_str)
            .map(str::to_owned)
            .ok_or_else(ordinary_only)
    }

    /// Create a new sidecar or update an already owned file. When a name is
    /// present, the proof and the write use one exclusive ordinary-file handle.
    pub fn write_owned(&self, raw: &[u8], owns: impl FnOnce(&mut File) -> bool) -> io::Result<()> {
        let access = READ_ACCESS | FILE_GENERIC_WRITE;
        let (mut file, created) =
            match open_relative(&self.dir, &self.name, access, 0, FILE_OPEN, false) {
                Ok(mut file) => {
                    if !owns(&mut file) {
                        return Err(not_owned());
                    }
                    (file, false)
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => (
                    open_relative(
                        &self.dir,
                        &self.name,
                        access | DELETE,
                        0,
                        FILE_CREATE,
                        false,
                    )?,
                    true,
                ),
                Err(e) => return Err(e),
            };
        let result = (|| {
            file.rewind()?;
            file.write_all(raw)?;
            file.set_len(raw.len() as u64)?;
            file.sync_all()
        })();
        if created && result.is_err() {
            let _ = mark_delete(&file);
        }
        result
    }

    /// Delete only an existing sidecar proved by reading this same exclusive handle.
    pub fn clear_owned(&self, owns: impl FnOnce(&mut File) -> bool) -> io::Result<()> {
        match open_relative(
            &self.dir,
            &self.name,
            READ_ACCESS | DELETE,
            0,
            FILE_OPEN,
            false,
        ) {
            Ok(mut file) => {
                if !owns(&mut file) {
                    return Err(not_owned());
                }
                mark_delete(&file)
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }
}

fn ordinary_only() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "ordinary local file required")
}

fn not_owned() -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, "unrecognized sidecar")
}

fn one_name(name: &OsStr) -> io::Result<Vec<u16>> {
    let name: Vec<_> = name.encode_wide().collect();
    if name.is_empty()
        || name.len() > MAX_NAME
        || name
            .last()
            .is_some_and(|x| *x == u16::from(b'.') || *x == u16::from(b' '))
        || name
            .iter()
            .any(|&x| u8::try_from(x).is_ok_and(|byte| byte < 32 || b"\\/:<>\"|?*".contains(&byte)))
    {
        return Err(ordinary_only());
    }
    Ok(name)
}

fn directory(path: &Path) -> io::Result<File> {
    let mut components = path.components();
    let Some(Component::Prefix(prefix)) = components.next() else {
        return Err(ordinary_only());
    };
    let Prefix::Disk(letter) = prefix.kind() else {
        return Err(ordinary_only());
    };
    if !matches!(components.next(), Some(Component::RootDir)) {
        return Err(ordinary_only());
    }
    let mut dir = fixed_volume_root(letter)?;
    for component in components {
        let Component::Normal(name) = component else {
            return Err(ordinary_only());
        };
        dir = open_relative(
            &dir,
            &one_name(name)?,
            DIR_ACCESS,
            DIRECTORY_SHARE,
            FILE_OPEN,
            true,
        )?;
    }
    Ok(dir)
}

fn fixed_volume_root(letter: u8) -> io::Result<File> {
    let drive = [u16::from(letter), u16::from(b':'), u16::from(b'\\'), 0];
    let mut volume = [0; 64];
    // SAFETY: drive is NUL-terminated, and volume is a writable WCHAR buffer.
    if unsafe { GetDriveTypeW(drive.as_ptr()) } != DRIVE_FIXED
        || unsafe {
            GetVolumeNameForVolumeMountPointW(
                drive.as_ptr(),
                volume.as_mut_ptr(),
                volume.len() as u32,
            )
        } == 0
    {
        return Err(ordinary_only());
    }
    let end = volume
        .iter()
        .position(|&c| c == 0)
        .ok_or_else(ordinary_only)?;
    // Open the returned volume identity, not a drive path whose mapping can change.
    // SAFETY: successful volume lookup above returned a NUL-terminated volume name.
    if end == 0 || unsafe { GetDriveTypeW(volume.as_ptr()) } != DRIVE_FIXED {
        return Err(ordinary_only());
    }
    let root = OpenOptions::new()
        .access_mode(DIR_ACCESS)
        .share_mode(DIRECTORY_SHARE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(OsString::from_wide(&volume[..end]))?;
    verify(root, true)
}

fn open_relative(
    parent: &File,
    name: &[u16],
    access: u32,
    share: u32,
    action: u32,
    dir: bool,
) -> io::Result<File> {
    let length = (name.len() * 2) as u16;
    let file_name = UNICODE_STRING {
        Length: length,
        MaximumLength: length,
        Buffer: name.as_ptr().cast_mut(),
    };
    let attributes = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: parent.as_raw_handle(),
        ObjectName: &file_name,
        Attributes: OBJ_CASE_INSENSITIVE,
        SecurityDescriptor: null(),
        SecurityQualityOfService: null(),
    };
    let mut handle = null_mut();
    let mut status = IO_STATUS_BLOCK::default();
    // SAFETY: `name` is one validated, counted component, anchored to a live
    // directory. This is also the final component of this call, so the documented
    // OPEN_REPARSE_POINT option prevents following it, even for a directory.
    // The synchronous access mask and buffers live for the duration of the call.
    let result = unsafe {
        NtCreateFile(
            &mut handle,
            access,
            &attributes,
            &mut status,
            null(),
            FILE_ATTRIBUTE_NORMAL,
            share,
            action,
            FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT,
            null(),
            0,
        )
    };
    if result < 0 {
        // SAFETY: RtlNtStatusToDosError takes the NTSTATUS returned above.
        return Err(io::Error::from_raw_os_error(
            unsafe { RtlNtStatusToDosError(result) } as i32,
        ));
    }
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return Err(ordinary_only());
    }
    // SAFETY: NtCreateFile returned a new owned handle after success.
    verify(unsafe { File::from_raw_handle(handle) }, dir)
}

fn verify(file: File, dir: bool) -> io::Result<File> {
    let metadata = file.metadata()?;
    let forbidden = FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_DEVICE;
    // SAFETY: the file owns a valid Windows handle for the duration of the query.
    if unsafe { GetFileType(file.as_raw_handle()) } != FILE_TYPE_DISK
        || metadata.file_attributes() & forbidden != 0
        || if dir {
            !metadata.is_dir()
        } else {
            !metadata.is_file()
        }
    {
        return Err(ordinary_only());
    }
    Ok(file)
}

fn is_windows_directory(chosen: &File) -> io::Result<bool> {
    let mut system = [0; 512];
    // SAFETY: `system` is a writable WCHAR buffer; the length is in WCHARs.
    let len =
        unsafe { GetSystemWindowsDirectoryW(system.as_mut_ptr(), system.len() as u32) } as usize;
    if len == 0 || len >= system.len() {
        return Err(ordinary_only());
    }
    let system = directory(Path::new(&OsString::from_wide(&system[..len])))?;
    let system = windows_directory_key(&system)?;
    let chosen = windows_directory_key(chosen)?;
    Ok(chosen == system
        || chosen
            .strip_prefix(&system)
            .is_some_and(|tail| tail.starts_with('\\')))
}

fn windows_directory_key(file: &File) -> io::Result<String> {
    Ok(normalized_path(file)?
        .to_string_lossy()
        .trim_end_matches('\\')
        .to_lowercase())
}

fn normalized_path(file: &File) -> io::Result<OsString> {
    let mut path = [0; 1024];
    // SAFETY: live checked filesystem handle; output buffer is measured in WCHARs.
    let len = unsafe {
        GetFinalPathNameByHandleW(
            file.as_raw_handle(),
            path.as_mut_ptr(),
            path.len() as u32,
            VOLUME_NAME_GUID,
        )
    } as usize;
    if len == 0 || len >= path.len() {
        return Err(ordinary_only());
    }
    Ok(OsString::from_wide(&path[..len]))
}

fn mark_delete(file: &File) -> io::Result<()> {
    let info = FILE_DISPOSITION_INFO { DeleteFile: true };
    // SAFETY: the checked file handle has DELETE, and info has the API's layout.
    if unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            (&info as *const FILE_DISPOSITION_INFO).cast(),
            size_of_val(&info) as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn ordinary_file_reopens_current_name_after_same_directory_atomic_replace() {
        let root = std::env::temp_dir().join(crate::config::random_id().unwrap());
        std::fs::create_dir(&root).unwrap();
        let path = root.join("ordinary.txt");
        std::fs::write(&path, b"first").unwrap();
        let anchored = AnchoredFile::attach(&path).unwrap();
        let read = || {
            let mut contents = String::new();
            anchored
                .read()
                .unwrap()
                .read_to_string(&mut contents)
                .unwrap();
            contents
        };
        assert_eq!(read(), "first");
        let staging = root.join("producer.tmp");
        std::fs::write(&staging, b"producer replacement").unwrap();
        std::fs::rename(&staging, &path).unwrap();
        assert_eq!(read(), "producer replacement");
        assert_eq!(
            anchored
                .write_owned(b"settings replacement", |_| false)
                .unwrap_err()
                .kind(),
            io::ErrorKind::PermissionDenied,
        );
        assert_eq!(
            anchored.clear_owned(|_| false).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied,
        );
        assert_eq!(read(), "producer replacement");
        drop(anchored);
        std::fs::remove_dir_all(root).unwrap();
    }
}
