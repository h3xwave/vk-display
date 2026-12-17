use super::Args;
use crate::{
    Result, hash_exact,
    installer::{Candidate, EXES, MAX_OWNED_FILE, NOTES, OWNED_PAYLOAD, ownership_footprint},
    sha256,
    upgrade_preflight::{
        local::{
            CONFIG, MARKER, Metadata, directory_identity, folded, join, overlaps, parent, regular,
        },
        windows_path,
    },
    valid_digest, valid_revision,
};
use anyhow::{Context, ensure};
use std::{collections::BTreeMap, fs::File, io::Read, path::Path};

const UNINSTALLER: &str = "vk-display-uninstall.exe";

#[derive(Clone)]
pub(super) struct Registration {
    pub location: String,
    pub version: String,
    pub footprint: String,
    pub uninstaller_digest: String,
    pub uninstall_string: String,
}

#[derive(Clone)]
pub(super) struct Proof {
    digest: String,
    size: u64,
    notes: Vec<u8>,
}

pub(super) trait Access {
    fn metadata(&self) -> &impl Metadata;
    fn registration(&self) -> Result<Registration>;
    fn read_owned(&self, path: &str, notes: bool) -> Result<Proof>;
    fn free_bytes(&self, dir: &str) -> Result<u64>;
}

pub(super) fn read_proof(mut file: File, notes: bool) -> Result<Proof> {
    let before = file.metadata()?;
    let size = before.len();
    let limit = if notes { 4096 } else { MAX_OWNED_FILE };
    ensure!(
        before.is_file() && (1..=limit).contains(&size),
        "Owned file is not an ordinary supported local file."
    );
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(
            before.file_attributes() & (0x400 | 0x1000 | 0x40000 | 0x400000) == 0,
            "Owned file is indirect or offline."
        );
    }
    let mut contents = Vec::new();
    let digest = if notes {
        file.by_ref().take(limit + 1).read_to_end(&mut contents)?;
        ensure!(
            contents.len() as u64 == size,
            "Owned file changed during the plan."
        );
        sha256(&contents)
    } else {
        hash_exact(&mut file, size)?
    };
    let after = file.metadata()?;
    ensure!(
        size == after.len() && before.modified()? == after.modified()?,
        "Owned file changed during the plan."
    );
    Ok(Proof {
        digest,
        size,
        notes: contents,
    })
}

fn version(text: &str) -> Result<[u32; 3]> {
    const MSG: &str = "Only three-part stable numbered versions are supported by this plan.";
    let mut parts = text.split('.');
    let mut values = [0; 3];
    for value in &mut values {
        let part = parts.next().context(MSG)?;
        ensure!(
            (1..=5).contains(&part.len())
                && part.bytes().all(|b| b.is_ascii_digit())
                && (part == "0" || !part.starts_with('0')),
            MSG
        );
        *value = part.parse()?;
    }
    ensure!(parts.next().is_none(), MSG);
    Ok(values)
}

fn valid_folder(path: &str, programs: &str, prefix: &str) -> bool {
    let name = path.rsplit('\\').next().unwrap_or("");
    let Some(start) = name.get(..prefix.len()) else {
        return false;
    };
    let suffix = &name[prefix.len()..];
    folded(parent(path)) == folded(programs)
        && start.eq_ignore_ascii_case(prefix)
        && path.chars().count() <= 220
        && name.len() <= 64
        && (suffix.is_empty()
            || (suffix.starts_with(' ')
                && suffix.len() > 1
                && suffix
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b" _-".contains(&b))))
}

fn revision_from_notes<'a>(notes: &'a [u8], version: &str) -> Result<&'a str> {
    const MSG: &str =
        "The verified first-install notes do not match the registered version or build identity.";
    let mut lines = std::str::from_utf8(notes)?.lines();
    let title = format!("VK Display {version} | unsigned Windows x64 per-user first install");
    ensure!(lines.next() == Some(title.as_str()), MSG);
    let revision = lines
        .next()
        .and_then(|l| l.strip_prefix("Source commit: "))
        .context(MSG)?;
    let source = lines
        .next()
        .and_then(|l| l.strip_prefix("Portable source SHA-256: "))
        .context(MSG)?;
    ensure!(valid_revision(revision) && valid_digest(source), MSG);
    Ok(revision)
}

pub(super) fn inspect(
    args: &Args,
    local: Option<&str>,
    roaming: Option<&str>,
    access: &impl Access,
    candidate: impl FnOnce(&Path, &str, &str) -> Result<Candidate>,
) -> Result<String> {
    const MISSING: &str =
        "LOCALAPPDATA and APPDATA must be available for the intended Windows user.";
    let programs = join(
        &windows_path(
            local.filter(|s| !s.is_empty()).context(MISSING)?,
            "LOCALAPPDATA",
        )?,
        "Programs",
    );
    let profile = join(
        &windows_path(
            roaming.filter(|s| !s.is_empty()).context(MISSING)?,
            "APPDATA",
        )?,
        "vk-display",
    );
    let target = windows_path(&args.target, "Installed directory")?;
    let backup = windows_path(&args.backup, "Backup directory")?;
    let zip = windows_path(&args.portable_zip, "Candidate ZIP")?;
    ensure!(
        valid_folder(&target, &programs, "VK Display"),
        "Select the registered VK Display folder directly under local Programs."
    );
    ensure!(
        valid_folder(&backup, &programs, "VK Display Backup") && folded(&target) != folded(&backup),
        "Choose a new direct sibling named 'VK Display Backup' (or add a distinct suffix)."
    );
    let fs = access.metadata();
    let (tid, exists) = directory_identity(fs, &target, &fs.volume(&target[..2])?)?;
    ensure!(
        exists,
        "The registered installation directory does not exist."
    );
    let (bid, exists) = directory_identity(fs, &backup, &fs.volume(&backup[..2])?)?;
    ensure!(
        !exists && tid[0] == bid[0] && !overlaps(&tid, &bid),
        "The backup must be a new directory on the same direct local volume."
    );
    let (pid, _) = directory_identity(fs, &profile, &fs.volume(&profile[..2])?)?;
    ensure!(
        !overlaps(&tid, &pid) && !overlaps(&bid, &pid),
        "The program/backup directory overlaps the per-user profile."
    );

    // Authenticate the selected registration before opening any owned file.
    let reg = access.registration()?;
    ensure!(
        valid_digest(&reg.footprint.to_ascii_lowercase())
            && valid_digest(&reg.uninstaller_digest.to_ascii_lowercase()),
        "Existing registration has no verified REL-3a ownership digests."
    );
    ensure!(
        folded(&windows_path(&reg.location, "Registered installation")?) == folded(&target)
            && folded(&reg.uninstall_string)
                == folded(&format!("\"{}\"", join(&target, UNINSTALLER))),
        "The existing registration does not match this selected installation."
    );
    let installed = version(&reg.version)?;
    ensure!(
        fs.kind(&join(&target, MARKER))?.is_none() && fs.kind(&join(&target, CONFIG))?.is_none(),
        "Found portable.flag or config.toml beside the executables; do not upgrade here."
    );

    let mut old = Vec::new();
    let mut hashes = BTreeMap::new();
    for name in OWNED_PAYLOAD
        .iter()
        .map(|(_, name)| *name)
        .chain([UNINSTALLER])
    {
        let member = join(&target, name);
        ensure!(
            regular(fs, &member)?,
            "Existing owned file is missing: {name}"
        );
        let proof = access.read_owned(&member, name == NOTES)?;
        if name != UNINSTALLER {
            hashes.insert(name.to_owned(), proof.digest.clone());
        }
        old.push((name, proof));
    }
    let old_file = |name: &str| {
        old.iter()
            .find(|(n, _)| *n == name)
            .map(|(_, p)| p)
            .context("Missing owned file.")
    };
    ensure!(
        ownership_footprint(&hashes).eq_ignore_ascii_case(&reg.footprint)
            && old_file(UNINSTALLER)?
                .digest
                .eq_ignore_ascii_case(&reg.uninstaller_digest),
        "Existing files do not match the registered ownership footprint; do not overwrite them."
    );
    let revision = revision_from_notes(&old_file(NOTES)?.notes, &reg.version)?;

    let (parent_id, exists) = directory_identity(fs, parent(&zip), &fs.volume(&zip[..2])?)?;
    ensure!(
        exists
            && ![&tid, &bid, &pid]
                .iter()
                .any(|dir| parent_id.starts_with(dir)),
        "Choose a trusted candidate ZIP outside the install, planned backup and profile."
    );
    ensure!(
        zip.ends_with(".zip") && regular(fs, &zip)? && regular(fs, &format!("{zip}.sha256"))?,
        "Both candidate ZIP and its exact .zip.sha256 sidecar must be ordinary local files."
    );
    let digest = args.sha256.to_ascii_lowercase();
    ensure!(
        valid_digest(&digest),
        "Supply the independently obtained 64-digit SHA-256 of the candidate ZIP."
    );
    let candidate = candidate(Path::new(&zip), &args.revision, &digest)?;
    ensure!(
        version(&candidate.version)? > installed,
        "The candidate must be newer. Same-version replacement and downgrades are not planned."
    );
    ensure!(
        candidate.revision != revision,
        "The candidate repeats the installed source revision."
    );
    let space = old.iter().map(|(_, file)| file.size).sum::<u64>()
        + 2 * candidate.expanded_size
        + 1024 * 1024;
    ensure!(
        access.free_bytes(&programs)? >= space,
        "Not enough free space for the estimated backup and candidate staging."
    );
    let mut report=vec![
        "PLAN ONLY: no backup, replacement, rollback, registry change or process action was performed.".into(),
        format!("Registered install: {target}"),
        format!("Installed: {} ({revision})",reg.version),
        format!("Candidate: {} ({})",candidate.version,candidate.revision),
        format!("Verified portable SHA-256: {}",candidate.digest),
        format!("Proposed new same-volume backup directory: {backup}"),
        format!("Free-space snapshot passed the preliminary estimate ({space} bytes); not reserved."),
        format!("Keep the configuration in place: {} (contents were not read).",join(&profile,CONFIG)),
        "A future backup would copy only these verified files and preserve the matching uninstall registration:".into(),
    ];
    for (name, file) in &old {
        report.push(format!(
            "  {name}  {} bytes  SHA-256 {}",
            file.size, file.digest
        ));
    }
    report.push("Direct candidate files:".into());
    for name in EXES.into_iter().chain(["LICENSE"]) {
        let hash = candidate
            .direct_hashes
            .get(name)
            .context("Missing direct payload hash.")?;
        let changed = if hash == &old_file(name)?.digest {
            "unchanged"
        } else {
            "changed"
        };
        report.push(format!("  {name}  {changed}  SHA-256 {hash}"));
    }
    report.extend([
        "The matching notes, source notices and replacement uninstaller must be built and verified separately.",
        "A future upgrade would verify a complete backup before switching any owned files or registration.",
        "If a later switch failed, restore those same owned files and the matching registration from that verified backup.",
        "Do not move unknown files or configuration. Process locks, actual installation and rollback remain untested.",
    ].map(str::to_owned));
    Ok(report.join("\n"))
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
