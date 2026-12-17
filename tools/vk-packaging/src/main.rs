//! Developer-only Windows packaging commands. No installer is ever executed.
mod archive;
mod check_installer;
#[cfg(test)]
mod fixtures;
mod installer;
mod pe;
mod portable;
mod release_materials;
mod startup_task_plan;
mod system_powershell;
mod upgrade_plan;
mod upgrade_preflight;
mod verify_authenticode;

use anyhow::{Context, Result, ensure};
use clap::{Parser, Subcommand};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{self, Read},
    path::Path,
};

#[derive(Parser)]
#[command(about = "Build and verify VK Display artifacts or print read-only Windows plans.")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Build a Windows x64 ZIP and verify all members before publishing locally.
    PackagePortable(portable::Args),
    /// Recheck the one Windows portable ZIP and its SHA-256 sidecar in a directory.
    VerifyPortable(portable::VerifyArgs),
    /// Stage and optionally compile an unsigned first-install NSIS package.
    PackageInstaller(installer::Args),
    /// Compare an NSIS setup to the portable build offline; never run Setup.
    CheckInstaller(check_installer::Args),
    /// Check names and SHA-256 only; not a release approval.
    ReleaseMaterials(release_materials::Args),
    /// Inspect a proposed Windows directory without changing it.
    UpgradePreflight(upgrade_preflight::Args),
    /// Print a verified upgrade/rollback plan without applying it.
    UpgradePlan(upgrade_plan::Args),
    /// Read Windows task ownership information, without modifying any tasks.
    StartupTaskPlan(startup_task_plan::Args),
    /// Inspect an embedded signature; Windows trust validation is opt-in.
    VerifyAuthenticode(verify_authenticode::Args),
}

fn main() {
    let result = match Cli::parse().command {
        Command::PackagePortable(args) => portable::package(args),
        Command::VerifyPortable(args) => portable::verify(args),
        Command::PackageInstaller(args) => installer::run(args),
        Command::CheckInstaller(args) => check_installer::run(args),
        Command::ReleaseMaterials(args) => std::process::exit(release_materials::run(args)),
        Command::UpgradePreflight(args) => std::process::exit(upgrade_preflight::run(args)),
        Command::UpgradePlan(args) => std::process::exit(upgrade_plan::run(args)),
        Command::StartupTaskPlan(args) => std::process::exit(startup_task_plan::run(args)),
        Command::VerifyAuthenticode(args) => std::process::exit(verify_authenticode::run(args)),
    };
    if let Err(err) = result {
        eprintln!("{err:#}");
        std::process::exit(1);
    }
}

fn sha256(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}

fn valid_digest(text: &str) -> bool {
    text.len() == 64 && lower_hex(text)
}

fn valid_revision(text: &str) -> bool {
    matches!(text.len(), 40 | 64) && lower_hex(text)
}

fn lower_hex(text: &str) -> bool {
    text.bytes()
        .all(|x| x.is_ascii_hexdigit() && !x.is_ascii_uppercase())
}

/// Read through EOF (including for an empty ZIP entry), not just the stated size.
fn hash_exact(reader: impl Read, size: u64) -> Result<String> {
    let mut digest = Sha256::new();
    let n = io::copy(
        &mut reader.take(size.checked_add(1).context("invalid length")?),
        &mut digest,
    )?;
    ensure!(
        n == size,
        "file length changed or does not match the expected size"
    );
    Ok(format!("{:x}", digest.finalize()))
}

fn file_digest(path: &Path) -> Result<String> {
    let source = File::open(path)?;
    let size = source.metadata()?.len();
    hash_exact(source, size)
}

fn check_sidecar(path: &Path, digest: &str) -> Result<()> {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .context("invalid filename")?;
    let mut data = Vec::new();
    File::open(path.with_file_name(format!("{name}.sha256")))?
        .take(256)
        .read_to_end(&mut data)?;
    ensure!(
        data == format!("{digest}  {name}\n").as_bytes(),
        "SHA-256 or sidecar filename does not match"
    );
    Ok(())
}
