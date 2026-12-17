//! Publish a private local file without opening or overwriting its final name.
use std::{fs::File, io, path::Path};

#[cfg(target_os = "linux")]
mod linux;

pub(crate) fn publish_new(
    destination: &Path,
    write: impl FnOnce(&mut File) -> io::Result<()>,
) -> io::Result<()> {
    #[cfg(windows)]
    return crate::local_file::AnchoredFile::attach(&std::path::absolute(destination)?)?
        .publish_new(write);
    #[cfg(target_os = "linux")]
    return linux::publish_new(destination, write);
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (destination, write);
        Err(io::ErrorKind::Unsupported.into())
    }
}
