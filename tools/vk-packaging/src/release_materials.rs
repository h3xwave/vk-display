//! Read only the explicitly named release files. Hashes are not attestations.
use crate::{hash_exact, sha256};
use anyhow::{Context, Result, ensure};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions},
    io::Read,
    path::{Component, Path, PathBuf},
};

const SUMS: &str = "SHA256SUMS";
const NOTES: &str = "RELEASE_NOTES.md";
const MAX_SUMS: u64 = 8192;
const MAX_NOTES: u64 = 256 * 1024;
const MAX_FILE: u64 = 1024 * 1024 * 1024;

#[derive(clap::Args)]
pub(crate) struct Args {
    /// Trusted, stable local staging directory.
    #[arg(long)]
    directory: PathBuf,
    /// Explicit version or v-tag, for instance v0.2.0-rc.1.
    #[arg(long,value_parser=version_tag)]
    version: String,
}

fn version_tag(text: &str) -> std::result::Result<String, String> {
    fn numeric(s: &str) -> bool {
        !s.is_empty() && s.bytes().all(|n| n.is_ascii_digit())
    }
    fn leading(s: &str) -> bool {
        s.len() > 1 && s.starts_with('0')
    }
    fn ids(s: &str, pre: bool) -> bool {
        s.split('.').all(|id| {
            !id.is_empty()
                && id.bytes().all(|n| n.is_ascii_alphanumeric() || n == b'-')
                && !(pre && numeric(id) && leading(id))
        })
    }
    let number = text.strip_prefix('v').unwrap_or(text);
    let (core, build) = number
        .split_once('+')
        .map_or((number, None), |(l, r)| (l, Some(r)));
    let (version, pre) = core
        .split_once('-')
        .map_or((core, None), |(l, r)| (l, Some(r)));
    if number.len() <= 64
        && version.split('.').count() == 3
        && version.split('.').all(|v| numeric(v) && !leading(v))
        && pre.is_none_or(|v| ids(v, true))
        && build.is_none_or(|v| ids(v, false))
    {
        Ok(format!("v{number}"))
    } else {
        Err("use an explicit version such as v0.2.0 or v0.2.0-rc.1".into())
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Stamp {
    size: u64,
    mode: u32,
    device: u64,
    id: u64,
    modified: std::time::SystemTime,
    change: i128,
}
#[cfg(unix)]
fn stamp(meta: fs::Metadata) -> Result<Stamp> {
    use std::os::unix::fs::MetadataExt;
    Ok(Stamp {
        size: meta.len(),
        mode: meta.mode(),
        device: meta.dev(),
        id: meta.ino(),
        modified: meta.modified()?,
        change: i128::from(meta.ctime()) * 1_000_000_000 + i128::from(meta.ctime_nsec()),
    })
}
#[cfg(windows)]
fn file_stamp(file: &File) -> Result<Stamp> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the borrowed File owns a live handle and info is writable for this call.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let join = |u: u32, l: u32| (u64::from(u) << 32) | u64::from(l);
    Ok(Stamp {
        size: join(info.nFileSizeHigh, info.nFileSizeLow),
        mode: info.dwFileAttributes,
        device: info.dwVolumeSerialNumber.into(),
        id: join(info.nFileIndexHigh, info.nFileIndexLow),
        modified: file.metadata()?.modified()?,
        change: join(
            info.ftCreationTime.dwHighDateTime,
            info.ftCreationTime.dwLowDateTime,
        )
        .into(),
    })
}
#[cfg(unix)]
fn file_stamp(file: &File) -> Result<Stamp> {
    stamp(file.metadata()?)
}

fn inspect_path(path: &Path, directory: bool) -> Result<Stamp> {
    #[cfg(windows)]
    crate::upgrade_preflight::check_local_path(path, directory)?;
    let meta = path.symlink_metadata()?;
    ensure!(
        if directory {
            meta.is_dir()
        } else {
            meta.is_file()
        },
        "expected ordinary local paths without links or placeholders"
    );
    #[cfg(unix)]
    {
        stamp(meta)
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
        };
        let file = OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        file_stamp(&file)
    }
}

/// Distinguish inconsistent release materials (1) from uncheckable paths (2).
#[derive(Debug)]
struct InputError;
impl std::fmt::Display for InputError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("unstable or unavailable local input")
    }
}
impl std::error::Error for InputError {}

struct Directory {
    path: PathBuf,
    stamp: Stamp,
    files: BTreeMap<String, Stamp>,
}

impl Directory {
    fn open(path: &Path) -> Result<Self> {
        ensure!(
            !path.as_os_str().is_empty()
                && !path.components().any(|c| c == Component::ParentDir)
                && !path.to_string_lossy().starts_with("//")
                && !path.to_string_lossy().starts_with(r"\\"),
            "choose a normal local directory"
        );
        let path = std::path::absolute(path)?;
        ensure!(
            path.parent().is_some(),
            "choose a dedicated directory, not a filesystem root"
        );
        #[cfg(unix)]
        for parent in path.ancestors() {
            ensure!(
                parent.symlink_metadata()?.is_dir(),
                "indirect candidate path"
            )
        }
        let stamp = inspect_path(&path, true)?;
        Ok(Self {
            path,
            stamp,
            files: BTreeMap::new(),
        })
    }
    fn names(&self, expected: &[String]) -> Result<BTreeSet<String>> {
        let mut found = BTreeSet::new();
        for (i, entry) in fs::read_dir(&self.path)?.enumerate() {
            ensure!(i < 1024, InputError);
            let name = entry?.file_name();
            if let Some(actual) = name.to_str()
                && let Some(canonical) = expected.iter().find(|n| n.eq_ignore_ascii_case(actual))
            {
                ensure!(
                    actual == canonical,
                    "incorrect filename spelling: expected {canonical}"
                );
                found.insert(canonical.clone());
            }
        }
        Ok(found)
    }
    fn read<T>(
        &mut self,
        name: &str,
        limit: u64,
        read: impl FnOnce(&mut File, u64) -> Result<T>,
    ) -> Result<T> {
        let path = self.path.join(name);
        let before = inspect_path(&path, false).context(InputError)?;
        ensure!(
            (1..=limit).contains(&before.size),
            "{name}: empty or exceeds its {limit}-byte limit"
        );
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.custom_flags(
                windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT,
            );
        }
        let mut file = options.open(path)?;
        ensure!(file_stamp(&file)? == before, InputError);
        let data = read(&mut file, before.size).context(InputError)?;
        ensure!(file_stamp(&file)? == before, InputError);
        self.files.insert(name.into(), before);
        Ok(data)
    }
    fn text(&mut self, name: &str, limit: u64) -> Result<Vec<u8>> {
        self.read(name, limit, |file, size| {
            let mut bytes = Vec::new();
            file.take(size + 1).read_to_end(&mut bytes)?;
            ensure!(
                bytes.len() as u64 == size,
                "candidate changed during reading"
            );
            Ok(bytes)
        })
    }
    fn stable(&self) -> Result<()> {
        ensure!(
            inspect_path(&self.path, true)? == self.stamp,
            "directory changed while checking materials"
        );
        for (name, mark) in &self.files {
            ensure!(
                &inspect_path(&self.path.join(name), false)? == mark,
                "file changed during verification; restage and retry"
            );
        }
        Ok(())
    }
}

fn manifest(data: &[u8], expected: &[String], label: &str) -> Result<BTreeMap<String, String>> {
    ensure!(data.is_ascii(), "{label}: expected ASCII checksums");
    let mut result = BTreeMap::new();
    for line in std::str::from_utf8(data)?.lines() {
        let (digest, name) = line.split_at_checked(64).context("invalid checksum line")?;
        let name = name
            .strip_prefix("  ")
            .or_else(|| name.strip_prefix(" *"))
            .context("invalid checksum separator")?;
        ensure!(
            digest.bytes().all(|b| b.is_ascii_hexdigit()),
            "{label}: invalid checksum line"
        );
        ensure!(
            expected.iter().any(|x| x == name)
                && result
                    .insert(name.into(), digest.to_ascii_lowercase())
                    .is_none(),
            "{label}: unexpected name or repeated entry"
        );
    }
    ensure!(
        result.len() == expected.len(),
        "{label}: missing required checksums"
    );
    Ok(result)
}

fn check(folder: &Path, tag: &str) -> Result<(BTreeMap<String, String>, usize)> {
    let mut directory = Directory::open(folder).context(InputError)?;
    let prefix = format!("vk-display-{tag}-windows-x64");
    let binaries = [
        format!("{prefix}-setup.exe"),
        format!("{prefix}-portable.zip"),
    ];
    let mut names = vec![
        binaries[0].clone(),
        binaries[1].clone(),
        NOTES.into(),
        SUMS.into(),
    ];
    names.extend(binaries.iter().map(|name| format!("{name}.sha256")));
    let found = directory.names(&names)?;
    for name in &names[..4] {
        ensure!(found.contains(name), "missing: {name}");
    }
    let listed = manifest(&directory.text(SUMS, MAX_SUMS)?, &names[..3], SUMS)?;
    let notes = directory.text(NOTES, MAX_NOTES)?;
    let mut lines = std::str::from_utf8(&notes)
        .context("release notes must be UTF-8")?
        .trim_start_matches('\u{feff}')
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    ensure!(
        lines.next() == Some(&format!("# VK Display {tag}")) && lines.next().is_some(),
        "{NOTES}: include the matching version heading and a notes body"
    );
    let mut observed = BTreeMap::from([(NOTES.to_owned(), sha256(&notes))]);
    for name in &binaries {
        observed.insert(
            name.clone(),
            directory.read(name, MAX_FILE, |file, size| hash_exact(file, size))?,
        );
    }
    for (name, actual) in &observed {
        ensure!(
            listed[name] == *actual,
            "{name}: SHA-256 does not match {SUMS}"
        )
    }
    let mut count = 0;
    for name in &binaries {
        let sidecar = format!("{name}.sha256");
        if found.contains(&sidecar) {
            let sums = manifest(
                &directory.text(&sidecar, MAX_SUMS)?,
                std::slice::from_ref(name),
                &sidecar,
            )?;
            ensure!(
                sums[name] == observed[name],
                "{sidecar}: SHA-256 disagrees with the candidate and {SUMS}"
            );
            count += 1;
        }
    }
    directory.stable().context(InputError)?;
    Ok((observed, count))
}

pub(crate) fn run(args: Args) -> i32 {
    let code = match check(&args.directory, &args.version) {
        Ok((verified, count)) => {
            println!(
                "MATERIALS MATCH: {}; hashes matched: {}; sidecars matched: {count}.",
                args.version,
                verified.len()
            );
            for (name, digest) in verified {
                println!("{digest}  {name}")
            }
            0
        }
        Err(e) if e.is::<InputError>() || e.is::<std::io::Error>() => {
            eprintln!("MATERIALS NOT CHECKED: {e:#}");
            2
        }
        Err(e) => {
            eprintln!("MATERIALS BLOCKED: {e:#}");
            1
        }
    };
    println!(
        "SIGNING: UNVERIFIED; confirm publisher, trusted signature and timestamp separately.
CI: UNVERIFIED; confirm a trusted result for this exact revision and artifact digests.
NATIVE ACCEPTANCE: UNVERIFIED; confirm installation and applicable physical tests separately.
No release approval or publishing action. Hashes and filenames are not signatures."
    );
    code
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_reads_and_rechecks_fingerprints() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join(SUMS);
        fs::write(&path, vec![b'x'; MAX_SUMS as usize + 1]).unwrap();
        let mut directory = Directory::open(tmp.path()).unwrap();
        assert!(
            directory
                .text(SUMS, MAX_SUMS)
                .unwrap_err()
                .to_string()
                .contains("exceeds")
        );
        directory
            .read(SUMS, MAX_FILE, |file, size| hash_exact(file, size))
            .unwrap();
        fs::write(&path, b"different").unwrap();
        assert!(directory.stable().is_err());
    }
    #[test]
    fn semver_identifiers_and_digest_format() {
        assert_eq!(version_tag("0.2.0-rc.1+test").unwrap(), "v0.2.0-rc.1+test");
        assert_eq!(version_tag("v0.2.0+01").unwrap(), "v0.2.0+01");
        let text = format!("{} *{NOTES}\r\n", "A".repeat(64));
        assert_eq!(
            manifest(text.as_bytes(), &[NOTES.into()], SUMS).unwrap()[NOTES],
            "a".repeat(64)
        );
    }
}
