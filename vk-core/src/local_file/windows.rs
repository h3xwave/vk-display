//! Only the fixed volume root is opened by an absolute name. Every remaining
//! operation uses one name relative to an already checked directory handle.
use std::{
    ffi::{OsStr, OsString},
    fs::{File, OpenOptions},
    io::{self, Write},
    mem::{offset_of, size_of, size_of_val},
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
            HANDLE, INVALID_HANDLE_VALUE, OBJ_CASE_INSENSITIVE, RtlNtStatusToDosError,
            UNICODE_STRING,
        },
        Storage::FileSystem::{
            DELETE, FILE_ATTRIBUTE_DEVICE, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_REPARSE_POINT,
            FILE_DISPOSITION_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
            FILE_GENERIC_WRITE, FILE_READ_ATTRIBUTES, FILE_READ_DATA, FILE_RENAME_INFO,
            FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TRAVERSE, FILE_TYPE_DISK,
            FileDispositionInfo, FileRenameInfo, GetDriveTypeW, GetFileType,
            GetFinalPathNameByHandleW, GetVolumeNameForVolumeMountPointW, SYNCHRONIZE,
            SetFileInformationByHandle, VOLUME_NAME_GUID,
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

    pub fn replace(&self, raw: &[u8]) -> io::Result<()> {
        match self.read() {
            Ok(file) => drop(file),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        let name = one_name(OsStr::new(&format!(
            ".vk-local-json-{}.tmp",
            crate::config::random_id()?
        )))?;
        let mut tmp = open_relative(
            &self.dir,
            &name,
            FILE_GENERIC_WRITE | FILE_READ_ATTRIBUTES | DELETE,
            FILE_SHARE,
            FILE_CREATE,
            false,
        )?;
        let result = (|| {
            tmp.write_all(raw)?;
            tmp.sync_all()?;
            rename_here(&tmp, &self.dir, &self.name)
        })();
        if result.is_err() {
            let _ = mark_delete(&tmp);
        }
        result
    }

    pub fn clear(&self) -> io::Result<()> {
        match open_relative(
            &self.dir,
            &self.name,
            FILE_READ_ATTRIBUTES | DELETE,
            FILE_SHARE,
            FILE_OPEN,
            false,
        ) {
            Ok(file) => mark_delete(&file),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }
}

fn ordinary_only() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "ordinary local file required")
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
    let system = handle_name(&system)?;
    let chosen = handle_name(chosen)?;
    Ok(chosen == system
        || chosen
            .strip_prefix(&system)
            .is_some_and(|tail| tail.starts_with('\\')))
}

fn handle_name(file: &File) -> io::Result<String> {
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
    Ok(String::from_utf16_lossy(&path[..len])
        .trim_end_matches('\\')
        .to_lowercase())
}

#[repr(C)]
struct Rename {
    replace: u32,
    directory: HANDLE,
    bytes: u32,
    name: [u16; MAX_NAME + 1],
}
const _: () = {
    assert!(offset_of!(Rename, directory) == offset_of!(FILE_RENAME_INFO, RootDirectory));
    assert!(offset_of!(Rename, bytes) == offset_of!(FILE_RENAME_INFO, FileNameLength));
    assert!(offset_of!(Rename, name) == offset_of!(FILE_RENAME_INFO, FileName));
};

fn rename_here(file: &File, dir: &File, leaf: &[u16]) -> io::Result<()> {
    let mut info = Rename {
        replace: 1,
        directory: dir.as_raw_handle(),
        bytes: (leaf.len() * 2) as u32,
        name: [0; MAX_NAME + 1],
    };
    info.name[..leaf.len()].copy_from_slice(leaf);
    // SAFETY: the checked handle has DELETE; the struct matches FILE_RENAME_INFO
    // and contains a single validated target name and the same live parent handle.
    if unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileRenameInfo,
            (&info as *const Rename).cast(),
            size_of_val(&info) as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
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
        anchored.replace(b"settings replacement").unwrap();
        assert_eq!(read(), "settings replacement");
        anchored.clear().unwrap();
        assert_eq!(anchored.read().unwrap_err().kind(), io::ErrorKind::NotFound);
        drop(anchored);
        std::fs::remove_dir_all(root).unwrap();
    }
}
