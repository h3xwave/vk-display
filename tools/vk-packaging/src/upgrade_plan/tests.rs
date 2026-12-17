//! In-memory registry and ownership fixtures. No setup or task is run.
use super::*;
use crate::upgrade_preflight::local::{Kind, fixture::Fixture};
use std::{cell::Cell, collections::BTreeMap};

const LOCAL: &str = r"C:\Users\Maya\AppData\Local";
const ROAMING: &str = r"C:\Users\Maya\AppData\Roaming";
const TARGET: &str = r"C:\Users\Maya\AppData\Local\Programs\VK Display";
const BACKUP: &str = r"C:\Users\Maya\AppData\Local\Programs\VK Display Backup Test";
const ZIP: &str = r"C:\Packages\vk-display-v0.2.0-windows-x64-portable.zip";
const CONFIG_FILE: &str = r"C:\Users\Maya\AppData\Roaming\vk-display\config.toml";

fn args() -> Args {
    Args {
        target: TARGET.into(),
        backup: BACKUP.into(),
        portable_zip: ZIP.into(),
        revision: "b".repeat(64),
        sha256: "f".repeat(64),
    }
}
fn notes() -> String {
    format!(
        "VK Display 0.1.1 | unsigned Windows x64 per-user first install\r\nSource commit: {}\r\nPortable source SHA-256: {}\r\n",
        "a".repeat(64),
        "e".repeat(64)
    )
}

struct Snapshot {
    fs: Fixture,
    space: u64,
    owned: BTreeMap<&'static str, Proof>,
    reg: Registration,
    candidate: Candidate,
    reads: Cell<usize>,
}
impl Snapshot {
    fn new() -> Self {
        let mut fs = Fixture::local();
        fs.add(TARGET, Kind::Directory);
        for name in [
            CONFIG_FILE,
            &join(TARGET, "notes by user.txt"),
            ZIP,
            &format!("{ZIP}.sha256"),
        ] {
            fs.add(name, Kind::File);
        }
        let mut owned = BTreeMap::new();
        let mut hashes = BTreeMap::new();
        for name in OWNED_PAYLOAD.iter().map(|(_, n)| *n).chain([UNINSTALLER]) {
            fs.add(&join(TARGET, name), Kind::File);
            let bytes = if name == NOTES {
                notes().into_bytes()
            } else {
                name.as_bytes().to_owned()
            };
            let digest = sha256(&bytes);
            if name != UNINSTALLER {
                hashes.insert(name.to_owned(), digest.clone());
            }
            owned.insert(
                name,
                Proof {
                    digest,
                    size: bytes.len() as u64,
                    notes: if name == NOTES { bytes } else { Vec::new() },
                },
            );
        }
        let reg = Registration {
            location: TARGET.into(),
            version: "0.1.1".into(),
            footprint: ownership_footprint(&hashes),
            uninstaller_digest: owned[UNINSTALLER].digest.clone(),
            uninstall_string: format!("\"{}\"", join(TARGET, UNINSTALLER)),
        };
        let candidate = Candidate {
            version: "0.2.0".into(),
            revision: args().revision,
            digest: args().sha256,
            expanded_size: 1024,
            direct_hashes: BTreeMap::from([
                (EXES[0].to_owned(), owned[EXES[0]].digest.clone()),
                (EXES[1].to_owned(), "0".repeat(64)),
                ("LICENSE".to_owned(), "1".repeat(64)),
            ]),
        };
        Self {
            fs,
            space: 200 * 1024 * 1024,
            owned,
            reg,
            candidate,
            reads: Cell::new(0),
        }
    }
    fn scan(&self, a: &Args) -> Result<String> {
        inspect(a, Some(LOCAL), Some(ROAMING), self, |path, rev, digest| {
            self.reads.set(self.reads.get() + 1);
            assert_eq!(path, Path::new(ZIP));
            assert_eq!(rev, "b".repeat(64));
            assert_eq!(digest, "f".repeat(64));
            Ok(self.candidate.clone())
        })
    }
    fn blocked(&self, reason: &str) {
        let error = self.scan(&args()).unwrap_err().to_string();
        assert!(error.contains(reason), "{error}");
    }
}

impl Access for Snapshot {
    fn metadata(&self) -> &impl Metadata {
        &self.fs
    }
    fn registration(&self) -> Result<Registration> {
        self.fs.record("registration", "")?;
        Ok(self.reg.clone())
    }
    fn read_owned(&self, path: &str, notes: bool) -> Result<Proof> {
        self.fs.record("read", path)?;
        assert_eq!(parent(path), TARGET);
        let name = path.rsplit('\\').next().unwrap();
        assert_eq!(notes, name == NOTES);
        Ok(self.owned[name].clone())
    }
    fn free_bytes(&self, dir: &str) -> Result<u64> {
        assert_eq!(dir, parent(TARGET));
        Ok(self.space)
    }
}

#[test]
fn reads_only_the_registered_payload_and_keeps_configuration_in_place() {
    let f = Snapshot::new();
    let before = f.fs.paths.clone();
    let r = f.scan(&args()).unwrap();
    assert_eq!(f.fs.paths, before);
    assert_eq!(f.reads.get(), 1);
    let names: Vec<_> =
        f.fs.calls
            .borrow()
            .iter()
            .filter(|(op, _)| *op == "read")
            .map(|(_, path)| path.clone())
            .collect();
    let wanted: Vec<_> = OWNED_PAYLOAD
        .iter()
        .map(|(_, n)| *n)
        .chain([UNINSTALLER])
        .map(|name| join(TARGET, name))
        .collect();
    assert_eq!(names, wanted);
    for msg in [
        "PLAN ONLY",
        BACKUP,
        CONFIG_FILE,
        "contents were not read",
        &format!("{}  unchanged", EXES[0]),
        &format!("{}  changed", EXES[1]),
    ] {
        assert!(r.contains(msg), "{r}");
    }
    assert!(!r.contains("notes by user.txt"));
}
#[test]
fn stale_or_wrong_registration_blocks_before_file_reads() {
    let mut f = Snapshot::new();
    let reg = f.reg.clone();
    for bad in [
        Registration {
            footprint: String::new(),
            ..reg.clone()
        },
        Registration {
            uninstaller_digest: String::new(),
            ..reg.clone()
        },
        Registration {
            location: format!("{TARGET} Other"),
            ..reg.clone()
        },
        Registration {
            uninstall_string: format!("{} /unexpected", reg.uninstall_string),
            ..reg.clone()
        },
    ] {
        f.reg = bad;
        assert!(f.scan(&args()).is_err());
    }
    assert!(!f.fs.calls.borrow().iter().any(|(op, _)| *op == "read"));
    assert_eq!(f.reads.get(), 0);
}
#[test]
fn changed_or_missing_owned_files_and_portable_markers_block() {
    let mut f = Snapshot::new();
    let file = EXES[0];
    let original = f.owned[file].clone();
    f.owned.get_mut(file).unwrap().digest = "1".repeat(64);
    f.blocked("ownership footprint");
    f.owned.insert(file, original);
    f.fs.remove(&join(TARGET, file));
    f.blocked("owned file is missing");
    f.fs.add(&join(TARGET, file), Kind::File);
    for marker in [MARKER, CONFIG] {
        f.fs.add(&join(TARGET, marker), Kind::File);
        f.blocked("beside the executables");
        f.fs.remove(&join(TARGET, marker));
    }
    assert_eq!(f.reads.get(), 0);
}
#[test]
fn existing_backup_remote_location_and_insufficient_space_are_not_approved() {
    let mut f = Snapshot::new();
    f.fs.add(BACKUP, Kind::Directory);
    f.blocked("same direct local volume");
    f.fs.remove(BACKUP);
    for bad in [r"D:\VK Display Backup", r"\\server\share\VK Display Backup"] {
        assert!(
            f.scan(&Args {
                backup: bad.to_owned(),
                ..args()
            })
            .is_err()
        );
    }
    f.space = 1;
    f.blocked("Not enough free space");
    assert_eq!(f.reads.get(), 1);
}
#[test]
fn candidates_must_be_external_ordinary_complete_and_newer() {
    let mut f = Snapshot::new();
    for base in [TARGET, parent(CONFIG_FILE)] {
        let err = f
            .scan(&Args {
                portable_zip: join(base, "copy.zip"),
                ..args()
            })
            .unwrap_err();
        assert!(err.to_string().contains("outside"));
    }
    f.fs.add(ZIP, Kind::Indirect);
    f.blocked("ordinary local file");
    f.fs.add(ZIP, Kind::File);
    f.fs.remove(&format!("{ZIP}.sha256"));
    f.blocked("Both candidate ZIP");
    f.fs.add(&format!("{ZIP}.sha256"), Kind::File);
    for v in [
        "0.1.1",
        "0.1.0",
        "0.1.2-beta",
        "01.1.5",
        "0.2.123456",
        "0.2",
        "0.1.3.4",
    ] {
        f.candidate.version = v.into();
        assert!(f.scan(&args()).is_err());
    }
    f.candidate.version = "0.2.0".into();
    f.candidate.revision = "a".repeat(64);
    f.blocked("repeats the installed source revision");
}
#[test]
fn supplied_digest_and_candidate_name_are_checked_before_the_reader() {
    let f = Snapshot::new();
    assert!(
        f.scan(&Args {
            sha256: String::new(),
            ..args()
        })
        .is_err()
    );
    assert!(
        f.scan(&Args {
            portable_zip: r"C:\Packages\other.xyz".into(),
            ..args()
        })
        .is_err()
    );
    assert_eq!(f.reads.get(), 0);
    assert!(
        f.scan(&Args {
            sha256: "F".repeat(64),
            ..args()
        })
        .is_ok()
    );
}
#[test]
fn notes_pin_the_registered_version_commit_and_source_digest() {
    assert_eq!(
        revision_from_notes(notes().as_bytes(), "0.1.1").unwrap(),
        "a".repeat(64)
    );
    assert!(revision_from_notes(notes().as_bytes(), "0.1.2").is_err());
    for invalid in [
        "Source commit: ",
        "Portable source SHA-256: ",
        "unsigned Windows",
    ] {
        assert!(revision_from_notes(notes().replace(invalid, "").as_bytes(), "0.1.1").is_err());
    }
}
#[test]
fn read_proof_bounds_notes_and_hashes_the_other_files_without_retaining_their_contents() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sample");
    std::fs::write(&path, notes()).unwrap();
    for note in [false, true] {
        let proof = read_proof(File::open(&path).unwrap(), note).unwrap();
        assert_eq!(proof.digest, sha256(notes().as_bytes()));
        assert_eq!(proof.size, notes().len() as u64);
        assert_eq!(!proof.notes.is_empty(), note);
    }
    for len in [0, 4097] {
        std::fs::write(&path, vec![1; len]).unwrap();
        assert!(read_proof(File::open(&path).unwrap(), true).is_err());
    }
}
