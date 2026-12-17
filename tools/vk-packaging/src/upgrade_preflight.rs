//! A read-only snapshot of a stable local directory. Never authorizes overwrites.
use crate::Result;
use anyhow::ensure;

#[cfg(any(windows, test))]
pub(crate) mod local;
#[cfg(windows)]
pub(crate) use local::check_local_path;

#[derive(Clone, Copy, clap::ValueEnum)]
enum Mode {
    Portable,
    Installed,
}

#[derive(clap::Args)]
pub(crate) struct Args {
    #[arg(long, value_enum)]
    mode: Mode,
    /// Absolute, local Windows installation directory.
    #[arg(long)]
    target: String,
}

// Parse Windows spellings identically on every host, including offline fixtures.
// No filesystem access is allowed until the entire input has passed this check.
pub(crate) fn windows_path(raw: &str, label: &str) -> Result<String> {
    let s = raw.replace('/', "\\");
    let bytes = s.as_bytes();
    ensure!(
        bytes.first().is_some_and(u8::is_ascii_alphabetic) && bytes.get(1..3) == Some(b":\\"),
        "{label} must be an absolute Windows path with a local drive letter."
    );
    let mut out = s[..3].to_string();
    for part in s[3..].split('\\').filter(|part| !matches!(*part, "" | ".")) {
        let stem = part
            .split('.')
            .next()
            .unwrap_or_default()
            .trim_end_matches(' ')
            .to_ascii_uppercase();
        let reserved = matches!(
            stem.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
        ) || stem
            .strip_prefix("COM")
            .or_else(|| stem.strip_prefix("LPT"))
            .is_some_and(|n| {
                matches!(
                    n,
                    "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            });
        ensure!(
            !part.ends_with(['.', ' '])
                && !part.contains(['<', '>', ':', '"', '|', '?', '*'])
                && !part.bytes().any(|b| b < 32)
                && !reserved,
            "{label} contains a reserved or ambiguous path component."
        );
        ensure!(
            part.encode_utf16().count() <= 255,
            "{label} contains a path component longer than 255 UTF-16 code units."
        );
        if out.len() > 3 {
            out.push('\\');
        }
        out.push_str(part);
    }
    Ok(out)
}

pub(crate) fn run(_args: Args) -> i32 {
    #[cfg(not(windows))]
    {
        eprintln!("BLOCKED: Run the preflight on Windows.");
        2
    }
    #[cfg(windows)]
    {
        let report = local::inspect(
            _args.mode,
            &_args.target,
            std::env::var("APPDATA").ok().as_deref(),
            &local::Native,
        );
        println!("{}: {}", report.status, report.detail);
        if let Some(config) = report.config {
            println!("Default configuration for selected mode: {config}");
        }
        match report.status {
            "CLEAR" => 0,
            "REVIEW" => 1,
            _ => 2,
        }
    }
}
