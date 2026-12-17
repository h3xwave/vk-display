//! Shared, local-only facilities for the two observational commands.

use std::{
    fs::File,
    io,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
pub(crate) fn parse<T: clap::Parser>(args: &[String]) -> Result<Option<T>, String> {
    match T::try_parse_from(args) {
        Ok(opts) => Ok(Some(opts)),
        Err(e) if !e.use_stderr() => {
            print!("{e}");
            Ok(None)
        }
        Err(e) => Err(e.to_string()),
    }
}

// Check the spelling before accessing the filesystem. A mapped drive or
// intermediate link can still be remote: the operator chooses the directory.
pub(crate) fn local_path(path: &str) -> bool {
    let text = path.replace('/', "\\");
    if text.starts_with("\\\\") || text.is_empty() {
        return false;
    }
    let bytes = text.as_bytes();
    let rest = if bytes[0].is_ascii_alphabetic() && bytes.get(1) == Some(&b':') {
        &text[2..]
    } else {
        &text
    };
    rest.split('\\').all(|part| {
        if matches!(part, "" | "." | "..") {
            return true;
        }
        if part.ends_with([' ', '.']) || part.chars().any(|c| c < ' ' || ":*?\"<>|".contains(c)) {
            return false;
        }
        let stem = part
            .split('.')
            .next()
            .unwrap_or("")
            .trim_end_matches(' ')
            .to_ascii_uppercase();
        !matches!(
            stem.as_str(),
            "NUL" | "CON" | "PRN" | "AUX" | "CONIN$" | "CONOUT$"
        ) && !stem
            .strip_prefix("COM")
            .or_else(|| stem.strip_prefix("LPT"))
            .is_some_and(|n| {
                matches!(
                    n,
                    "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
    })
}

pub(crate) fn has_extension(path: &str, extension: &str) -> bool {
    path.rsplit(['/', '\\'])
        .next()
        .and_then(|file| file.rsplit_once('.'))
        .is_some_and(|(name, ext)| !name.is_empty() && ext.eq_ignore_ascii_case(extension))
}

pub(crate) fn new_file(path: &Path) -> Result<File, String> {
    File::create_new(path).map_err(|e| match e.kind() {
        io::ErrorKind::AlreadyExists => "file already exists; use a new file for each run".into(),
        _ => "cannot create output; check directory and permissions".into(),
    })
}

pub(crate) struct Interrupt(Arc<AtomicBool>);

impl Interrupt {
    /// Each invocation runs exactly one subcommand. Wake a pending wait so
    /// Ctrl+C can finish the partial report immediately, even on a long soak.
    pub fn install() -> Result<Self, String> {
        let stop = Arc::new(AtomicBool::new(false));
        let notify = Arc::clone(&stop);
        let owner = thread::current();
        ctrlc::set_handler(move || {
            notify.store(true, Ordering::Release);
            owner.unpark();
        })
        .map_err(|_| "could not install interruption handler")?;
        Ok(Self(stop))
    }

    pub fn requested(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }

    pub fn wait(&self, duration: Duration) -> bool {
        let start = Instant::now();
        while !self.requested() {
            let Some(left) = duration.checked_sub(start.elapsed()) else {
                return true;
            };
            thread::park_timeout(left);
        }
        false
    }
}

fn month_days(year: u64, month: u64) -> u64 {
    match month {
        2 if year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400)) => {
            29
        }
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        1..=12 => 31,
        _ => 0,
    }
}

pub(crate) fn valid_date(date: &str) -> bool {
    let mut fields = date.split('-');
    let mut number = |len: usize| {
        fields
            .next()
            .filter(|s| s.len() == len && s.bytes().all(|d| d.is_ascii_digit()))
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0)
    };
    let (year, month, day) = (number(4), number(2), number(2));
    fields.next().is_none() && year > 0 && (1..=month_days(year, month)).contains(&day)
}

fn timestamp(since_epoch: Duration) -> String {
    let seconds = since_epoch.as_secs();
    let mut days = seconds / 86400;
    // Gregorian leap years repeat every 400 years. Skip whole cycles first.
    let mut year = 1970 + 400 * (days / 146097);
    days %= 146097;
    loop {
        let year_days = 337 + month_days(year, 2);
        if days < year_days {
            break;
        }
        days -= year_days;
        year += 1;
    }
    let mut month = 1;
    while days >= month_days(year, month) {
        days -= month_days(year, month);
        month += 1;
    }
    format!(
        "{year:04}-{month:02}-{:02}T{:02}:{:02}:{:02}.{:03}+00:00",
        days + 1,
        seconds / 3600 % 24,
        seconds / 60 % 60,
        seconds % 60,
        since_epoch.subsec_millis()
    )
}

pub(crate) fn utc_now() -> String {
    timestamp(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leap_years_and_milliseconds() {
        for s in [
            "0000-01-01",
            "2026-02-29",
            "1900-02-29",
            "2026-00-00",
            "2026-04-31",
            "2026-1-2",
            "2026-03-01-00",
        ] {
            assert!(!valid_date(s), "{s}");
        }
        assert!(valid_date("2000-02-29"));
        assert!(valid_date("2024-02-29"));
        assert_eq!(timestamp(Duration::ZERO), "1970-01-01T00:00:00.000+00:00");
        assert_eq!(
            timestamp(Duration::from_millis(951_827_696_345)),
            "2000-02-29T12:34:56.345+00:00"
        );
    }

    #[test]
    fn accepts_regular_windows_names_only() {
        for name in [
            r"C:\records\A-01.json",
            "idle.jsonl",
            "./reports/idle.JSONL",
            r"C:\bench data\资源.jsonl",
            r"..\long-run.jsonl",
        ] {
            assert!(local_path(name), "{name}");
        }
        for name in [
            r"\\server\share\record.json",
            "//host/share/resource.jsonl",
            r"/\host\share\resource.jsonl",
            r"\\?\C:\resource.jsonl",
            r"\\?\UNC\host\share\resource.jsonl",
            r"\\.\pipe\resource.jsonl",
            r"reports\NUL.jsonl",
            r"reports\CONOUT$.JSONL",
            "reports/COM¹.jsonl",
            "COM1.json",
            r"reports\AUX\resource.jsonl",
            r"reports\NUL .jsonl",
            r"C:\data\file:resource.jsonl",
            r"C:\data:stream\resource.jsonl",
            "report.jsonl ",
            "https://example.invalid/a.json",
            "record.json:extra.json",
        ] {
            assert!(!local_path(name), "{name}");
        }
        for bad in ["report.txt", "report.jsonl/.", "report.jsonl ", ".jsonl"] {
            assert!(!has_extension(bad, "jsonl"));
        }
    }
}
