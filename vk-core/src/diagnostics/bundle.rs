//! A bounded, fixed-entry, uncompressed ZIP; no input files are opened.
use super::{DiagnosticSnapshot, context::RecentEventCounts};
use crate::private_output::publish_new;
use std::{
    io::{self, Write},
    path::Path,
};

const JSON: &[u8] = b"diagnostic.json";
const CONTENTS: &[u8] = b"CONTENTS.txt";
const EVENT_COUNTS: &[u8] = b"event_counts.json";
const MANIFEST: &[u8] = "VK Display redacted diagnostics (bundle format 1)\n\
\n\
diagnostic.json is the Studio preview: schema and Studio version, daemon\n\
connection and mode, supported display, requested output policy, sample\n\
freshness, reported frame rates, and allowlisted device check categories.\n\
Requested output policy is not physical screen feedback.\n\
CONTENTS.txt is this fixed list. There are no original logs, crash dumps,\n\
private configuration, file paths, host/user names, serials or media details.\n\
The application saves this bundle locally; there is no upload.\n"
    .as_bytes();
const EVENT_MANIFEST: &[u8] =
    "\nOptional event_counts.json contains only fixed category counts from the\n\
latest at most 64 observed events in the last five minutes of this daemon\n\
run. They are not timestamps, a complete log, or previous-run history.\n"
        .as_bytes();
const MAX_EVENT_COUNTS_BYTES: usize = 512;
const MAX_JSON_BYTES: usize = 8 * 1024;
const MAX_BUNDLE_BYTES: usize = 16 * 1024;

pub(super) fn save(snapshot: &DiagnosticSnapshot, destination: &Path) -> io::Result<()> {
    save_bundle(snapshot, destination, None)
}

pub(super) fn save_with_context(
    snapshot: &DiagnosticSnapshot,
    destination: &Path,
    counts: RecentEventCounts,
) -> io::Result<()> {
    save_bundle(snapshot, destination, Some(counts))
}

fn save_bundle(
    snapshot: &DiagnosticSnapshot,
    destination: &Path,
    counts: Option<RecentEventCounts>,
) -> io::Result<()> {
    validate_path(destination)?;
    let json = snapshot.to_pretty_json().map_err(io::Error::other)?;
    let bytes = match counts {
        Some(counts) => encode_with_counts(json.as_bytes(), counts)?,
        None => encode(json.as_bytes())?,
    };
    publish_new(destination, |file| file.write_all(&bytes))
}

fn validate_path(path: &Path) -> io::Result<()> {
    let invalid = || {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected an ordinary local ZIP path",
        )
    };
    let text = path.to_str().ok_or_else(invalid)?;
    if !path.is_absolute()
        || text.starts_with("//")
        || text.starts_with('\\')
        || text.contains("://")
        || text.chars().any(char::is_control)
        || text
            .rsplit('/')
            .next()
            .is_some_and(|tail| matches!(tail, "" | "." | ".."))
        || !path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
        || path
            .components()
            .any(|part| part == std::path::Component::ParentDir)
    {
        return Err(invalid());
    }
    #[cfg(windows)]
    if !crate::local_file::windows_path_with_extension(text, "zip") {
        return Err(invalid());
    }
    Ok(())
}

fn encode(json: &[u8]) -> io::Result<Vec<u8>> {
    encode_entries(json, &[(JSON, json), (CONTENTS, MANIFEST)])
}

fn encode_with_counts(json: &[u8], counts: RecentEventCounts) -> io::Result<Vec<u8>> {
    let event_json = counts.to_pretty_json()?;
    if event_json.len() > MAX_EVENT_COUNTS_BYTES {
        return Err(io::Error::other(
            "diagnostic event counts exceed their byte limit",
        ));
    }
    let manifest = [MANIFEST, EVENT_MANIFEST].concat();
    encode_entries(
        json,
        &[
            (JSON, json),
            (CONTENTS, &manifest),
            (EVENT_COUNTS, event_json.as_bytes()),
        ],
    )
}

fn encode_entries(json: &[u8], entries: &[(&[u8], &[u8])]) -> io::Result<Vec<u8>> {
    const LOCAL_HEADER_BYTES: usize = 30;
    const CENTRAL_HEADER_BYTES: usize = 46;
    const EOCD_BYTES: usize = 22;
    if json.len() > MAX_JSON_BYTES {
        return Err(io::Error::other(
            "diagnostic ZIP JSON exceeds its byte limit",
        ));
    }
    let size = EOCD_BYTES
        + entries
            .iter()
            .map(|(name, bytes)| {
                LOCAL_HEADER_BYTES + CENTRAL_HEADER_BYTES + name.len() * 2 + bytes.len()
            })
            .sum::<usize>();
    if size > MAX_BUNDLE_BYTES {
        return Err(io::Error::other("diagnostic ZIP exceeds its byte limit"));
    }

    // PKZIP Stored: no compression, flags, extras, comments, variable names,
    // user metadata, or file times. The DOS date is always 1980-01-01.
    let mut output = Vec::with_capacity(size);
    let mut central = Vec::new();
    for &(name, bytes) in entries {
        let offset = output.len() as u32;
        let length = bytes.len() as u32;
        let name_length = name.len() as u16;
        let crc = crc32fast::hash(bytes);
        dwords(&mut output, &[0x0403_4b50]);
        words(&mut output, &[10, 0, 0, 0, 0x21]);
        dwords(&mut output, &[crc, length, length]);
        words(&mut output, &[name_length, 0]);
        output.extend_from_slice(name);
        output.extend_from_slice(bytes);

        dwords(&mut central, &[0x0201_4b50]);
        words(&mut central, &[10, 10, 0, 0, 0, 0x21]);
        dwords(&mut central, &[crc, length, length]);
        words(&mut central, &[name_length, 0, 0, 0, 0]);
        dwords(&mut central, &[0, offset]);
        central.extend_from_slice(name);
    }
    let central_offset = output.len() as u32;
    output.extend_from_slice(&central);
    dwords(&mut output, &[0x0605_4b50]);
    words(
        &mut output,
        &[0, 0, entries.len() as u16, entries.len() as u16],
    );
    dwords(&mut output, &[central.len() as u32, central_offset]);
    words(&mut output, &[0]);
    debug_assert_eq!(output.len(), size);
    Ok(output)
}

fn words(buffer: &mut Vec<u8>, values: &[u16]) {
    for value in values {
        buffer.extend_from_slice(&value.to_le_bytes());
    }
}

fn dwords(buffer: &mut Vec<u8>, values: &[u32]) {
    for value in values {
        buffer.extend_from_slice(&value.to_le_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn archive_has_exactly_two_fixed_stored_entries() {
        let snapshot = DiagnosticSnapshot::capture(false, None);
        let json = snapshot.to_pretty_json().unwrap();
        let bytes = encode(json.as_bytes()).unwrap();
        let u16_at = |offset| u16::from_le_bytes(bytes[offset..offset + 2].try_into().unwrap());
        let u32_at = |offset| u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
        let footer = bytes.len() - 22;
        assert_eq!(u32_at(footer), 0x0605_4b50);
        assert_eq!(u16_at(footer + 8), 2);
        assert_eq!(u16_at(footer + 10), 2);
        assert_eq!(u16_at(footer + 20), 0);
        let central_size = u32_at(footer + 12) as usize;
        let mut central = u32_at(footer + 16) as usize;
        assert_eq!(central + central_size, footer);

        for (name, expected) in [(JSON, json.as_bytes()), (CONTENTS, MANIFEST)] {
            assert_eq!(u32_at(central), 0x0201_4b50);
            assert_eq!(u16_at(central + 10), 0); // stored, no compression
            assert_eq!(u16_at(central + 12), 0); // fixed time
            assert_eq!(u16_at(central + 14), 0x21); // fixed date
            assert_eq!(u16_at(central + 28) as usize, name.len());
            assert_eq!(u16_at(central + 30), 0); // extra field length
            assert_eq!(u16_at(central + 32), 0); // comment length
            assert_eq!(u32_at(central + 16), crc32fast::hash(expected));
            assert_eq!(&bytes[central + 46..central + 46 + name.len()], name);
            let local = u32_at(central + 42) as usize;
            assert_eq!(u32_at(local), 0x0403_4b50);
            assert_eq!(u32_at(local + 18) as usize, expected.len());
            assert_eq!(&bytes[local + 30..local + 30 + name.len()], name);
            let start = local + 30 + name.len();
            assert_eq!(&bytes[start..start + expected.len()], expected);
            central += 46 + name.len();
        }
        assert_eq!(central, footer);
    }

    #[test]
    fn rejects_oversize_json_before_creating_an_archive() {
        let largest = encode(&vec![b'x'; MAX_JSON_BYTES]).unwrap();
        assert!(largest.len() <= MAX_BUNDLE_BYTES);
        assert!(encode(&vec![b'x'; MAX_JSON_BYTES + 1]).is_err());
    }

    #[test]
    fn optional_event_counts_add_exactly_one_fixed_entry() {
        let json = DiagnosticSnapshot::capture(false, None)
            .to_pretty_json()
            .unwrap();
        let counts = RecentEventCounts {
            daemon_started: 1,
            device_fault_observed: 2,
            ..RecentEventCounts::default()
        };
        let expected = counts.to_pretty_json().unwrap();
        let bytes = encode_with_counts(json.as_bytes(), counts).unwrap();
        let mut pos = 0;
        for (name, content) in [
            (JSON, json.as_bytes()),
            (CONTENTS, [MANIFEST, EVENT_MANIFEST].concat().as_slice()),
            (EVENT_COUNTS, expected.as_bytes()),
        ] {
            assert_eq!(&bytes[pos..pos + 4], b"PK\x03\x04");
            let size = u32::from_le_bytes(bytes[pos + 18..pos + 22].try_into().unwrap()) as usize;
            let name_start = pos + 30;
            let data_start = name_start + name.len();
            assert_eq!(&bytes[name_start..data_start], name);
            assert_eq!(&bytes[data_start..data_start + size], content);
            pos = data_start + size;
        }
        assert_eq!(&bytes[pos..pos + 4], b"PK\x01\x02");
        assert_eq!(bytes[bytes.len() - 12], 3);
        assert!(
            !encode(json.as_bytes())
                .unwrap()
                .windows(EVENT_COUNTS.len())
                .any(|x| x == EVENT_COUNTS)
        );

        let invalid = RecentEventCounts {
            device_fault_observed: u8::MAX,
            ..counts
        };
        assert!(encode_with_counts(json.as_bytes(), invalid).is_err());
    }

    #[test]
    fn authorizes_only_an_explicit_local_zip_name() {
        let valid = if cfg!(windows) {
            r"C:\ordinary\report.ZIP"
        } else {
            "/ordinary/report.ZIP"
        };
        assert!(validate_path(Path::new(valid)).is_ok());
        let local = if cfg!(windows) {
            r"C:\ordinary\"
        } else {
            "/ordinary/"
        };
        for invalid in [
            String::from("relative.zip"),
            String::from("//host/share/report.zip"),
            String::from("https://example.test/report.zip"),
            format!("{local}../report.zip"),
            format!("{local}report.json"),
            format!("{local}report.zip/."),
            format!("{local}report.zip/"),
            format!("{local}report\n.zip"),
        ] {
            assert!(validate_path(Path::new(&invalid)).is_err(), "{invalid}");
        }
    }

    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn write_failure_does_not_publish_or_leave_staging_files() {
        let root = std::env::temp_dir().join(crate::config::random_id().unwrap());
        std::fs::create_dir(&root).unwrap();
        let zip = root.join("partial.zip");
        let error = publish_new(&zip, |file| {
            file.write_all(b"not a complete ZIP")?;
            Err(io::ErrorKind::WriteZero.into())
        })
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WriteZero);
        assert!(!zip.exists());
        assert_eq!(root.read_dir().unwrap().count(), 0);
        std::fs::remove_dir(root).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linked_parent_and_existing_final_file_are_never_written() {
        use std::{fs, os::unix::fs::symlink};
        let root = std::env::temp_dir().join(crate::config::random_id().unwrap());
        fs::create_dir(&root).unwrap();
        let target = root.join("real-directory");
        fs::create_dir(&target).unwrap();
        let link = root.join("alias-directory");
        symlink(&target, &link).unwrap();
        let snapshot = DiagnosticSnapshot::capture(false, None);
        assert!(save(&snapshot, &link.join("synthetic.zip")).is_err());
        assert!(!target.join("synthetic.zip").exists());
        let existing = target.join("existing.zip");
        fs::write(&existing, b"untouched").unwrap();
        assert_eq!(
            save(&snapshot, &existing).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(fs::read(&existing).unwrap(), b"untouched");
        assert_eq!(target.read_dir().unwrap().count(), 1);
        fs::remove_file(link).unwrap();
        fs::remove_file(existing).unwrap();
        fs::remove_dir(target).unwrap();
        fs::remove_dir(root).unwrap();
    }
}

#[cfg(all(test, target_os = "linux"))]
mod linux_permissions {
    use super::*;
    use rustix::fs::Mode;
    use std::{
        fs,
        os::{
            unix::fs::{DirBuilderExt, PermissionsExt},
            unix::process::CommandExt,
        },
        path::PathBuf,
        process::Command,
    };

    struct Root(PathBuf);

    impl Root {
        fn new() -> Self {
            let path = std::env::temp_dir().join(crate::config::random_id().unwrap());
            fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Root {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn actual_export_respects_restrictive_umasks_without_requiring_a_subdirectory() {
        const TARGET: &str = "VK_DIAG_TEST_UMASK_DESTINATION";
        const THIS_TEST: &str = "diagnostics::bundle::linux_permissions::actual_export_respects_restrictive_umasks_without_requiring_a_subdirectory";
        let snapshot = DiagnosticSnapshot::capture(false, None);
        if let Some(target) = std::env::var_os(TARGET) {
            save(&snapshot, Path::new(&target)).unwrap();
            return;
        }

        let root = Root::new();
        let expected_bytes = encode(snapshot.to_pretty_json().unwrap().as_bytes()).unwrap();
        for (mask, expected_mode) in [(0o177, 0o600), (0o277, 0o400), (0o777, 0o000)] {
            let target = root.0.join(format!("mode-{mask:o}.zip"));
            let mut command = Command::new(std::env::current_exe().unwrap());
            command
                .args(["--exact", THIS_TEST, "--nocapture"])
                .env(TARGET, &target);
            // SAFETY: the callback runs only in the test child and performs a
            // single umask system call, without heap, locks, or parent changes.
            unsafe {
                command.pre_exec(move || {
                    rustix::process::umask(Mode::from_raw_mode(mask));
                    Ok(())
                });
            }
            let output = command.output().unwrap();
            assert!(
                output.status.success(),
                "{} {}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr),
            );
            let metadata = fs::metadata(&target).unwrap();
            assert_eq!(metadata.permissions().mode() & 0o777, expected_mode);
            assert_eq!(metadata.len(), expected_bytes.len() as u64);
            if expected_mode != 0 {
                assert_eq!(fs::read(target).unwrap(), expected_bytes);
            }
        }
        assert_eq!(root.0.read_dir().unwrap().count(), 3);
    }

    #[test]
    fn does_not_require_listing_the_writable_output_directory() {
        let root = Root::new();
        let destination = root.0.join("report.zip");
        fs::set_permissions(&root.0, fs::Permissions::from_mode(0o300)).unwrap();
        let result = save(&DiagnosticSnapshot::capture(false, None), &destination);
        fs::set_permissions(&root.0, fs::Permissions::from_mode(0o700)).unwrap();
        result.unwrap();
        assert!(fs::metadata(destination).unwrap().len() > 22);
        assert_eq!(root.0.read_dir().unwrap().count(), 1);
    }

    #[test]
    fn stages_by_short_leaf_even_near_the_absolute_path_limit() {
        let root = Root::new();
        let mut directory = root.0.clone();
        let current_length = |path: &Path| path.as_os_str().as_encoded_bytes().len();
        while current_length(&directory) < 4_080 {
            let segment_length = (4_080 - current_length(&directory) - 1).clamp(1, 200);
            directory.push("n".repeat(segment_length));
            fs::create_dir(&directory).unwrap();
        }
        let destination = directory.join("report.zip");
        assert!((4_080..4_096).contains(&current_length(&destination)));
        save(&DiagnosticSnapshot::capture(false, None), &destination).unwrap();
        assert!(fs::metadata(destination).unwrap().len() > 22);
        assert_eq!(directory.read_dir().unwrap().count(), 1);
    }
}
