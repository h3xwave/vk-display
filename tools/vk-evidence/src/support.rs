use std::{
    fs::File,
    io::{self, ErrorKind, Read, Write},
    path::Path,
    process::{Child, Command, ExitStatus, Output, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};

/// Only this run's disposable profiles are ever removed.
pub(crate) struct Scratch(tempfile::TempDir);
impl Scratch {
    pub(crate) fn new() -> io::Result<Self> {
        let mut builder = tempfile::Builder::new();
        builder.prefix("vk-evidence-");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(std::fs::Permissions::from_mode(0o700));
        }
        builder.tempdir().map(Self)
    }

    pub(crate) fn path(&self) -> &Path {
        self.0.path()
    }
}

/// Never leave a mock running if the caller returns early, including on timeout.
pub(crate) struct Running(pub(crate) Child);

impl Drop for Running {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

impl Running {
    pub(crate) fn check(&mut self) -> Result<()> {
        if let Some(status) = self.0.try_wait()? {
            bail!("child process exited early ({status})");
        }
        Ok(())
    }

    pub(crate) fn wait_until(&mut self, deadline: Instant) -> io::Result<ExitStatus> {
        loop {
            if let Some(status) = self.0.try_wait()? {
                return Ok(status);
            }
            if Instant::now() >= deadline {
                return Err(ErrorKind::TimedOut.into());
            }
            thread::sleep(Duration::from_millis(5));
        }
    }
}

/// Read stdout concurrently to avoid pipe backpressure; never log or persist raw
/// status text. Both the child and the read share a single absolute timeout.
pub(crate) fn timed_output(cmd: &mut Command, timeout: Duration) -> io::Result<Output> {
    const MAX: u64 = 2 * 1024 * 1024;
    let end = Instant::now() + timeout;
    let mut child = Running(
        cmd.stdin(Stdio::null())
            .stderr(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()?,
    );
    let stdout = child.0.stdout.take().expect("stdout explicitly piped");
    let (tx, rx) = mpsc::sync_channel(1);
    thread::Builder::new().spawn(move || {
        let mut bytes = Vec::new();
        let result = stdout.take(MAX + 1).read_to_end(&mut bytes).and_then(|n| {
            if n as u64 > MAX {
                Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "command output exceeds size limit",
                ))
            } else {
                Ok(bytes)
            }
        });
        let _ = tx.send(result);
    })?;
    let stdout = rx
        .recv_timeout(end.saturating_duration_since(Instant::now()))
        .map_err(|_| io::Error::from(ErrorKind::TimedOut))??;
    Ok(Output {
        status: child.wait_until(end)?,
        stdout,
        stderr: Vec::new(),
    })
}

pub(crate) fn checked(cmd: &mut Command, seconds: u64) -> Result<Vec<u8>> {
    let result = timed_output(cmd, Duration::from_secs(seconds))?;
    if !result.status.success() {
        bail!(
            "{} failed ({})",
            cmd.get_program().to_string_lossy(),
            result.status
        );
    }
    Ok(result.stdout)
}

pub(crate) fn until<T>(
    seconds: f64,
    poll_ms: u64,
    mut check: impl FnMut() -> Result<Option<T>>,
) -> Result<T> {
    let end = Instant::now() + Duration::from_secs_f64(seconds);
    loop {
        if let Some(result) = check()? {
            return Ok(result);
        }
        if Instant::now() >= end {
            bail!("timed out awaiting the expected mock result");
        }
        thread::sleep(Duration::from_millis(poll_ms));
    }
}

pub(crate) fn file_sha256(path: &Path) -> Result<String> {
    let mut hash = Sha256::new();
    io::copy(&mut File::open(path)?, &mut hash)?;
    Ok(format!("{:x}", hash.finalize()))
}

pub(crate) fn emit(output: Option<&Path>, text: &str) -> Result<()> {
    if let Some(path) = output {
        let mut file =
            File::create_new(path).with_context(|| format!("cannot create {}", path.display()))?;
        file.write_all(text.as_bytes())?;
    }
    print!("{text}");
    Ok(())
}
