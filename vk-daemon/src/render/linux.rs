//! Use short, directory-relative names without changing final permissions.
use std::{
    ffi::CString,
    fs::File,
    io,
    mem::MaybeUninit,
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{ffi::OsStrExt, fs::MetadataExt},
    },
    path::Path,
};

pub(super) struct Directory(File);

impl Directory {
    pub(super) fn open(path: &Path) -> io::Result<Self> {
        let path =
            CString::new(path.as_os_str().as_bytes()).map_err(|_| io::ErrorKind::InvalidInput)?;
        // SAFETY: path is a live C string. O_PATH needs only lookup access,
        // not permission to list the output directory.
        let fd = unsafe {
            libc::open(
                path.as_ptr(),
                libc::O_PATH | libc::O_DIRECTORY | libc::O_CLOEXEC,
            )
        };
        file_from(fd).map(Self)
    }

    pub(super) fn create(&self, name: &Path) -> io::Result<File> {
        let name = leaf(name)?;
        // SAFETY: the parent fd and NUL-terminated leaf are live. This
        // reserves anew, follows no leaf symlink, and applies the umask
        // just like ordinary create_new. No new directory must be traversed.
        let fd = unsafe {
            libc::openat(
                self.0.as_raw_fd(),
                name.as_ptr(),
                libc::O_CREAT | libc::O_EXCL | libc::O_WRONLY | libc::O_CLOEXEC,
                0o666 as libc::mode_t,
            )
        };
        file_from(fd)
    }

    // True means the operation consumed the temporary filename.
    pub(super) fn publish(&self, from: &Path, to: &Path) -> io::Result<bool> {
        let (src, dst) = (leaf(from)?, leaf(to)?);
        let dir = self.0.as_raw_fd();
        // SAFETY: both names are live NUL-terminated leaves and dir is valid.
        // Use the syscall directly so old glibc need not export renameat2.
        if unsafe {
            libc::syscall(
                libc::SYS_renameat2,
                dir,
                src.as_ptr(),
                dir,
                dst.as_ptr(),
                libc::RENAME_NOREPLACE,
            )
        } == 0
        {
            return Ok(true);
        }
        let error = io::Error::last_os_error();
        if !matches!(
            error.raw_os_error(),
            Some(libc::ENOSYS | libc::EINVAL | libc::EOPNOTSUPP)
        ) {
            return Err(error);
        }
        // SAFETY: same live names and fd as above. The fallback also fails
        // without replacing any existing destination, including a symlink.
        if unsafe { libc::linkat(dir, src.as_ptr(), dir, dst.as_ptr(), 0) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(false)
    }

    pub(super) fn discard(&self, name: &Path, file: &File) -> io::Result<()> {
        let name = leaf(name)?;
        let dir = self.0.as_raw_fd();
        let created = file.metadata()?;
        let mut current = MaybeUninit::<libc::stat>::uninit();
        // SAFETY: the fd and C name are valid; fstatat writes current on success.
        if unsafe {
            libc::fstatat(
                dir,
                name.as_ptr(),
                current.as_mut_ptr(),
                libc::AT_SYMLINK_NOFOLLOW,
            )
        } != 0
        {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: fstatat succeeded and initialized the struct.
        let current = unsafe { current.assume_init() };
        if u128::from(created.dev()) != u128::from(current.st_dev)
            || u128::from(created.ino()) != u128::from(current.st_ino)
        {
            return Err(io::Error::other("temporary output changed; left untouched"));
        }
        // SAFETY: dir pins this parent and name is the reserved staging
        // leaf, never a final path. As documented, use a trusted directory:
        // POSIX cannot combine the inode check and unlink in one operation.
        if unsafe { libc::unlinkat(dir, name.as_ptr(), 0) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

fn leaf(path: &Path) -> io::Result<CString> {
    let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    CString::new(name.as_bytes()).map_err(|_| io::ErrorKind::InvalidInput.into())
}

fn file_from(fd: libc::c_int) -> io::Result<File> {
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: fd is a new, successful open/openat result, owned by this caller.
    Ok(unsafe { File::from_raw_fd(fd) })
}
