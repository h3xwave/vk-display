//! Publish or discard only the object opened when creating this stage.
use std::{
    ffi::OsStr,
    fs::{self, File, OpenOptions},
    io,
    mem::{offset_of, size_of, size_of_val},
    os::windows::{ffi::OsStrExt, fs::OpenOptionsExt, io::AsRawHandle},
    path::Path,
    ptr,
};
use windows_sys::Win32::{
    Globalization::{CSTR_EQUAL, CompareStringOrdinal},
    Storage::FileSystem::{
        DELETE, FILE_CASE_SENSITIVE_INFO, FILE_DISPOSITION_INFO, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_GENERIC_WRITE, FILE_READ_ATTRIBUTES, FILE_RENAME_INFO, FileCaseSensitiveInfo,
        FileDispositionInfo, FileRenameInfo, GetFileInformationByHandleEx,
        SetFileInformationByHandle,
    },
};

pub(super) fn open_stage(path: &Path) -> io::Result<File> {
    // DELETE is for our own new object, not for either final path. Keep
    // the standard sharing flags so we do not require an exclusive open.
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .access_mode(FILE_GENERIC_WRITE | DELETE)
        .open(path)
}

pub(super) fn discard_stage(file: &File) -> io::Result<()> {
    let info = FILE_DISPOSITION_INFO { DeleteFile: true };
    // SAFETY: the stage handle has DELETE access; info is live for the call.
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

pub(super) fn publish_new(to: &Path, file: &File) -> io::Result<bool> {
    let name = wide_path(to)?;
    let offset = offset_of!(FILE_RENAME_INFO, FileName);
    let bytes = size_of_val(name.as_slice());
    let size = (offset + bytes).max(size_of::<FILE_RENAME_INFO>());
    let buffer_size = u32::try_from(size).map_err(|_| io::ErrorKind::InvalidInput)?;
    let name_size =
        u32::try_from(bytes - size_of::<u16>()).map_err(|_| io::ErrorKind::InvalidInput)?;
    // The header's alignment is that of a HANDLE. Use aligned storage for
    // the struct and trailing name. Zero leaves ReplaceIfExists false and
    // RootDirectory NULL, so this rename cannot replace the destination.
    let mut buffer = vec![0usize; size.div_ceil(size_of::<usize>())];
    let info = buffer.as_mut_ptr().cast::<FILE_RENAME_INFO>();
    // SAFETY: info is correctly aligned, sized, initialized, and remains
    // live through the call. The name fits in the allocated trailing space;
    // FileNameLength does not include its trailing NUL.
    if unsafe {
        ptr::addr_of_mut!((*info).FileNameLength).write(name_size);
        ptr::copy_nonoverlapping(
            name.as_ptr(),
            info.cast::<u8>().add(offset).cast(),
            name.len(),
        );
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileRenameInfo,
            info.cast(),
            buffer_size,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(true)
}

fn wide_path(path: &Path) -> io::Result<Vec<u16>> {
    // Rust gives long paths a verbatim prefix. Canonicalize the existing
    // parent only when needed, since the final file must not exist.
    let long_path;
    let path = if path.as_os_str().encode_wide().count() >= 248 {
        let (Some(parent), Some(leaf)) = (path.parent(), path.file_name()) else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        long_path = fs::canonicalize(parent)?.join(leaf);
        &long_path
    } else {
        path
    };
    let mut result: Vec<_> = path.as_os_str().encode_wide().collect();
    if result.contains(&0) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    result.push(0);
    Ok(result)
}

pub(super) fn case_alias(parent: &Path, a: &OsStr, b: &OsStr) -> bool {
    // This is only a fast rejection for known directories. An unsupported
    // query or insufficient read permission must not reject a valid pair.
    // A no-replace rename still enforces the filesystem's rules.
    if !case_insensitive(parent) {
        return false;
    }
    let a: Vec<_> = a.encode_wide().collect();
    let b: Vec<_> = b.encode_wide().collect();
    let (Ok(a_len), Ok(b_len)) = (i32::try_from(a.len()), i32::try_from(b.len())) else {
        return false;
    };
    // SAFETY: pointers and element counts are valid for both UTF-16 slices.
    unsafe { CompareStringOrdinal(a.as_ptr(), a_len, b.as_ptr(), b_len, 1) == CSTR_EQUAL }
}

fn case_insensitive(parent: &Path) -> bool {
    let Ok(dir) = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(parent)
    else {
        return false;
    };
    let mut info = FILE_CASE_SENSITIVE_INFO::default();
    // SAFETY: dir is a live directory handle and info is writable and sized.
    let queried = unsafe {
        GetFileInformationByHandleEx(
            dir.as_raw_handle(),
            FileCaseSensitiveInfo,
            (&mut info as *mut FILE_CASE_SENSITIVE_INFO).cast(),
            size_of_val(&info) as u32,
        )
    };
    queried != 0 && info.Flags == 0
}
