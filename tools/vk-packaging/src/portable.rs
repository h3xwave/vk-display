use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    process::Command,
};

use crate::{
    archive::{Files, MAX_ARCHIVE, open_zip, read_member, verify_zip, write_zip},
    check_sidecar, file_digest,
    installer::{EXES, portable_version},
    pe, sha256, valid_revision,
};

#[derive(clap::Args)]
pub(crate) struct Args {
    #[arg(long, default_value = "target/release")]
    bin_dir: PathBuf,
    #[arg(long, default_value = "dist")]
    output_dir: PathBuf,
    #[arg(long, default_value = ".")]
    repo: PathBuf,
    #[arg(long, default_value = "x86_64-pc-windows-msvc")]
    target: String,
    #[arg(long)]
    revision: Option<String>,
    /// Use only the local Cargo cache.
    #[arg(long)]
    offline: bool,
    /// Exercise extracted binaries in simulated mode (Windows only).
    #[arg(long)]
    smoke: bool,
    /// Path to the trusted vk-evidence binary (default: beside this tool).
    #[arg(long, requires = "smoke")]
    evidence_bin: Option<PathBuf>,
}

#[derive(clap::Args)]
pub(crate) struct VerifyArgs {
    #[arg(long)]
    output_dir: PathBuf,
    /// Append zip=<verified filename> to this CI output file.
    #[arg(long)]
    github_output: Option<PathBuf>,
}

fn command(repo: &Path, program: &str, args: &[&str]) -> Result<Vec<u8>> {
    let out = Command::new(program)
        .args(args)
        .current_dir(repo)
        .output()
        .with_context(|| format!("could not invoke {program}"))?;
    ensure!(
        out.status.success(),
        "{program} {} failed: {}",
        args.first().unwrap_or(&""),
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(out.stdout)
}

#[derive(Deserialize)]
struct Metadata {
    packages: Vec<Package>,
}
#[derive(Deserialize)]
struct Package {
    name: String,
    version: String,
    source: Option<String>,
    license: Option<String>,
    manifest_path: PathBuf,
    license_file: Option<PathBuf>,
}
#[derive(Deserialize)]
struct Lock {
    package: Vec<LockPackage>,
}
#[derive(Deserialize)]
struct LockPackage {
    name: String,
    version: String,
    source: Option<String>,
    checksum: Option<String>,
}

fn matching(dir: &Path, predicate: impl Fn(&str) -> bool) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path
            .file_name()
            .and_then(|f| f.to_str())
            .is_some_and(&predicate)
            && path.is_file()
        {
            files.push(path);
        }
    }
    Ok(files)
}

fn registry_sources(files: &mut Files, repo: &Path, target: &str, offline: bool) -> Result<String> {
    let mut args = vec![
        "metadata",
        "--locked",
        "--format-version",
        "1",
        "--filter-platform",
        target,
    ];
    if offline {
        args.push("--offline");
    }
    let mut meta: Metadata = serde_json::from_slice(&command(repo, "cargo", &args)?)?;
    let mut args = vec![
        "tree",
        "--locked",
        "-p",
        "vk-daemon",
        "-p",
        "vk-studio",
        "--target",
        target,
        "--edges",
        "normal,build",
        "--prefix",
        "none",
        "--format",
        "{p}",
    ];
    if offline {
        args.push("--offline");
    }
    let tree = String::from_utf8(command(repo, "cargo", &args)?)?;
    let selected: BTreeSet<_> = tree
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            Some((fields.next()?, fields.next()?.strip_prefix('v')?))
        })
        .collect();
    let lock: Lock = toml::from_str(&fs::read_to_string(repo.join("Cargo.lock"))?)?;
    let checksums: BTreeMap<_, _> = lock
        .package
        .into_iter()
        .filter_map(|p| Some(((p.name, p.version, p.source?), p.checksum?)))
        .collect();
    meta.packages
        .sort_by(|a, b| (&a.name, &a.version).cmp(&(&b.name, &b.version)));
    let mut rows = String::from("Name | Version | Declared license | Source\n\n");
    let mut usb = None;
    for p in meta.packages {
        let Some(source) = p.source else { continue };
        let (name, version) = (p.name, p.version);
        if !selected.contains(&(name.as_str(), version.as_str())) {
            continue;
        }
        ensure!(
            source.starts_with("registry+"),
            "unsupported third-party source: {name}"
        );
        let folder = p
            .manifest_path
            .parent()
            .context("package without directory")?;
        let ident = format!("{name}-{version}");
        rows += &format!(
            "{name} | {version} | {} | https://crates.io/crates/{name}/{version}\n",
            p.license.as_deref().unwrap_or("see license file")
        );
        let mut notices = matching(folder, |n| {
            let upper = n.to_ascii_uppercase();
            [
                "LICENSE",
                "LICENCE",
                "COPYING",
                "NOTICE",
                "COPYRIGHT",
                "UNLICENSE",
            ]
            .iter()
            .any(|p| upper.starts_with(p))
        })?;
        if let Some(license) = p.license_file {
            notices.push(folder.join(license));
        }
        if name == "epaint_default_fonts" {
            notices.extend(matching(&folder.join("fonts"), |n| n.ends_with(".txt"))?);
        }
        if name == "libusb1-sys" {
            notices.push(folder.join("libusb/COPYING"));
            usb = Some(format!("source/{ident}.crate"));
        }
        if notices.is_empty() || name == "libusb1-sys" {
            let registry = folder
                .ancestors()
                .nth(3)
                .context("missing Cargo registry")?;
            let index = folder
                .parent()
                .and_then(Path::file_name)
                .context("missing registry directory")?;
            let data = fs::read(
                registry
                    .join("cache")
                    .join(index)
                    .join(format!("{ident}.crate")),
            )?;
            let key = (name.clone(), version, source);
            ensure!(
                checksums.get(&key) == Some(&sha256(&data)),
                "source checksum mismatch for {ident}"
            );
            let dest = if name == "libusb1-sys" {
                format!("source/{ident}.crate")
            } else {
                format!("source/dependencies/{ident}.crate")
            };
            files.insert(dest, data);
        }
        let root = folder.canonicalize()?;
        for path in notices {
            let path = path.canonicalize()?;
            let label = path
                .strip_prefix(&root)
                .with_context(|| format!("invalid license for {ident}"))?
                .to_str()
                .context("invalid license filename")?
                .replace('\\', "/");
            files.insert(format!("third-party/{ident}/{label}"), fs::read(path)?);
        }
    }
    files.insert("third-party/DEPENDENCIES.txt".into(), rows.into_bytes());
    usb.context("locked vendored libusb source not found")
}

fn rust_notices(repo: &Path, files: &mut Files) -> Result<()> {
    let dir = String::from_utf8(command(repo, "rustc", &["--print", "sysroot"])?)?;
    let doc = Path::new(dir.trim()).join("share/doc/rust");
    let mut notices = matching(&doc, |n| n.starts_with("COPYRIGHT") && n.ends_with(".html"))?;
    ensure!(
        !notices.is_empty(),
        "Rust redistribution notices not found; install rust-docs"
    );
    let licenses = doc.join("licenses");
    if licenses.is_dir() {
        notices.extend(matching(&licenses, |n| n.ends_with(".txt"))?)
    }
    for path in notices {
        files.insert(
            format!(
                "third-party/rust/{}",
                path.file_name()
                    .context("missing filename")?
                    .to_string_lossy()
            ),
            fs::read(path)?,
        );
    }
    Ok(())
}

fn smoke(args: &Args, repo: &Path, path: &Path, stage: &Path) -> Result<()> {
    let mut archive = open_zip(File::open(path)?)?;
    for member in EXES.into_iter().chain(["portable.flag"]) {
        fs::write(
            stage.join(member),
            read_member(&mut archive, member, MAX_ARCHIVE)?,
        )?;
    }
    let binary = match &args.evidence_bin {
        Some(p) => std::path::absolute(p)?,
        None => std::env::current_exe()?.with_file_name("vk-evidence.exe"),
    };
    ensure!(
        Command::new(binary)
            .current_dir(repo)
            .args(["mock-e2e", "--bin"])
            .arg(stage)
            .arg("--portable")
            .status()?
            .success(),
        "extracted mock smoke failed"
    );
    Ok(())
}

pub(crate) fn package(args: Args) -> Result<()> {
    if args.smoke && !cfg!(windows) {
        clap::Error::raw(
            clap::error::ErrorKind::ArgumentConflict,
            "--smoke requires Windows\n",
        )
        .exit();
    }
    ensure!(
        matches!(
            args.target.as_str(),
            "x86_64-pc-windows-msvc" | "x86_64-pc-windows-gnu"
        ),
        "expected a Windows x64 target"
    );
    let repo = std::path::absolute(&args.repo)?;
    let revision = String::from_utf8(command(&repo, "git", &["rev-parse", "HEAD"])?)?;
    let commit = revision.trim();
    ensure!(
        valid_revision(commit) && args.revision.as_deref().is_none_or(|r| r == commit),
        "portable source checkout does not match the requested revision"
    );
    command(
        &repo,
        "git",
        &[
            "diff",
            "--quiet",
            "HEAD",
            "--",
            "Cargo.toml",
            "Cargo.lock",
            "vk-core",
            "vk-daemon",
            "vk-studio",
            "THIRD_PARTY",
            "LICENSE",
            "packaging/windows/QUICKSTART.md",
        ],
    )?;
    let spec: toml::Table = toml::from_str(&fs::read_to_string(repo.join("Cargo.toml"))?)?;
    let version = spec
        .get("workspace")
        .and_then(|w| w.get("package"))
        .and_then(|p| p.get("version"))
        .and_then(toml::Value::as_str)
        .context("missing workspace version")?;
    let name = format!("vk-display-v{version}-windows-x64-portable.zip");
    portable_version(&name)?;
    let mut files = Files::from([
        ("portable.flag".into(), vec![]),
        ("LICENSE".into(), fs::read(repo.join("LICENSE"))?),
        (
            "QUICKSTART.md".into(),
            fs::read(repo.join("packaging/windows/QUICKSTART.md"))?,
        ),
    ]);
    for exe in EXES {
        let bytes = fs::read(args.bin_dir.join(exe))?;
        files.insert(
            format!("build-info/{exe}-imports.txt"),
            pe::imports(&bytes).context(exe)?,
        );
        files.insert(exe.into(), bytes);
    }
    for file in matching(&repo.join("THIRD_PARTY"), |n| n.ends_with(".txt"))? {
        let name = file
            .file_name()
            .context("missing filename")?
            .to_string_lossy();
        files.insert(format!("third-party/{name}"), fs::read(&file)?);
    }
    let target = &args.target;
    let libusb_archive = registry_sources(&mut files, &repo, target, args.offline)?;
    rust_notices(&repo, &mut files)?;
    let rustc = String::from_utf8(command(&repo, "rustc", &["-vV"])?)?;
    let rustc = rustc.trim();
    files.insert(
        "source/vk-display-source.zip".into(),
        command(
            &repo,
            "git",
            &[
                "archive",
                "--format=zip",
                "--prefix=vk-display-source/",
                commit,
            ],
        )?,
    );
    let static_crt = if target.ends_with("-msvc") {
        "PowerShell setup: $env:RUSTFLAGS = \"-C target-feature=+crt-static\"\n"
    } else {
        ""
    };
    let build=format!("VK Display {version} | Windows x64 portable
Source commit: {commit}
Target: {target}
{static_crt}Build command: cargo build --locked -p vk-daemon -p vk-studio --release --target {target}
{rustc}

Unsigned. No bundled driver, installer, updater, or administrative action.
The matching workspace source is in source/vk-display-source.zip.
The static libusb source, including build glue, is in {libusb_archive}.
To rebuild with a modified libusb, extract the .crate (gzip-compressed tar),
use a Cargo [patch.crates-io] path override for libusb1-sys, update the lockfile
for that override, and rebuild with the corresponding Rust and C toolchains.
The project's Apache-2.0 terms do not restrict modification of this library
or reverse engineering necessary to debug those modifications.
");
    files.insert("BUILD.txt".into(), build.into_bytes());
    let sums: String = files
        .iter()
        .map(|(n, b)| format!("{}  {n}\n", sha256(b)))
        .collect();
    files.insert("SHA256SUMS.txt".into(), sums.into_bytes());

    let output = std::path::absolute(&args.output_dir)?;
    fs::create_dir_all(&output)?;
    let stage = tempfile::Builder::new()
        .prefix("vk-package-")
        .tempdir_in(&output)?;
    let path = stage.path().join(&name);
    let sidecar = stage.path().join(format!("{name}.sha256"));
    write_zip(&path, &files)?;
    let digest = file_digest(&path)?;
    fs::write(&sidecar, format!("{digest}  {name}\n"))?;
    verify_zip(File::open(&path)?, &files)?;
    if args.smoke {
        smoke(&args, &repo, &path, stage.path())?
    }
    check_sidecar(&path, &file_digest(&path)?)?;
    fs::rename(path, output.join(&name))?;
    fs::rename(sidecar, output.join(format!("{name}.sha256")))?;
    println!("Verified {name}: {} entries, SHA-256 {digest}", files.len());
    Ok(())
}

pub(crate) fn verify(args: VerifyArgs) -> Result<()> {
    let paths = matching(&args.output_dir, |n| {
        n.starts_with("vk-display-v") && n.ends_with("-windows-x64-portable.zip")
    })?;
    ensure!(
        paths.len() == 1,
        "Expected one portable ZIP, found {}",
        paths.len()
    );
    let path = &paths[0];
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .context("invalid filename")?;
    portable_version(name)?;
    let digest = file_digest(path)?;
    check_sidecar(path, &digest)?;
    println!("{digest}  {name}");
    if let Some(output) = args.github_output {
        writeln!(
            OpenOptions::new().append(true).create(true).open(output)?,
            "zip={name}"
        )?;
    }
    Ok(())
}
