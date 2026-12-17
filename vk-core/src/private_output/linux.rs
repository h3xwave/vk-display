//! Pin ordinary directory components and publish complete local files without replacement.
use rustix::{
    fd::OwnedFd,
    fs::{self, AtFlags, Mode, OFlags, RenameFlags},
    io::Errno,
};
use std::{
    fs::File,
    io,
    path::{Component, Path},
};

const DIRECTORY: OFlags = OFlags::PATH
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

pub(super) fn publish_new(
    path: &Path,
    write: impl FnOnce(&mut File) -> io::Result<()>,
) -> io::Result<()> {
    let filename = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    let anchor = if path.is_absolute() { "/" } else { "." };
    let mut directory = fs::open(anchor, DIRECTORY, Mode::empty())?;
    let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    for component in parent.components() {
        match component {
            Component::RootDir | Component::CurDir => {}
            Component::Normal(name) => {
                directory = fs::openat(&directory, name, DIRECTORY, Mode::empty())?;
            }
            _ => return Err(io::ErrorKind::InvalidInput.into()),
        }
    }

    // A new private file is writable through its original handle even when
    // the umask removes all resulting mode bits. A staging directory would
    // instead need search permission and fail under a restrictive umask.
    Stage::create(&directory)?.write_and_publish(filename, write)
}

fn require_private_mode(stat: &fs::Stat) -> io::Result<()> {
    // Check what this filesystem actually reports for the same open object,
    // rather than assuming that the requested creation mode was honored.
    if stat.st_uid != rustix::process::geteuid().as_raw() || stat.st_mode & 0o077 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "private output requires a staging file owned by the current user with no group or other permissions",
        ));
    }
    Ok(())
}

struct Stage<'a> {
    directory: &'a OwnedFd,
    name: String,
    file: File,
    moved: bool,
}

impl<'a> Stage<'a> {
    fn create(directory: &'a OwnedFd) -> io::Result<Self> {
        let name = format!(".vk-private-output-{}.tmp", crate::config::random_id()?);
        let flags =
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let fd = fs::openat(directory, name.as_str(), flags, Mode::RUSR | Mode::WUSR)?;
        Ok(Self {
            directory,
            name,
            file: File::from(fd),
            moved: false,
        })
    }

    fn write_and_publish(
        mut self,
        destination: &std::ffi::OsStr,
        write: impl FnOnce(&mut File) -> io::Result<()>,
    ) -> io::Result<()> {
        // Do not chmod a surprising file, call the writer, or touch the
        // destination on failure. Drop only examines this empty staging entry.
        require_private_mode(&fs::fstat(&self.file)?)?;
        write(&mut self.file)?;
        self.file.sync_all()?;
        self.publish(destination)
    }

    fn still_ours(&self) -> rustix::io::Result<bool> {
        let open = fs::fstat(&self.file)?;
        let pending = fs::statat(
            self.directory,
            self.name.as_str(),
            AtFlags::SYMLINK_NOFOLLOW,
        )?;
        Ok((open.st_dev, open.st_ino) == (pending.st_dev, pending.st_ino))
    }

    fn publish(&mut self, destination: &std::ffi::OsStr) -> io::Result<()> {
        if !self.still_ours()? {
            return Err(io::Error::other("private output staging file changed"));
        }
        match fs::renameat_with(
            self.directory,
            self.name.as_str(),
            self.directory,
            destination,
            RenameFlags::NOREPLACE,
        ) {
            Ok(()) => {
                self.moved = true;
                Ok(())
            }
            Err(Errno::NOSYS | Errno::OPNOTSUPP | Errno::INVAL) => {
                fs::linkat(
                    self.directory,
                    self.name.as_str(),
                    self.directory,
                    destination,
                    AtFlags::empty(),
                )?;
                Ok(())
            }
            Err(error) => Err(error.into()),
        }
    }
}

impl Drop for Stage<'_> {
    fn drop(&mut self) {
        // Check the random staging entry within the same pinned directory.
        // This is best effort in a trusted directory; Linux cannot unlink a
        // pathname conditional on inode identity. Never delete a final name.
        if !self.moved && self.still_ours().unwrap_or(false) {
            let _ = fs::unlinkat(self.directory, self.name.as_str(), AtFlags::empty());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{ffi::OsStr, os::unix::fs::PermissionsExt, path::PathBuf};

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!(
                "vk-private-mode-{}",
                crate::config::random_id().unwrap()
            ));
            std::fs::create_dir(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn rejects_reported_group_or_other_access_before_any_body_write() {
        let root = Fixture::new();
        let fd = fs::open(&root.0, DIRECTORY, Mode::empty()).unwrap();
        let target = root.0.join("existing.out");
        std::fs::write(&target, b"previous complete output").unwrap();
        for (mode, destination) in [(0o640, "existing.out"), (0o602, "new.out")] {
            let stage = Stage::create(&fd).unwrap();
            let staging_name = root.0.join(&stage.name);
            // Fixture-only: emulate the mode a local filesystem might
            // report without mounting anything or changing production logic.
            stage
                .file
                .set_permissions(std::fs::Permissions::from_mode(mode))
                .unwrap();
            assert_eq!(stage.file.metadata().unwrap().len(), 0);
            let error = stage
                .write_and_publish(OsStr::new(destination), |_| {
                    panic!("writer called before checking staging permissions")
                })
                .unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
            assert!(!staging_name.exists());
        }
        assert_eq!(std::fs::read(&target).unwrap(), b"previous complete output");
        assert!(!root.0.join("new.out").exists());
        assert_eq!(std::fs::read_dir(&root.0).unwrap().count(), 1);
    }

    #[test]
    fn reported_owner_must_match_without_requiring_owner_mode_bits() {
        let root = Fixture::new();
        let fd = fs::open(&root.0, DIRECTORY, Mode::empty()).unwrap();
        let stage = Stage::create(&fd).unwrap();
        let mut snapshot = fs::fstat(&stage.file).unwrap();
        for mode in [0o600, 0o400, 0o000] {
            snapshot.st_mode = (snapshot.st_mode & !0o777) | mode;
            require_private_mode(&snapshot).unwrap();
        }
        snapshot.st_uid = snapshot.st_uid.wrapping_add(1);
        assert_eq!(
            require_private_mode(&snapshot).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
    }
}
