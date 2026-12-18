//! Isolated transaction rehearsal for the plan's direct payload only.
//! Test-only: no CLI hook, caller-provided path, processes or registration.
use crate::{Result, file_digest, installer::EXES};
use anyhow::{Context, ensure};
use std::{
    error::Error,
    fmt,
    fs::{self, File},
    io,
    path::{Path, PathBuf},
};
use tempfile::{NamedTempFile, TempDir};

const FILES: [&str; 3] = [EXES[0], EXES[1], "LICENSE"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Replace,
    Restore,
}

#[derive(Debug)]
struct FileFailure {
    file: &'static str,
    error: io::Error,
}

#[derive(Debug)]
struct SwitchFailure {
    replace: FileFailure,
    restores: Vec<FileFailure>,
}

impl fmt::Display for SwitchFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "replacement of {} failed: {}",
            self.replace.file, self.replace.error
        )?;
        if self.restores.is_empty() {
            return write!(f, "; prior replacements restored");
        }
        for failure in &self.restores {
            write!(
                f,
                "; rollback of {} failed: {}",
                failure.file, failure.error
            )?;
        }
        Ok(())
    }
}

impl Error for SwitchFailure {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(&self.replace.error)
    }
}

struct Rehearsal {
    root: TempDir,
}

impl Rehearsal {
    fn new() -> io::Result<Self> {
        let root = tempfile::tempdir()?;
        for dir in ["installed", "candidate", "profile"] {
            fs::create_dir(root.path().join(dir))?;
        }
        Ok(Self { root })
    }

    fn member(&self, dir: &str, file: &str) -> PathBuf {
        self.root.path().join(dir).join(file)
    }

    fn apply(
        &self,
        mut before_commit: impl FnMut(Phase, &'static str) -> io::Result<()>,
    ) -> Result<()> {
        let installed = self.root.path().join("installed");
        // Validate that staging is complete and verify every backup before
        // changing any installed destination. Backups remain available on failure.
        fs::create_dir(self.root.path().join("backup")).context("create rehearsal backup")?;
        for name in FILES {
            let source = self.member("installed", name);
            let backup = self.member("backup", name);
            fs::copy(&source, &backup).with_context(|| format!("back up {name}"))?;
            ensure!(
                file_digest(&source)? == file_digest(&backup)?,
                "backup verification failed for {name}"
            );
            file_digest(&self.member("candidate", name))
                .with_context(|| format!("read staged {name}"))?;
        }

        for (index, name) in FILES.into_iter().enumerate() {
            let attempt = replace(&self.member("candidate", name), &installed, name, || {
                before_commit(Phase::Replace, name)
            });
            if let Err(error) = attempt {
                let mut restores = Vec::new();
                for &file in FILES[..index].iter().rev() {
                    if let Err(error) =
                        replace(&self.member("backup", file), &installed, file, || {
                            before_commit(Phase::Restore, file)
                        })
                    {
                        restores.push(FileFailure { file, error });
                    }
                }
                return Err(SwitchFailure {
                    replace: FileFailure { file: name, error },
                    restores,
                }
                .into());
            }
        }
        Ok(())
    }
}

fn replace(
    source: &Path,
    destination: &Path,
    name: &str,
    before_commit: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    // Stage in the destination directory. A failed stage or persist must not
    // truncate the original. This is not a crash-durable multi-file upgrade.
    let mut staged = NamedTempFile::new_in(destination)?;
    io::copy(&mut File::open(source)?, staged.as_file_mut())?;
    before_commit()?;
    staged
        .persist(destination.join(name))
        .map_err(|failure| failure.error)?;
    Ok(())
}

#[test]
fn replaces_all_direct_files_and_keeps_backup_and_unowned_data() -> Result<()> {
    let disk = seeded()?;
    disk.apply(|_, _| Ok(()))?;
    for (name, old, new) in contents() {
        assert_eq!(fs::read(disk.member("installed", name))?, new);
        assert_eq!(fs::read(disk.member("backup", name))?, old);
    }
    assert_untouched(&disk)
}

#[test]
fn failed_second_commit_restores_first_without_touching_later_files() -> Result<()> {
    let disk = seeded()?;
    let mut seen = Vec::new();
    let error = disk
        .apply(|phase, file| {
            seen.push((phase, file));
            if (phase, file) == (Phase::Replace, FILES[1]) {
                return Err(io::Error::other("injected replacement failure"));
            }
            Ok(())
        })
        .unwrap_err();
    let failure = error.downcast_ref::<SwitchFailure>().unwrap();
    assert_eq!(failure.replace.file, FILES[1]);
    assert!(failure.restores.is_empty());
    assert_eq!(
        seen,
        [
            (Phase::Replace, FILES[0]),
            (Phase::Replace, FILES[1]),
            (Phase::Restore, FILES[0])
        ]
    );
    for (name, old, _) in contents() {
        assert_eq!(fs::read(disk.member("installed", name))?, old);
        assert_eq!(fs::read(disk.member("backup", name))?, old);
    }
    assert_untouched(&disk)
}

#[test]
fn real_persist_failure_rolls_back_and_cleans_stage() -> Result<()> {
    let disk = seeded()?;
    let blocked = disk.member("installed", FILES[1]);
    let held = disk.root.path().join("second-file-before-obstruction");
    let sentinel = blocked.join("fixture-sentinel");
    let mut seen = Vec::new();
    let error = disk
        .apply(|phase, file| {
            seen.push((phase, file));
            if (phase, file) == (Phase::Replace, FILES[1]) {
                // Prepare a genuine rename conflict after the staged bytes
                // were written. The hook succeeds; persist must fail next.
                fs::rename(&blocked, &held).expect("move only the old fixture file");
                fs::create_dir(&blocked).expect("put a directory at the fixture target");
                fs::write(&sentinel, b"keep obstruction").expect("make the directory non-empty");
            }
            Ok(())
        })
        .unwrap_err();
    let failure = error.downcast_ref::<SwitchFailure>().unwrap();
    assert_eq!(failure.replace.file, FILES[1]);
    assert!(failure.restores.is_empty());
    assert_eq!(
        seen,
        [
            (Phase::Replace, FILES[0]),
            (Phase::Replace, FILES[1]),
            (Phase::Restore, FILES[0])
        ]
    );
    assert!(blocked.is_dir());
    assert_eq!(fs::read(&sentinel)?, b"keep obstruction");
    assert_eq!(fs::read_dir(&blocked)?.count(), 1);
    for (i, (name, old, new)) in contents().into_iter().enumerate() {
        let surviving = if i == 1 {
            held.clone()
        } else {
            disk.member("installed", name)
        };
        assert_eq!(fs::read(surviving)?, old);
        assert_eq!(fs::read(disk.member("backup", name))?, old);
        assert_eq!(fs::read(disk.member("candidate", name))?, new);
    }
    // Also counts installed/backup entries, so a leaked stage fails.
    assert_untouched(&disk)
}

#[test]
fn incomplete_candidate_does_not_start_the_switch() -> Result<()> {
    let disk = seeded()?;
    fs::remove_file(disk.member("candidate", FILES[2]))?;
    let error = disk
        .apply(|_, _| panic!("must not start a switch"))
        .unwrap_err();
    assert!(error.to_string().contains("read staged LICENSE"));
    for (name, old, _) in contents() {
        assert_eq!(fs::read(disk.member("installed", name))?, old);
    }
    assert_untouched(&disk)
}

#[test]
fn failed_restore_reports_both_errors_and_keeps_recovery_bytes() -> Result<()> {
    let disk = seeded()?;
    let error = disk
        .apply(|phase, file| match (phase, file) {
            (Phase::Replace, name) if name == FILES[2] => {
                Err(io::Error::other("first I/O failure"))
            }
            (Phase::Restore, name) if name == FILES[1] => {
                Err(io::Error::other("rollback I/O failure"))
            }
            _ => Ok(()),
        })
        .unwrap_err();
    let failure = error.downcast_ref::<SwitchFailure>().unwrap();
    assert_eq!(failure.replace.file, FILES[2]);
    assert_eq!(failure.restores.len(), 1);
    assert_eq!(failure.restores[0].file, FILES[1]);
    assert!(error.to_string().contains("first I/O failure"));
    assert!(error.to_string().contains("rollback I/O failure"));
    for (index, (name, old, new)) in contents().into_iter().enumerate() {
        assert_eq!(
            fs::read(disk.member("installed", name))?,
            if index == 1 { new } else { old }
        );
        assert_eq!(fs::read(disk.member("backup", name))?, old);
    }
    assert_untouched(&disk)
}

fn contents() -> [(&'static str, &'static [u8], &'static [u8]); 3] {
    [
        (FILES[0], b"fixture: old daemon\0", b"fixture: new daemon\0"),
        (FILES[1], b"fixture: old studio\0", b"fixture: new studio\0"),
        (
            FILES[2],
            b"fixture: old license\n",
            b"fixture: new license\n",
        ),
    ]
}

fn seeded() -> Result<Rehearsal> {
    let disk = Rehearsal::new()?;
    for (name, old, new) in contents() {
        fs::write(disk.member("installed", name), old)?;
        fs::write(disk.member("candidate", name), new)?;
    }
    fs::write(
        disk.member("profile", "config.toml"),
        b"# fixture: keep me\r\n",
    )?;
    fs::write(
        disk.member("installed", "extra.bin"),
        b"not an owned file\xff",
    )?;
    Ok(disk)
}

fn assert_untouched(disk: &Rehearsal) -> Result<()> {
    assert_eq!(
        fs::read(disk.member("profile", "config.toml"))?,
        b"# fixture: keep me\r\n"
    );
    assert_eq!(
        fs::read(disk.member("installed", "extra.bin"))?,
        b"not an owned file\xff"
    );
    assert_eq!(
        fs::read_dir(disk.root.path().join("installed"))?.count(),
        FILES.len() + 1
    );
    assert_eq!(
        fs::read_dir(disk.root.path().join("backup"))?.count(),
        FILES.len()
    );
    Ok(())
}
