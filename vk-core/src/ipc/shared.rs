use crate::RGBA_BYTES;
use std::{
    io::{self, ErrorKind},
    path::Path,
    sync::atomic::{AtomicU64, Ordering, fence},
};
const SIZE: usize = RGBA_BYTES + 8;
struct Mapping {
    p: *mut AtomicU64,
    _contents: os::Storage,
}
pub struct FrameWriter(Mapping);
pub struct FrameReader(Mapping);
impl FrameWriter {
    pub fn create(dir: &Path, id: &str) -> io::Result<Self> {
        if !super::valid_id(id) {
            return Err(io::Error::new(ErrorKind::InvalidInput, "invalid frame ID"));
        }
        Ok(Self(Mapping::open(dir, id, true)?))
    }
    pub fn publish(&mut self, rgba: &[u8]) -> io::Result<u64> {
        if rgba.len() != RGBA_BYTES {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "invalid frame size",
            ));
        }
        let seq = self
            .0
            .word(0)
            .load(Ordering::Relaxed)
            .wrapping_add(2)
            .max(2);
        self.0.word(0).store(seq - 1, Ordering::SeqCst);
        fence(Ordering::SeqCst);
        for (i, b) in rgba.as_chunks::<8>().0.iter().enumerate() {
            self.0
                .word(i + 1)
                .store(u64::from_ne_bytes(*b), Ordering::Relaxed);
        }
        fence(Ordering::SeqCst);
        self.0.word(0).store(seq, Ordering::SeqCst);
        Ok(seq)
    }
}
impl FrameReader {
    pub fn open(dir: &Path, id: &str) -> io::Result<Self> {
        if !super::valid_id(id) {
            return Err(io::Error::new(ErrorKind::InvalidInput, "invalid frame ID"));
        }
        Ok(Self(Mapping::open(dir, id, false)?))
    }
    /// A None returns no new usable snapshot; caller must not display this scratch buffer.
    pub fn read(&self, last: u64, dst: &mut [u8]) -> io::Result<Option<u64>> {
        if dst.len() != RGBA_BYTES {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "invalid frame size",
            ));
        }
        for _ in 0..3 {
            let a = self.0.word(0).load(Ordering::SeqCst);
            if a == 0 || a == last {
                return Ok(None);
            }
            if !a.is_multiple_of(2) {
                std::hint::spin_loop();
                continue;
            }
            fence(Ordering::SeqCst);
            for (i, px) in dst.as_chunks_mut::<8>().0.iter_mut().enumerate() {
                px.copy_from_slice(&self.0.word(i + 1).load(Ordering::Relaxed).to_ne_bytes());
            }
            fence(Ordering::SeqCst);
            if a == self.0.word(0).load(Ordering::SeqCst) {
                return Ok(Some(a));
            }
        }
        Ok(None)
    }
}
impl Mapping {
    fn open(dir: &Path, id: &str, write: bool) -> io::Result<Self> {
        let (p, s) = os::open(dir, id, write)?;
        debug_assert_eq!(p as usize % std::mem::align_of::<AtomicU64>(), 0);
        Ok(Self {
            p: p.cast(),
            _contents: s,
        })
    }
    fn word(&self, i: usize) -> &AtomicU64 {
        debug_assert!(i < SIZE / 8);
        // The OS mapping is aligned; all shared accesses use AtomicU64.
        unsafe { &*self.p.add(i) }
    }
}
#[cfg(unix)]
mod os {
    use super::*;
    use memmap2::{Mmap, MmapMut, MmapOptions};
    use std::{
        fs::{OpenOptions, remove_file},
        os::unix::fs::OpenOptionsExt,
        path::PathBuf,
    };
    pub enum Storage {
        Write { _map: MmapMut, path: PathBuf },
        Read { _map: Mmap },
    }
    impl Drop for Storage {
        fn drop(&mut self) {
            if let Self::Write { path, .. } = self {
                let _ = remove_file(path);
            }
        }
    }
    pub fn open(dir: &Path, id: &str, write: bool) -> io::Result<(*mut u8, Storage)> {
        let path = dir.join(format!("preview-{id}.map"));
        if write {
            let f = OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&path)?;
            let res = (|| {
                f.set_len(SIZE as u64)?;
                // Only this daemon owns the backing file; no path can be supplied by clients.
                let mut m = unsafe { MmapOptions::new().len(SIZE).map_mut(&f) }?;
                Ok((
                    m.as_mut_ptr(),
                    Storage::Write {
                        _map: m,
                        path: path.clone(),
                    },
                ))
            })();
            if res.is_err() {
                let _ = remove_file(&path);
            }
            res
        } else {
            let f = OpenOptions::new().read(true).open(&path)?;
            if f.metadata()?.len() != SIZE as u64 {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "invalid frame mapping size",
                ));
            }
            let m = unsafe { MmapOptions::new().len(SIZE).map(&f) }?;
            Ok((m.as_ptr().cast_mut(), Storage::Read { _map: m }))
        }
    }
}
#[cfg(windows)]
mod os {
    use super::*;
    use std::ptr::null;
    use windows_sys::Win32::{
        Foundation::{
            CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, INVALID_HANDLE_VALUE,
        },
        System::Memory::{
            CreateFileMappingW, FILE_MAP_READ, FILE_MAP_WRITE, MEMORY_MAPPED_VIEW_ADDRESS,
            MapViewOfFile, OpenFileMappingW, PAGE_READWRITE, UnmapViewOfFile,
        },
    };
    pub struct Storage(HANDLE, MEMORY_MAPPED_VIEW_ADDRESS);
    impl Drop for Storage {
        fn drop(&mut self) {
            unsafe {
                UnmapViewOfFile(self.1);
                CloseHandle(self.0);
            }
        }
    }
    pub fn open(_dir: &Path, id: &str, write: bool) -> io::Result<(*mut u8, Storage)> {
        let name = format!("Local\\vk_display_fb_{id}")
            .encode_utf16()
            .chain([0])
            .collect::<Vec<_>>();
        let h = unsafe {
            if write {
                CreateFileMappingW(
                    INVALID_HANDLE_VALUE,
                    null(),
                    PAGE_READWRITE,
                    0,
                    SIZE as u32,
                    name.as_ptr(),
                )
            } else {
                OpenFileMappingW(FILE_MAP_READ, 0, name.as_ptr())
            }
        };
        if h.is_null() {
            return Err(io::Error::last_os_error());
        }
        if write && unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            unsafe {
                CloseHandle(h);
            }
            return Err(io::Error::new(
                ErrorKind::AlreadyExists,
                "frame map is already owned",
            ));
        }
        let v = unsafe {
            MapViewOfFile(
                h,
                if write { FILE_MAP_WRITE } else { FILE_MAP_READ },
                0,
                0,
                SIZE,
            )
        };
        if v.Value.is_null() {
            let e = io::Error::last_os_error();
            unsafe {
                CloseHandle(h);
            }
            return Err(e);
        }
        Ok((v.Value.cast(), Storage(h, v)))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mapping_roundtrip_and_sequence() {
        let id = crate::config::random_id().unwrap();
        let d = std::env::temp_dir();
        let mut w = FrameWriter::create(&d, &id).unwrap();
        let r = FrameReader::open(&d, &id).unwrap();
        let mut buf = vec![0; RGBA_BYTES];
        assert_eq!(r.read(0, &mut buf).unwrap(), None);
        let data = vec![187; RGBA_BYTES];
        let seq = w.publish(&data).unwrap();
        assert_eq!(r.read(0, &mut buf).unwrap(), Some(seq));
        assert_eq!(data, buf);
        assert_eq!(r.read(seq, &mut buf).unwrap(), None);
        w.publish(&vec![92; RGBA_BYTES]).unwrap();
        assert!(r.read(seq, &mut buf).unwrap().is_some());
        assert!(buf.iter().all(|x| *x == 92));
    }
}
