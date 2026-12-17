//! Independent control client for the child in a private demo profile. It must
//! see the actual wire JSON (including omitted fields), and queue two requests
//! before reading either reply. It never targets the user's default profile.
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering, fence},
    time::Duration,
};

use crate::support::{Running, Scratch, until};

const FRAME_BYTES: usize = 8 + 960 * 360 * 4;
const MAX_PACKET: usize = 256 * 1024;
const TIMEOUT: Duration = Duration::from_secs(2);

fn valid_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn packet(key: &str, command: &Value) -> Result<Vec<u8>> {
    let body = serde_json::to_vec(&json!({"key":key, "cmd":command}))?;
    ensure!(body.len() <= MAX_PACKET, "mock request too large");
    let mut packet = (body.len() as u32).to_le_bytes().to_vec();
    packet.extend_from_slice(&body);
    Ok(packet)
}

fn response(mut reader: impl Read) -> Result<Value> {
    let mut size = [0; 4];
    reader.read_exact(&mut size)?;
    let size = u32::from_le_bytes(size) as usize;
    ensure!(
        (1..=MAX_PACKET).contains(&size),
        "invalid mock control response size"
    );
    let mut bytes = vec![0; size];
    reader.read_exact(&mut bytes)?;
    let value: Value = serde_json::from_slice(&bytes)?;
    ensure!(value["ok"].is_boolean(), "invalid mock reply");
    Ok(value)
}

pub(crate) struct Control {
    key: String,
    root: PathBuf,
}

impl Control {
    pub(crate) fn ready(root: &Scratch, daemon: &mut Running) -> Result<Self> {
        let key_path = root.path().join("config.ipc-key");
        until(8.0, 50, || {
            daemon.check()?;
            let meta = match fs::symlink_metadata(&key_path) {
                Ok(m) => m,
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
                Err(e) => return Err(e.into()),
            };
            ensure!(meta.is_file(), "invalid mock profile");
            if meta.len() == 0 {
                return Ok(None);
            }
            ensure!(meta.len() == 32, "invalid mock profile");
            let key = fs::read_to_string(&key_path)?;
            ensure!(valid_id(&key), "invalid mock profile");
            let ctl = Self {
                key,
                root: root.path().to_owned(),
            };
            match ctl.state() {
                Ok(_) => Ok(Some(ctl)),
                Err(e)
                    if e.downcast_ref::<io::Error>().is_some_and(|e| {
                        matches!(
                            e.kind(),
                            io::ErrorKind::ConnectionRefused
                                | io::ErrorKind::NotFound
                                | io::ErrorKind::TimedOut
                        )
                    }) =>
                {
                    Ok(None)
                }
                Err(e) => Err(e),
            }
        })
    }

    fn connect(&self) -> io::Result<platform::Connection> {
        platform::connect(&format!("vk_display_ctl_{}", self.key))
    }

    pub(crate) fn request(&self, cmd: Value) -> Result<Value> {
        let mut connection = self.connect()?;
        connection.write_all(&packet(&self.key, &cmd)?)?;
        response(connection)
    }

    pub(crate) fn accepted(&self, cmd: Value) -> Result<Value> {
        let op = cmd["op"].as_str().unwrap_or_default().to_owned();
        let reply = self.request(cmd)?;
        ensure!(reply["ok"] == true, "demo daemon rejected {op}");
        Ok(reply)
    }

    pub(crate) fn queued(&self, first: &str, second: &str) -> Result<(Value, Value)> {
        let (mut one, mut two) = (self.connect()?, self.connect()?);
        one.write_all(&packet(&self.key, &json!({"op":first}))?)?;
        two.write_all(&packet(&self.key, &json!({"op":second}))?)?;
        Ok((response(one)?, response(two)?))
    }

    pub(crate) fn state(&self) -> Result<Value> {
        let state = self.accepted(json!({"op":"state"}))?["state"].take();
        ensure!(
            state["mock"] == true && state["demo"] == true,
            "not an isolated demo profile"
        );
        Ok(state)
    }

    pub(crate) fn edit(&self, state: &Value, config: &Value) -> Result<Value> {
        Ok(self.accepted(update(state, config))?["state"].take())
    }

    pub(crate) fn framebuffer(&self, output: bool) -> Result<Frame> {
        let op = if output { "output_frame" } else { "frame" };
        let reply = self.accepted(json!({"op":op}))?;
        let id = reply["frame_id"]
            .as_str()
            .context("missing mock frame ID")?;
        ensure!(valid_id(id), "invalid mock mapping identity");
        platform::open(&self.root, id).map(Frame)
    }
}

pub(crate) fn update(state: &Value, config: &Value) -> Value {
    json!({"op":"update","instance":state["instance"],"base":state["revision"],"config":config})
}

/// Hold a read-only view across the timed edit. Read only two words in that
/// loop, rather than adding a full-frame copy to every latency measurement.
pub(crate) struct Frame(platform::View);

impl Frame {
    fn words(&self) -> &[AtomicU64] {
        let base = self.0.as_ptr();
        // SAFETY: both views enforce FRAME_BYTES and are page-aligned. The
        // daemon publishes aligned AtomicU64 words; readers never mutate them.
        // The view is owned by self and outlives the returned slice.
        unsafe { std::slice::from_raw_parts(base.cast(), FRAME_BYTES / 8) }
    }

    pub(crate) fn pixel(&self) -> Option<[u8; 4]> {
        first_pixel(self.words())
    }

    pub(crate) fn rgb(&self) -> Result<Vec<u8>> {
        until(2.0, 5, || {
            let words = self.words();
            let seq = words[0].load(Ordering::SeqCst);
            if seq == 0 || seq % 2 == 1 {
                return Ok(None);
            }
            fence(Ordering::SeqCst);
            let mut bytes = Vec::with_capacity(960 * 360 * 3);
            for word in &words[1..] {
                let pair = word.load(Ordering::Relaxed).to_ne_bytes();
                bytes.extend_from_slice(&pair[..3]);
                bytes.extend_from_slice(&pair[4..7]);
            }
            fence(Ordering::SeqCst);
            Ok((seq == words[0].load(Ordering::SeqCst)).then_some(bytes))
        })
    }
}

fn first_pixel(words: &[AtomicU64]) -> Option<[u8; 4]> {
    let seq = words[0].load(Ordering::SeqCst);
    if seq == 0 || seq % 2 == 1 {
        return None;
    }
    let [r, g, b, a, ..] = words[1].load(Ordering::SeqCst).to_ne_bytes();
    (seq == words[0].load(Ordering::SeqCst)).then_some([r, g, b, a])
}

#[cfg(target_os = "linux")]
mod platform {
    use super::*;
    use std::os::{
        linux::net::SocketAddrExt,
        unix::net::{SocketAddr, UnixStream},
    };

    pub(super) type Connection = UnixStream;
    pub(super) type View = memmap2::Mmap;

    pub(super) fn connect(name: &str) -> io::Result<Connection> {
        let stream = UnixStream::connect_addr(&SocketAddr::from_abstract_name(name)?)?;
        stream.set_read_timeout(Some(TIMEOUT))?;
        stream.set_write_timeout(Some(TIMEOUT))?;
        Ok(stream)
    }

    pub(super) fn open(root: &Path, id: &str) -> Result<View> {
        let file = fs::File::open(root.join(format!("preview-{id}.map")))?;
        ensure!(
            file.metadata()?.len() == FRAME_BYTES as u64,
            "incorrect preview size"
        );
        // SAFETY: the private child creates the mapping at a fixed length,
        // never truncates it and only publishes atomic words.
        Ok(unsafe { memmap2::MmapOptions::new().len(FRAME_BYTES).map(&file)? })
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::{
        os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
        ptr::{null, null_mut},
        thread,
        time::Instant,
    };
    use windows_sys::Win32::{
        Foundation::{ERROR_NO_DATA, ERROR_PIPE_BUSY},
        System::{
            Memory::{
                FILE_MAP_READ, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, OpenFileMappingW,
                UnmapViewOfFile,
            },
            Pipes::{PIPE_NOWAIT, PeekNamedPipe, SetNamedPipeHandleState},
        },
    };

    pub(super) struct Connection(fs::File, Instant);

    fn pause(end: Instant) -> io::Result<()> {
        if Instant::now() >= end {
            return Err(io::ErrorKind::TimedOut.into());
        }
        thread::sleep(Duration::from_millis(1));
        Ok(())
    }

    pub(super) fn connect(name: &str) -> io::Result<Connection> {
        let end = Instant::now() + TIMEOUT;
        loop {
            match fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(format!(r"\\.\pipe\{name}"))
            {
                Ok(file) => {
                    // SAFETY: file owns the connected pipe; no buffers are retained.
                    if unsafe {
                        SetNamedPipeHandleState(file.as_raw_handle(), &PIPE_NOWAIT, null(), null())
                    } == 0
                    {
                        return Err(io::Error::last_os_error());
                    }
                    return Ok(Connection(file, Instant::now() + TIMEOUT));
                }
                Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) => pause(end)?,
                Err(e) => return Err(e),
            }
        }
    }

    impl Write for Connection {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            // Nonblocking byte pipes need small chunks to make forward progress.
            loop {
                match self.0.write(&bytes[..bytes.len().min(256)]) {
                    Ok(0) if !bytes.is_empty() => pause(self.1)?,
                    Err(e) if e.raw_os_error() == Some(ERROR_NO_DATA as i32) => pause(self.1)?,
                    result => return result,
                }
            }
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Read for Connection {
        fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
            loop {
                let mut count = 0;
                // SAFETY: valid pipe and a writable length; no output buffer is requested.
                if unsafe {
                    PeekNamedPipe(
                        self.0.as_raw_handle(),
                        null_mut(),
                        0,
                        null_mut(),
                        &mut count,
                        null_mut(),
                    )
                } == 0
                {
                    let err = io::Error::last_os_error();
                    if err.raw_os_error() != Some(ERROR_NO_DATA as i32) {
                        return Err(err);
                    }
                }
                if count > 0 {
                    let size = bytes.len().min(count as usize);
                    return self.0.read(&mut bytes[..size]);
                }
                pause(self.1)?;
            }
        }
    }

    pub(super) struct View(MEMORY_MAPPED_VIEW_ADDRESS);
    impl View {
        pub(super) fn as_ptr(&self) -> *const u8 {
            self.0.Value.cast()
        }
    }
    impl Drop for View {
        fn drop(&mut self) {
            // SAFETY: acquired once with MapViewOfFile and never unmapped elsewhere.
            unsafe {
                UnmapViewOfFile(self.0);
            }
        }
    }

    pub(super) fn open(_root: &Path, id: &str) -> Result<View> {
        let name: Vec<u16> = format!(r"Local\vk_display_fb_{id}")
            .encode_utf16()
            .chain([0])
            .collect();
        // SAFETY: name is NUL-terminated, the returned handle is scoped and
        // the read-only view remains valid after its handle is closed.
        unsafe {
            let handle = OpenFileMappingW(FILE_MAP_READ, 0, name.as_ptr());
            if handle.is_null() {
                return Err(io::Error::last_os_error().into());
            }
            let _owned = OwnedHandle::from_raw_handle(handle);
            let view = MapViewOfFile(handle, FILE_MAP_READ, 0, 0, FRAME_BYTES);
            if view.Value.is_null() {
                return Err(io::Error::last_os_error().into());
            }
            Ok(View(view))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reject_incomplete_frame() {
        let words = [
            AtomicU64::new(0),
            AtomicU64::new(u64::from_ne_bytes([1, 2, 3, 255, 0, 0, 0, 0])),
        ];
        assert_eq!(first_pixel(&words), None);
        words[0].store(1, Ordering::SeqCst);
        assert_eq!(first_pixel(&words), None);
        words[0].store(2, Ordering::SeqCst);
        assert_eq!(first_pixel(&words), Some([1, 2, 3, 255]));
    }

    #[test]
    fn bad_reply_sizes_and_truncation() {
        assert!(response(0u32.to_le_bytes().as_slice()).is_err());
        assert!(response((MAX_PACKET as u32 + 1).to_le_bytes().as_slice()).is_err());
        assert!(response(b"\x0b\0\0\0{\"ok\":true".as_slice()).is_err());
        assert_eq!(
            response(b"\x0b\0\0\0{\"ok\":true}".as_slice()).unwrap()["ok"],
            true
        );
    }
}
