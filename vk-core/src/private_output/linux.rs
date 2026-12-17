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
    let mut stage = Stage::create(&directory)?;
    write(&mut stage.file)?;
    stage.file.sync_all()?;
    stage.publish(filename)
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
