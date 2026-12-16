//! Fixed-volume, handle-relative ordinary file access for explicitly selected
//! Windows data files. Callers separately validate file type and bound their reads.

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::AnchoredFile;

#[cfg(not(windows))]
mod unsupported {
    use std::{fs::File, io, path::Path};

    pub struct AnchoredFile(());

    impl AnchoredFile {
        pub fn attach(_: &Path) -> io::Result<Self> {
            Err(io::ErrorKind::Unsupported.into())
        }
        pub fn read(&self) -> io::Result<File> {
            Err(io::ErrorKind::Unsupported.into())
        }
        pub fn replace(&self, _: &[u8]) -> io::Result<()> {
            Err(io::ErrorKind::Unsupported.into())
        }
        pub fn clear(&self) -> io::Result<()> {
            Err(io::ErrorKind::Unsupported.into())
        }
    }
}
#[cfg(not(windows))]
pub use unsupported::AnchoredFile;
