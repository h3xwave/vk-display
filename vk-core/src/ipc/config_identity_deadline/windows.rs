//! Synchronous, non-waiting operations on one owned local byte-pipe handle.
//! This is not overlapped I/O; closing never flushes or leaves a pending buffer.
use std::{
    io::{self, ErrorKind, Read, Write},
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::{ERROR_NO_DATA, GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE},
    Storage::FileSystem::{
        CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING, ReadFile, WriteFile,
    },
    System::Pipes::{PIPE_NOWAIT, PIPE_READMODE_BYTE, SetNamedPipeHandleState},
};

pub(super) struct LocalPipe(OwnedHandle);

impl LocalPipe {
    // The only caller uses Endpoint::name (a fixed prefix + validated hex key).
    pub(super) fn open(name: &str) -> io::Result<Self> {
        let path: Vec<u16> = format!(r"\\.\pipe\{name}")
            .encode_utf16()
            .chain([0])
            .collect();
        // CreateFile reports a busy local listener immediately; no WaitNamedPipe.
        let raw = unsafe {
            CreateFileW(
                path.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                null(),
                OPEN_EXISTING,
                0,
                null_mut(),
            )
        };
        if raw == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
        let mode = PIPE_READMODE_BYTE | PIPE_NOWAIT;
        if unsafe { SetNamedPipeHandleState(handle.as_raw_handle(), &mode, null(), null()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(handle))
    }
}

impl Read for LocalPipe {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        let mut received = 0;
        let ok = unsafe {
            ReadFile(
                self.0.as_raw_handle(),
                output.as_mut_ptr(),
                output.len() as u32,
                &mut received,
                null_mut(),
            )
        };
        if ok != 0 {
            return Ok(received as usize);
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(ERROR_NO_DATA as i32) {
            Err(ErrorKind::WouldBlock.into())
        } else {
            Err(error)
        }
    }
}

impl Write for LocalPipe {
    fn write(&mut self, input: &[u8]) -> io::Result<usize> {
        let mut sent = 0;
        let ok = unsafe {
            WriteFile(
                self.0.as_raw_handle(),
                input.as_ptr(),
                input.len() as u32,
                &mut sent,
                null_mut(),
            )
        };
        if ok != 0 {
            Ok(sent as usize)
        } else {
            Err(io::Error::last_os_error())
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
