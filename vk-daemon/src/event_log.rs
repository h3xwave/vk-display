//! Best-effort system events for the daemon's single service thread.
use std::{
    ffi::OsStr,
    fs::{self, OpenOptions},
    io::{self, Write},
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

const SECONDS_PER_DAY: u64 = 86_400;
const RETAIN_PRIOR_DAYS: u64 = 7;
const MAX_DAILY_BYTES: u64 = 512 * 1024;

pub(super) fn record(root: &Path, message: &str) {
    record_at(root, message, SystemTime::now());
}

fn record_at(root: &Path, message: &str, now: SystemTime) {
    let seconds = now.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    let day = seconds / SECONDS_PER_DAY;
    let directory = root.join("logs");
    if fs::create_dir_all(&directory).is_err()
        || !fs::symlink_metadata(&directory).is_ok_and(|m| m.is_dir())
    {
        return;
    }
    if let Ok(entries) = fs::read_dir(&directory) {
        for entry in entries.flatten() {
            if log_day(&entry.file_name())
                .is_some_and(|n| day.saturating_sub(n) > RETAIN_PRIOR_DAYS)
                && entry.file_type().is_ok_and(|kind| kind.is_file())
            {
                let _ = fs::remove_file(entry.path());
            }
        }
    }

    let message: String = message
        .chars()
        .filter(|c| !c.is_control())
        .take(350)
        .collect();
    let line = format!("{seconds} {message}\n");
    append_if_room(&directory.join(format!("vk-{day}.log")), line.as_bytes());
}

fn log_day(name: &OsStr) -> Option<u64> {
    let day = name.to_str()?.strip_prefix("vk-")?.strip_suffix(".log")?;
    // Only names this logger would generate, never lookalike or backup files.
    if !day.as_bytes().first()?.is_ascii_digit() || (day.len() > 1 && day.starts_with('0')) {
        return None;
    }
    day.parse().ok()
}

fn append_if_room(path: &Path, line: &[u8]) {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        _ => return,
    }

    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // Do not follow a link or wait on a pipe at the daily log path.
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }

    if let Ok(mut file) = options.open(path)
        && file.metadata().is_ok_and(|m| {
            m.is_file() && line.len() as u64 <= MAX_DAILY_BYTES.saturating_sub(m.len())
        })
    {
        // Do not deliberately write a fragment when the daily budget is short.
        // A filesystem error or interruption can still leave a partial record;
        // never truncate an existing log to try to recover it.
        let _ = file.write_all(line);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{env, path::PathBuf, time::Duration};

    struct TestDirectory(PathBuf);

    impl TestDirectory {
        fn new() -> Self {
            let path = env::temp_dir().join(vk_core::config::random_id().unwrap());
            #[cfg(target_os = "linux")]
            {
                use std::os::unix::fs::DirBuilderExt;
                fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
            }
            #[cfg(windows)]
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TestDirectory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn utc(day: u64, seconds_since_midnight: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(day * SECONDS_PER_DAY + seconds_since_midnight)
    }

    #[test]
    fn rotates_at_utc_midnight_and_keeps_the_previous_seven_dates() {
        let test = TestDirectory::new();
        let logs = test.0.join("logs");
        fs::create_dir(&logs).unwrap();
        let keep = [
            "notes.log",
            "vk-+92.log",
            "vk-092.log",
            "vk-92.log.bak",
            "vk-not-a-day.log",
            "vk-103.log", // Keep future files if the system clock moves back.
        ];
        for name in keep.into_iter().chain(["vk-92.log", "vk-93.log"]) {
            fs::write(logs.join(name), b"fixture\n").unwrap();
        }
        let old_directory = logs.join("vk-91.log");
        fs::create_dir(&old_directory).unwrap();

        record_at(&test.0, "before midnight", utc(100, 86_399));
        let current = logs.join("vk-100.log");
        assert!(!logs.join("vk-92.log").exists());
        assert!(logs.join("vk-93.log").exists());
        assert_eq!(fs::read(&current).unwrap(), b"8726399 before midnight\n");

        record_at(&test.0, "after midnight", utc(101, 0));
        assert!(!logs.join("vk-93.log").exists());
        assert_eq!(fs::read(&current).unwrap(), b"8726399 before midnight\n");
        assert_eq!(
            fs::read(logs.join("vk-101.log")).unwrap(),
            b"8726400 after midnight\n"
        );
        for name in keep {
            assert_eq!(fs::read(logs.join(name)).unwrap(), b"fixture\n");
        }
        assert!(old_directory.is_dir());
    }

    #[test]
    fn includes_the_complete_utf8_line_in_the_daily_budget() {
        let test = TestDirectory::new();
        let logs = test.0.join("logs");
        fs::create_dir(&logs).unwrap();
        let message = format!("\0\r{}\nignored after limit", "屏".repeat(350));
        let daily = |day| logs.join(format!("vk-{day}.log"));
        let fixture = |bytes| {
            let mut data = vec![b'x'; bytes];
            *data.last_mut().unwrap() = b'\n';
            data
        };

        let line = format!("8640000 {}\n", "屏".repeat(350));
        let mut exact = fixture(MAX_DAILY_BYTES as usize - line.len());
        fs::write(daily(100), &exact).unwrap();
        record_at(&test.0, &message, utc(100, 0));
        exact.extend_from_slice(line.as_bytes());
        assert_eq!(exact.len(), MAX_DAILY_BYTES as usize);
        assert_eq!(fs::read(daily(100)).unwrap(), exact);
        record_at(&test.0, "another event", utc(100, 1));
        assert_eq!(fs::read(daily(100)).unwrap(), exact);

        let mut short = fixture(MAX_DAILY_BYTES as usize - line.len() + 1);
        fs::write(daily(101), &short).unwrap();
        record_at(&test.0, &message, utc(101, 0));
        assert_eq!(fs::read(daily(101)).unwrap(), short);
        // Skipping an oversized event does not stop smaller events from fitting.
        record_at(&test.0, "ok", utc(101, 1));
        short.extend_from_slice(b"8726401 ok\n");
        assert!(short.len() < MAX_DAILY_BYTES as usize);
        assert_eq!(fs::read(daily(101)).unwrap(), short);

        let legacy = fixture(MAX_DAILY_BYTES as usize + 10);
        fs::write(daily(102), &legacy).unwrap();
        record_at(&test.0, "another event", utc(102, 0));
        assert_eq!(fs::read(daily(102)).unwrap(), legacy);
    }

    #[test]
    fn routine_io_failure_is_ignored() {
        let test = TestDirectory::new();
        let path = test.0.join("logs");
        fs::write(&path, b"not a log directory").unwrap();
        record_at(&test.0, "ignore directory error", utc(100, 0));
        assert_eq!(fs::read(&path).unwrap(), b"not a log directory");

        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        fs::create_dir(path.join("vk-100.log")).unwrap();
        record_at(&test.0, "ignore file error", utc(100, 1));
        assert!(path.join("vk-100.log").is_dir());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn ignores_symlinks_when_pruning_or_selecting_the_current_log() {
        use std::os::unix::fs::symlink;
        let test = TestDirectory::new();
        let logs = test.0.join("logs");
        fs::create_dir(&logs).unwrap();
        let fixture = test.0.join("unrelated");
        fs::write(&fixture, b"contents unchanged").unwrap();
        for name in ["vk-91.log", "vk-100.log"] {
            symlink(&fixture, logs.join(name)).unwrap();
        }
        record_at(&test.0, "not appended to the target", utc(100, 0));
        assert_eq!(fs::read(&fixture).unwrap(), b"contents unchanged");
        for name in ["vk-91.log", "vk-100.log"] {
            assert!(fs::symlink_metadata(logs.join(name)).unwrap().is_symlink());
        }
    }
}
