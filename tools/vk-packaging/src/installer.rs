//! Stage only the fixed installed payload from a trusted Windows portable build.
use crate::{
    archive::{self, Files, MAX_ARCHIVE, open_zip, read_member},
    check_sidecar, file_digest, hash_exact, pe, sha256, valid_digest, valid_revision,
};
use anyhow::{Context, Result, ensure};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{self, Seek, Write},
    path::{Path, PathBuf},
    process::Command,
};

pub(crate) const EXES: [&str; 2] = ["vk-daemon.exe", "vk-studio.exe"];
pub(crate) const NOTES: &str = "INSTALLATION.txt";
pub(crate) const NOTICES: &str = "SOURCE-AND-NOTICES.zip";
pub(crate) const MAX_OWNED_FILE: u64 = 64 * 1024 * 1024;
pub(crate) const OWNED_PAYLOAD: [(&str, &str); 5] = [
    ("DAEMON", EXES[0]),
    ("STUDIO", EXES[1]),
    ("LICENSE", "LICENSE"),
    ("NOTICES", NOTICES),
    ("NOTES", NOTES),
];
const ROOT: [&str; 7] = [
    "BUILD.txt",
    "LICENSE",
    "QUICKSTART.md",
    "SHA256SUMS.txt",
    "portable.flag",
    EXES[0],
    EXES[1],
];
const REQUIRED: [&str; 4] = [
    "source/vk-display-source.zip",
    "third-party/DEPENDENCIES.txt",
    "build-info/vk-daemon.exe-imports.txt",
    "build-info/vk-studio.exe-imports.txt",
];

#[derive(clap::Args)]
pub(crate) struct Args {
    #[arg(long)]
    portable_zip: PathBuf,
    /// Exact Git revision of the trusted portable build.
    #[arg(long)]
    revision: String,
    #[arg(long, default_value = "dist")]
    output_dir: PathBuf,
    #[arg(long, default_value = "makensis")]
    makensis: PathBuf,
    /// Verify and stage the payload without compiling or publishing a setup.
    #[arg(long)]
    verify_only: bool,
}

#[derive(Debug, Clone)]
#[cfg_attr(not(any(windows, test)), allow(dead_code))] // Read in full only by Windows upgrade planning.
pub(crate) struct Candidate {
    pub version: String,
    pub revision: String,
    pub digest: String,
    pub expanded_size: u64,
    pub direct_hashes: BTreeMap<String, String>,
}

pub(crate) fn portable_version(name: &str) -> Result<&str> {
    name.strip_prefix("vk-display-v")
        .and_then(|s| s.strip_suffix("-windows-x64-portable.zip"))
        .filter(|s| {
            s.len() <= 64
                && s.as_bytes().first().is_some_and(u8::is_ascii_digit)
                && s.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b".+-".contains(&c))
        })
        .context("expected the project's portable ZIP name")
}

fn allowed(name: &str) -> bool {
    if !ROOT.contains(&name)
        && !name
            .split_once('/')
            .is_some_and(|(base, _)| matches!(base, "source" | "build-info" | "third-party"))
    {
        return false;
    }
    name.split('/').all(|part| {
        let stem = part
            .split('.')
            .next()
            .unwrap_or("")
            .trim_end_matches(' ')
            .to_ascii_uppercase();
        let numbered = ["COM", "LPT"].iter().any(|pre| {
            stem.strip_prefix(pre)
                .is_some_and(|v| matches!(v.as_bytes(), [b'1'..=b'9']))
        });
        (1..=128).contains(&part.len())
            && !part.starts_with(' ')
            && !part.ends_with([' ', '.'])
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_+. -".contains(&b))
            && !numbered
            && !matches!(
                stem.as_str(),
                "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
            )
    })
}

fn list(zip: &zip::ZipArchive<File>) -> Result<(BTreeSet<String>, u64)> {
    let mut names = BTreeSet::new();
    let mut folded = BTreeSet::new();
    let mut total = 0;
    for i in 0..zip.len() {
        let entry = zip.by_index_data(i)?;
        let name = std::str::from_utf8(entry.name_raw())?;
        ensure!(
            allowed(name)
                && entry.name()?.as_ref() == name
                && !entry.encrypted()
                && entry.is_file()
                // The format records an actual file mode even on DOS hosts.
                // unix_mode() alone can synthesize one from the DOS flags.
                && (entry.external_attributes() >> 16) & 0o170000 == 0o100000,
            "unexpected portable ZIP member: {name:?}"
        );
        ensure!(
            folded.insert(name.to_ascii_lowercase()),
            "duplicated portable ZIP member"
        );
        names.insert(name.to_string());
        total += entry.size();
    }
    ensure!(
        ROOT.iter().chain(&REQUIRED).all(|n| names.contains(*n)),
        "incomplete portable ZIP"
    );
    for name in &folded {
        ensure!(
            !name
                .match_indices('/')
                .any(|(i, _)| folded.contains(&name[..i])),
            "portable ZIP file/directory collision"
        );
    }
    Ok((names, total))
}

fn manifest(text: &str, mut names: BTreeSet<String>) -> Result<BTreeMap<String, String>> {
    names.remove("SHA256SUMS.txt");
    let mut result = BTreeMap::new();
    for line in text.lines() {
        let (digest, name) = line
            .split_once("  ")
            .context("invalid portable manifest row")?;
        ensure!(
            valid_digest(digest)
                && !name.is_empty()
                && result
                    .insert(name.to_string(), digest.to_string())
                    .is_none(),
            "invalid or repeated portable manifest row"
        );
    }
    ensure!(
        result.keys().eq(names.iter()),
        "portable SHA-256 manifest does not name the exact payload"
    );
    Ok(result)
}

fn build_record(bytes: &[u8], version: &str, revision: &str) -> Result<()> {
    let text = std::str::from_utf8(bytes)?;
    let header = format!("VK Display {version} | Windows x64 portable");
    let commits = text
        .lines()
        .filter(|line| line.starts_with("Source commit: "));
    let targets: Vec<_> = text
        .lines()
        .filter_map(|line| line.strip_prefix("Target: "))
        .collect();
    ensure!(
        text.lines().next() == Some(header.as_str())
            && commits.eq([format!("Source commit: {revision}")])
            && matches!(
                &targets[..],
                ["x86_64-pc-windows-msvc" | "x86_64-pc-windows-gnu"]
            ),
        "portable build metadata does not match the requested Windows x64 build"
    );
    Ok(())
}

/// Validate and read from one open file. A plan pins the digest independently
/// before a single ZIP member is parsed. Neither mode executes the two EXEs.
fn checked(portable: &Path, revision: &str, trusted: Option<&str>) -> Result<(Candidate, Files)> {
    let version = portable_version(
        portable
            .file_name()
            .and_then(|s| s.to_str())
            .context("invalid ZIP name")?,
    )?;
    ensure!(valid_revision(revision), "expected an exact commit hash");
    let mut stream = File::open(portable)?;
    let size = stream.metadata()?.len();
    ensure!(
        size <= MAX_ARCHIVE,
        "portable ZIP exceeds the staging limit"
    );
    let digest = hash_exact(&mut stream, size)?;
    ensure!(
        trusted.is_none_or(|expected| digest == expected),
        "candidate ZIP differs from the supplied trusted digest"
    );
    check_sidecar(portable, &digest)?;
    stream.rewind()?;
    let mut zip = open_zip(stream)?;
    let (names, expanded_size) = list(&zip)?;
    let sums = read_member(&mut zip, "SHA256SUMS.txt", 1024 * 1024)?;
    let checksums = manifest(std::str::from_utf8(&sums)?, names)?;
    let mut files = Files::new();
    let mut direct_hashes = BTreeMap::new();
    for (name, expected) in checksums {
        let direct = EXES.contains(&name.as_str()) || name == "LICENSE";
        let limit = if name == "BUILD.txt" {
            65536
        } else if direct {
            MAX_OWNED_FILE
        } else {
            MAX_ARCHIVE
        };
        let data = read_member(&mut zip, &name, limit)?;
        ensure!(
            sha256(&data) == expected,
            "portable member SHA-256 mismatch: {name}"
        );
        if name == "BUILD.txt" {
            build_record(&data, version, revision)?;
        }
        ensure!(
            name != "portable.flag" || data.is_empty(),
            "portable marker is not empty"
        );
        if direct {
            ensure!(!data.is_empty(), "empty installed member: {name}");
            direct_hashes.insert(name.clone(), expected);
        }
        files.insert(name, data);
    }
    for exe in EXES {
        ensure!(
            pe::imports(&files[exe]).context(exe)?
                == files[&format!("build-info/{exe}-imports.txt")],
            "portable import manifest mismatch: {exe}"
        );
    }
    Ok((
        Candidate {
            version: version.into(),
            revision: revision.into(),
            digest,
            expanded_size,
            direct_hashes,
        },
        files,
    ))
}

#[cfg(any(windows, test))]
pub(crate) fn inspect_candidate(
    path: &Path,
    revision: &str,
    expected_digest: &str,
) -> Result<Candidate> {
    let digest = expected_digest.to_ascii_lowercase();
    ensure!(
        valid_digest(&digest),
        "supply the independently obtained 64-digit SHA-256 of the candidate ZIP"
    );
    Ok(checked(path, revision, Some(&digest))?.0)
}

pub(crate) fn stage_payload(portable: &Path, revision: &str, payload: &Path) -> Result<String> {
    let (candidate, mut files) = checked(portable, revision, None)?;
    fs::create_dir(payload)?;
    for name in EXES.into_iter().chain(["LICENSE"]) {
        fs::write(
            payload.join(name),
            files.remove(name).context("missing verified file")?,
        )?;
    }
    files.retain(|name, _| name == "BUILD.txt" || name.contains('/'));
    archive::write_zip(&payload.join(NOTICES), &files)?;
    let version = candidate.version;
    let notes = format!(
        "VK Display {version} | unsigned Windows x64 per-user first install
Source commit: {revision}
Portable source SHA-256: {}

This install does not use portable.flag or copy a configuration file.
Launch vk-studio.exe manually after closing any other copy, including its tray daemon.
The installed edition uses %APPDATA%\\vk-display\\config.toml when run.
The matching source, licenses and build information are in SOURCE-AND-NOTICES.zip.
",
        candidate.digest
    );
    fs::write(payload.join(NOTES), notes.replace('\n', "\r\n"))?;
    Ok(version)
}

pub(crate) fn ownership_footprint(hashes: &BTreeMap<String, String>) -> String {
    let rows: String = hashes
        .iter()
        .map(|(name, digest)| format!("{digest}  {name}\n"))
        .collect();
    sha256(rows.as_bytes())
}

fn write_ownership(work: &Path) -> Result<()> {
    let mut hashes = BTreeMap::new();
    let mut rows = format!("!define OWNED_MAX_FILE_BYTES {MAX_OWNED_FILE}\n");
    for (key, name) in OWNED_PAYLOAD {
        let path = work.join("payload").join(name);
        let file = File::open(path)?;
        let size = file.metadata()?.len();
        ensure!(
            (1..=MAX_OWNED_FILE).contains(&size),
            "installed member is empty or exceeds ownership limit: {name}"
        );
        let digest = hash_exact(file, size)?;
        rows += &format!("!define OWNED_{key} \"{digest}\"\n");
        hashes.insert(name.to_string(), digest);
    }
    rows += &format!(
        "!define OWNED_FOOTPRINT \"{}\"\n",
        ownership_footprint(&hashes)
    );
    fs::write(work.join("owned-build.nsh"), rows)?;
    Ok(())
}

fn compile(work: &Path, version: &str, compiler: &Path) -> Result<PathBuf> {
    const SCRIPT: &str = "install_per_user.nsi";
    fs::write(
        work.join(SCRIPT),
        include_bytes!("../../../packaging/windows/install_per_user.nsi"),
    )?;
    fs::write(
        work.join("owned_windows_files.nsh"),
        include_bytes!("../../../packaging/windows/owned_windows_files.nsh"),
    )?;
    write_ownership(work)?;
    let compiler = if compiler.components().count() > 1 {
        std::path::absolute(compiler)?
    } else {
        compiler.to_owned()
    };
    let status = Command::new(compiler)
        .current_dir(work)
        .args(["-V3", "-WX"])
        .arg(format!("-DINSTALLER_VERSION={version}"))
        .arg(SCRIPT)
        .status()
        .context("could not launch trusted NSIS 3.11 compiler")?;
    ensure!(status.success(), "makensis did not complete successfully");
    let setup = work.join("vk-display-setup.exe");
    pe::verify_user_manifest(&setup)?;
    Ok(setup)
}

fn publish(setup: &Path, folder: &Path, version: &str) -> Result<()> {
    let name = format!("vk-display-v{version}-windows-x64-setup.exe");
    fs::create_dir_all(folder)?;
    let target = folder.join(&name);
    let sidecar = folder.join(format!("{name}.sha256"));
    for p in [&target, &sidecar] {
        ensure!(
            p.symlink_metadata()
                .is_err_and(|e| e.kind() == io::ErrorKind::NotFound),
            "setup output already exists or cannot be checked; choose a new folder"
        );
    }
    let digest = file_digest(setup)?;
    let mut out = File::create_new(target)?;
    io::copy(&mut File::open(setup)?, &mut out)?;
    out.flush()?;
    writeln!(File::create_new(sidecar)?, "{digest}  {name}")?;
    println!("Built {name} (unsigned, first install only): {digest}");
    Ok(())
}

pub(crate) fn run(args: Args) -> Result<()> {
    let temp = tempfile::Builder::new().prefix("vk-setup-").tempdir()?;
    let version = stage_payload(
        &args.portable_zip,
        &args.revision,
        &temp.path().join("payload"),
    )?;
    if args.verify_only {
        println!("Verified VK Display {version} payload; no installer compiled.");
    } else {
        let setup = compile(temp.path(), &version, &args.makensis)?;
        publish(&setup, &args.output_dir, &version)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::*;
    #[test]
    fn dos_metadata_still_requires_the_portable_file_mode() {
        let f = Fixture::new();
        let mut writer = zip::ZipWriter::new(File::create_new(&f.zip).unwrap());
        let options = zip::write::SimpleFileOptions::default()
            .system(zip::System::Dos)
            .external_attributes(0x20);
        writer.start_file("LICENSE", options).unwrap();
        writer.write_all(b"fixture").unwrap();
        let mut file = writer.finish().unwrap();
        file.rewind().unwrap();
        let archive = open_zip(file).unwrap();
        assert!(
            list(&archive)
                .unwrap_err()
                .to_string()
                .contains("unexpected portable ZIP member")
        );
    }

    struct Fixture {
        temp: tempfile::TempDir,
        zip: PathBuf,
        payload: PathBuf,
        files: Files,
    }
    impl Fixture {
        fn new() -> Self {
            let temp = tempfile::tempdir().unwrap();
            let zip = temp.path().join(ZIP);
            let payload = temp.path().join("payload");
            let build = format!(
                "VK Display {VERSION} | Windows x64 portable\nSource commit: {REVISION}\nTarget: x86_64-pc-windows-msvc\n"
            );
            let mut files = Files::from([
                ("BUILD.txt".into(), build.into_bytes()),
                ("LICENSE".into(), b"fixture license\n".to_vec()),
                (
                    "QUICKSTART.md".into(),
                    b"portable only instructions\n".to_vec(),
                ),
                ("portable.flag".into(), vec![]),
                ("source/vk-display-source.zip".into(), b"source".to_vec()),
                ("third-party/DEPENDENCIES.txt".into(), b"notices".to_vec()),
            ]);
            for name in EXES {
                files.insert(name.into(), app("KERNEL32.DLL"));
                files.insert(
                    format!("build-info/{name}-imports.txt"),
                    b"kernel32.dll\n".to_vec(),
                );
            }
            Self {
                temp,
                zip,
                payload,
                files,
            }
        }
        fn create(&self, change: impl FnOnce(String) -> String) -> String {
            let mut files = self.files.clone();
            let sums: String = files
                .iter()
                .map(|(name, data)| format!("{}  {name}\n", sha256(data)))
                .collect();
            files.insert("SHA256SUMS.txt".into(), change(sums).into_bytes());
            archive::write_zip(&self.zip, &files).unwrap();
            self.sidecar()
        }
        fn sidecar(&self) -> String {
            let digest = file_digest(&self.zip).unwrap();
            fs::write(
                self.zip.with_extension("zip.sha256"),
                format!("{digest}  {ZIP}\n"),
            )
            .unwrap();
            digest
        }
        fn stage(&self) -> Result<String> {
            stage_payload(&self.zip, REVISION, &self.payload)
        }
    }
    #[test]
    fn keeps_provenance_but_no_marker_or_config() {
        let f = Fixture::new();
        f.create(|s| s);
        assert_eq!(f.stage().unwrap(), VERSION);
        assert_eq!(fs::read_dir(&f.payload).unwrap().count(), 5);
        for (_, name) in OWNED_PAYLOAD {
            assert!(f.payload.join(name).is_file())
        }
        assert!(!f.payload.join("portable.flag").exists());
        assert!(
            fs::read_to_string(f.payload.join(NOTES))
                .unwrap()
                .contains(r"%APPDATA%\vk-display\config.toml")
        );
        let mut zip = open_zip(File::open(f.payload.join(NOTICES)).unwrap()).unwrap();
        let files: Files = f
            .files
            .into_iter()
            .filter(|(name, _)| name == "BUILD.txt" || name.contains('/'))
            .collect();
        assert_eq!(zip.len(), files.len());
        for (name, bytes) in files {
            assert_eq!(read_member(&mut zip, &name, MAX_ARCHIVE).unwrap(), bytes)
        }
    }
    #[test]
    fn sidecar_binds_both_filename_and_digest() {
        let f = Fixture::new();
        let digest = f.create(|s| s);
        for bad in [
            format!("{}  {ZIP}\n", "0".repeat(64)),
            format!("{digest}  different.zip\n"),
        ] {
            fs::write(f.zip.with_extension("zip.sha256"), bad).unwrap();
            assert!(f.stage().unwrap_err().to_string().contains("sidecar"));
            assert!(!f.payload.exists());
        }
    }
    #[test]
    fn rejects_unknown_entries_and_windows_path_aliases() {
        for name in [
            "config.toml",
            "source/../config.toml",
            "source/COM1.txt",
            "source/file.txt.",
            "source/vk-display-source.ZIP",
            "source/vk-display-source.zip/child",
        ] {
            let mut f = Fixture::new();
            f.files.insert(name.into(), b"extra".to_vec());
            f.create(|s| s);
            assert!(f.stage().is_err());
            assert!(!f.payload.exists());
        }
    }
    #[test]
    fn rejects_duplicate_and_incomplete_lists() {
        let mut f = Fixture::new();
        f.files.insert("source/sample-a".into(), b"a".to_vec());
        f.files.insert("source/sample-b".into(), b"b".to_vec());
        f.create(|s| s);
        let mut bytes = fs::read(&f.zip).unwrap();
        for start in 0..bytes.len() - 15 {
            if &bytes[start..start + 15] == b"source/sample-b" {
                bytes[start + 14] = b'a';
            }
        }
        fs::write(&f.zip, bytes).unwrap();
        f.sidecar();
        assert!(f.stage().unwrap_err().to_string().contains("duplicated"));
        for change in [0, 1, 2] {
            let mut f = Fixture::new();
            if change == 2 {
                f.files.remove(REQUIRED[0]);
            }
            f.create(|s| match change {
                0 => format!("{s}{}\n", s.lines().next().unwrap()),
                1 => s.split_once('\n').unwrap().1.to_string(),
                _ => s,
            });
            assert!(f.stage().is_err());
        }
    }
    #[test]
    fn checks_members_and_pe_import_lists() {
        let f = Fixture::new();
        f.create(|s| format!("{}{}", "0".repeat(64), &s[64..]));
        assert!(
            f.stage()
                .unwrap_err()
                .to_string()
                .contains("member SHA-256")
        );
        let mut f = Fixture::new();
        f.files.insert(
            "build-info/vk-daemon.exe-imports.txt".into(),
            b"other.dll\n".to_vec(),
        );
        f.create(|s| s);
        assert!(
            f.stage()
                .unwrap_err()
                .to_string()
                .contains("import manifest")
        );
    }
    #[test]
    fn checks_commit_target_and_marker() {
        let f = Fixture::new();
        f.create(|s| s);
        assert!(
            stage_payload(&f.zip, &"e".repeat(64), &f.payload)
                .unwrap_err()
                .to_string()
                .contains("build metadata")
        );
        for value in [
            "x86_64-unknown-linux-gnu",
            "x86_64-pc-windows-msvc\nTarget: x86_64-pc-windows-gnu",
        ] {
            let mut f = Fixture::new();
            let text = std::str::from_utf8(&f.files["BUILD.txt"])
                .unwrap()
                .replace("x86_64-pc-windows-msvc", value);
            f.files.insert("BUILD.txt".into(), text.into_bytes());
            f.create(|s| s);
            assert!(f.stage().is_err());
        }
        let mut f = Fixture::new();
        f.files.insert("portable.flag".into(), vec![1]);
        f.create(|s| s);
        assert!(f.stage().is_err());
    }
    #[test]
    fn ownership_binds_only_fixed_members() {
        let f = Fixture::new();
        f.create(|s| s);
        f.stage().unwrap();
        fs::write(f.payload.join("personal.txt"), "not owned").unwrap();
        let include = f.temp.path().join("owned-build.nsh");
        write_ownership(f.temp.path()).unwrap();
        let before = fs::read_to_string(&include).unwrap();
        assert_eq!(before.lines().count(), 7);
        assert!(before.contains(&format!("OWNED_MAX_FILE_BYTES {MAX_OWNED_FILE}")));
        assert!(!before.contains("personal.txt"));
        let exe = f.payload.join(EXES[1]);
        assert!(before.contains(&format!("OWNED_STUDIO \"{}\"", file_digest(&exe).unwrap())));
        fs::write(&exe, "changed").unwrap();
        write_ownership(f.temp.path()).unwrap();
        let after = fs::read_to_string(include).unwrap();
        let changed: Vec<_> = before
            .lines()
            .zip(after.lines())
            .filter(|(a, b)| a != b)
            .map(|(a, _)| a.split_whitespace().nth(1).unwrap())
            .collect();
        assert_eq!(changed, ["OWNED_STUDIO", "OWNED_FOOTPRINT"]);
    }
    #[test]
    fn ownership_rejects_both_size_bounds() {
        let f = Fixture::new();
        f.create(|s| s);
        f.stage().unwrap();
        for size in [0, MAX_OWNED_FILE + 1] {
            File::create(f.payload.join("LICENSE"))
                .unwrap()
                .set_len(size)
                .unwrap();
            assert!(
                write_ownership(f.temp.path())
                    .unwrap_err()
                    .to_string()
                    .contains("ownership limit")
            );
            assert!(!f.temp.path().join("owned-build.nsh").exists());
        }
    }
    #[test]
    fn existing_outputs_never_replaced() {
        let f = Fixture::new();
        let setup = f.temp.path().join("origin.exe");
        fs::write(&setup, "initial").unwrap();
        publish(&setup, f.temp.path(), VERSION).unwrap();
        fs::write(&setup, "changed").unwrap();
        assert!(publish(&setup, f.temp.path(), VERSION).is_err());
        let out = f.temp.path().join(SETUP);
        assert_eq!(fs::read(&out).unwrap(), b"initial");
        check_sidecar(&out, &sha256(b"initial")).unwrap();
    }
    #[test]
    fn candidate_checks_trusted_digest_before_parsing_and_hashes_every_member() {
        let f = Fixture::new();
        let digest = f.create(|s| s);
        let candidate = inspect_candidate(&f.zip, REVISION, &digest).unwrap();
        assert_eq!(candidate.version, VERSION);
        assert_eq!(candidate.revision, REVISION);
        assert_eq!(candidate.digest, digest);
        assert!(candidate.expanded_size > 0);
        assert_eq!(candidate.direct_hashes.len(), 3);
        for name in ["LICENSE", EXES[0], EXES[1]] {
            assert_eq!(candidate.direct_hashes[name], sha256(&f.files[name]))
        }
        assert_eq!(fs::read_dir(f.temp.path()).unwrap().count(), 2);
        fs::write(&f.zip, "not a ZIP").unwrap();
        f.sidecar();
        assert!(
            inspect_candidate(&f.zip, REVISION, &digest)
                .unwrap_err()
                .to_string()
                .contains("trusted digest")
        );
        let f = Fixture::new();
        let digest = f.create(|s| s.replace(&sha256(&f.files["QUICKSTART.md"]), &"0".repeat(64)));
        assert!(
            inspect_candidate(&f.zip, REVISION, &digest)
                .unwrap_err()
                .to_string()
                .contains("member SHA-256 mismatch")
        );
    }
}
