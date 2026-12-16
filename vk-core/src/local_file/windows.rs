//! Only the fixed volume root is opened by an absolute name. Every remaining
//! operation uses one name relative to an already checked directory handle.
use std::{
    ffi::{OsStr, OsString},
    fs::{File, OpenOptions},
    io::{self, Seek, Write},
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
            FILE_CREATE, FILE_OPEN, FILE_OPEN_REPARSE_POINT, FILE_RENAME_INFORMATION,
            FILE_SYNCHRONOUS_IO_NONALERT, FileRenameInformation, NtCreateFile,
            NtSetInformationFile,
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

    /// Keep an already verified object stable through a short import. Other
    /// readers may use it, but concurrent writers or deletion must wait.
    pub(crate) fn read_stable(&self) -> io::Result<File> {
        open_relative(
            &self.dir,
            &self.name,
            READ_ACCESS,
            FILE_SHARE_READ,
            FILE_OPEN,
            false,
        )
    }

    /// Create a new ordinary file without replacing an existing name. Until
    /// the caller keeps it, disposal uses this exact handle, not a path.
    pub(crate) fn stage_new(
        &self,
        write: impl FnOnce(&mut File) -> io::Result<()>,
    ) -> io::Result<StagedFile> {
        self.stage(&self.name, FILE_SHARE_READ, write)
    }

    /// Keep the final name absent until the complete file has been synced.
    /// The temporary is exclusively open in the same checked parent.
    pub(crate) fn publish_new(
        &self,
        write: impl FnOnce(&mut File) -> io::Result<()>,
    ) -> io::Result<()> {
        let temporary = format!(".vk-theme-export-{}.tmp", crate::config::random_id()?);
        let temporary = one_name(OsStr::new(&temporary))?;
        let staged = self.stage(&temporary, 0, write)?;
        rename_in_place(staged.0.as_ref().expect("synced file handle"), &self.name)?;
        staged.keep();
        Ok(())
    }

    fn stage(
        &self,
        name: &[u16],
        share: u32,
        write: impl FnOnce(&mut File) -> io::Result<()>,
    ) -> io::Result<StagedFile> {
        let mut file = StagedFile(Some(open_relative(
            &self.dir,
            name,
            READ_ACCESS | FILE_GENERIC_WRITE | DELETE,
            share,
            FILE_CREATE,
            false,
        )?));
        let output = file.0.as_mut().expect("new file handle");
        write(output)?;
        output.sync_all()?;
        Ok(file)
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

/// Owns exactly the still-held newly created file, and cannot remove a file
/// another process might put at the same name after the import is abandoned.
pub(crate) struct StagedFile(Option<File>);

impl StagedFile {
    pub(crate) fn keep(mut self) {
        self.0.take();
    }
}

impl Drop for StagedFile {
    fn drop(&mut self) {
        if let Some(file) = &self.0 {
            let _ = mark_delete(file);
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

/// Use the NT same-directory, no-replace form: a simple basename and a
/// null RootDirectory. The current parent is the one used by open_relative,
/// so no path or second file handle is resolved here by the caller.
fn rename_in_place(file: &File, basename: &[u16]) -> io::Result<()> {
    #[repr(C)]
    struct Rename {
        replace: u32,
        root: HANDLE,
        name_bytes: u32,
        name: [u16; MAX_NAME + 4],
    }
    const _: () = {
        assert!(offset_of!(Rename, root) == offset_of!(FILE_RENAME_INFORMATION, RootDirectory));
        assert!(
            offset_of!(Rename, name_bytes) == offset_of!(FILE_RENAME_INFORMATION, FileNameLength)
        );
        assert!(offset_of!(Rename, name) == offset_of!(FILE_RENAME_INFORMATION, FileName));
        assert!(size_of::<Rename>() >= size_of::<FILE_RENAME_INFORMATION>() + MAX_NAME * 2);
    };

    let mut request = Rename {
        replace: 0,
        root: null_mut(),
        name_bytes: std::mem::size_of_val(basename) as u32,
        name: [0; MAX_NAME + 4],
    };
    request.name[..basename.len()].copy_from_slice(basename);
    let mut status = IO_STATUS_BLOCK::default();
    // SAFETY: file is the live synchronous DELETE handle we just created,
    // the C layout matches FILE_RENAME_INFORMATION, and basename was checked
    // by one_name. The fixed buffer includes the whole counted UTF-16 name.
    let result = unsafe {
        NtSetInformationFile(
            file.as_raw_handle(),
            &mut status,
            (&request as *const Rename).cast(),
            size_of_val(&request) as u32,
            FileRenameInformation,
        )
    };
    if result < 0 {
        // SAFETY: this NTSTATUS came from the native file operation above.
        return Err(io::Error::from_raw_os_error(
            unsafe { RtlNtStatusToDosError(result) } as i32,
        ));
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
