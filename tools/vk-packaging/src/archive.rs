//! ZIP I/O for both producers. The portable format uses ordered, ordinary files.
//! Never unpack a path supplied by an archive into the filesystem.
use crate::{hash_exact, sha256};
use anyhow::{Context, Result, ensure};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{Read, Seek, Write},
    path::Path,
};
use zip::{CompressionMethod, DateTime, ZipArchive, ZipWriter, write::SimpleFileOptions};

pub(crate) type Files = BTreeMap<String, Vec<u8>>;
pub(crate) const MAX_ARCHIVE: u64 = 256 * 1024 * 1024;
pub(crate) const MAX_ENTRIES: usize = 2048;

pub(crate) fn write_zip(path: &Path, files: &Files) -> Result<()> {
    let writer = File::create_new(path)?;
    encode(writer, files, CompressionMethod::Deflated)?;
    Ok(())
}

fn encode<'a, W: Write + Seek>(
    writer: W,
    files: impl IntoIterator<Item = (&'a String, &'a Vec<u8>)>,
    method: CompressionMethod,
) -> Result<W> {
    let mut zip = ZipWriter::new(writer);
    let options = SimpleFileOptions::default()
        .compression_method(method)
        .compression_level((method == CompressionMethod::Deflated).then_some(9))
        .unix_permissions(0o644)
        .last_modified_time(DateTime::default());
    for (name, data) in files {
        zip.start_file(name, options)?;
        zip.write_all(data)?;
    }
    Ok(zip.finish()?)
}

pub(crate) fn open_zip<R: Read + Seek>(reader: R) -> Result<ZipArchive<R>> {
    let mut zip = ZipArchive::new(reader)?;
    ensure!(
        zip.len() <= MAX_ENTRIES && !zip.metadata().has_duplicate_names(),
        "duplicated or excessive ZIP entries"
    );
    zip.validate_header_consistency()?;
    let mut total = 0_u64;
    for index in 0..zip.len() {
        let entry = zip.by_index_data(index)?;
        ensure!(
            entry.size() <= MAX_ARCHIVE - total,
            "expanded ZIP exceeds the staging limit"
        );
        total += entry.size();
    }
    Ok(zip)
}

/// Read one member, enforcing both the declared size and CRC through EOF.
pub(crate) fn read_member<R: Read + Seek>(
    zip: &mut ZipArchive<R>,
    name: &str,
    limit: u64,
) -> Result<Vec<u8>> {
    let mut entry = zip.by_name(name)?;
    let size = entry.size();
    ensure!(
        size <= limit.min(MAX_ARCHIVE),
        "{name}: member exceeds size limit"
    );
    let mut data = Vec::new();
    Read::by_ref(&mut entry)
        .take(size + 1)
        .read_to_end(&mut data)?;
    ensure!(
        data.len() as u64 == size,
        "unexpected ZIP member size: {name}"
    );
    Ok(data)
}

pub(crate) fn verify_zip<R: Read + Seek>(reader: R, files: &Files) -> Result<()> {
    let invalid = "portable ZIP listing or CRC check failed";
    let mut zip = open_zip(reader).context(invalid)?;
    ensure!(
        zip.file_names_raw().eq(files.keys().map(String::as_bytes)),
        "{invalid}"
    );
    let mut mismatch = None;
    for (index, (name, original)) in files.iter().enumerate() {
        let mut stream = zip.by_index(index).context(invalid)?;
        let size = stream.size();
        // Keep CRC and listing errors higher priority than content differences.
        if hash_exact(&mut stream, size).context(invalid)? != sha256(original) && mismatch.is_none()
        {
            mismatch = Some(name);
        }
    }
    if let Some(name) = mismatch {
        anyhow::bail!("portable ZIP changed {name}");
    }
    Ok(())
}

pub(crate) fn compare_materials(actual: &Path, expected: &Path) -> Result<usize> {
    let mut found =
        open_zip(File::open(actual)?).context("setup source and notices list differs")?;
    let mut approved = open_zip(File::open(expected)?)?;
    ensure!(
        found.len() == approved.len(),
        "setup source and notices list differs from portable build"
    );
    for index in 0..approved.len() {
        let expected = approved.by_index_data(index)?;
        let name = std::str::from_utf8(expected.name_raw())?.to_owned();
        let size = expected.size();
        let bytes = read_member(&mut approved, &name, size)?;
        ensure!(
            read_member(&mut found, &name, size).context("setup source or notice differs")?
                == bytes,
            "setup source or notice differs from portable build: {name}"
        );
    }
    Ok(found.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{self, Cursor};

    fn data(rows: &[(&str, &[u8])]) -> Files {
        rows.iter()
            .map(|(n, b)| (n.to_string(), b.to_vec()))
            .collect()
    }
    fn buffer(files: &Files) -> Cursor<Vec<u8>> {
        encode(Cursor::new(Vec::new()), files, CompressionMethod::Deflated).unwrap()
    }

    #[test]
    fn streams_once_even_for_empty_marker() {
        // Count reads across the compressed payload range rather than directory/header reads.
        struct Trace {
            bytes: Cursor<Vec<u8>>,
            range: std::ops::Range<u64>,
            hits: u64,
        }
        impl Seek for Trace {
            fn seek(&mut self, p: io::SeekFrom) -> io::Result<u64> {
                self.bytes.seek(p)
            }
        }
        impl Read for Trace {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                let at = self.bytes.position();
                let n = self.bytes.read(buf)?;
                self.hits += self
                    .range
                    .end
                    .min(at + n as u64)
                    .saturating_sub(at.max(self.range.start));
                Ok(n)
            }
        }
        let files = data(&[
            ("portable.flag", b""),
            ("source/vk-display-source.zip", &b"chunk".repeat(250000)),
        ]);
        let bytes = encode(Cursor::new(Vec::new()), &files, CompressionMethod::Stored).unwrap();
        let start = bytes
            .get_ref()
            .windows(5)
            .position(|s| s == b"chunk")
            .unwrap() as u64;
        let size = files["source/vk-display-source.zip"].len() as u64;
        // EOCD scanning may read the tail too; count the inner part only.
        let range = start + 100000..start + size - 100000;
        let mut trace = Trace {
            bytes,
            range: range.clone(),
            hits: 0,
        };
        verify_zip(&mut trace, &files).unwrap();
        assert_eq!(trace.hits, range.end - range.start);
        verify_zip(buffer(&files), &files).unwrap();
    }

    #[test]
    fn rejects_wrong_listing_or_order() {
        let files = data(&[("a", b""), ("b", b"")]);
        let reverse = encode(
            Cursor::new(Vec::new()),
            files.iter().rev(),
            CompressionMethod::Stored,
        )
        .unwrap();
        for zip in [
            buffer(&data(&[("a", b"")])),
            buffer(&data(&[("a", b""), ("b", b""), ("c", b"")])),
            reverse,
        ] {
            assert!(
                verify_zip(zip, &files)
                    .unwrap_err()
                    .to_string()
                    .contains("listing")
            );
        }
    }
    #[test]
    fn valid_crc_does_not_replace_content_comparison() {
        let zip = buffer(&data(&[("LICENSE", b"changed")]));
        assert!(
            verify_zip(zip, &data(&[("LICENSE", b"original")]))
                .unwrap_err()
                .to_string()
                .contains("changed LICENSE")
        );
    }
    #[test]
    fn crc_failure_takes_precedence() {
        let files = data(&[("a", b"first"), ("b", b"second")]);
        let mut zip = encode(Cursor::new(Vec::new()), &files, CompressionMethod::Stored).unwrap();
        let at = zip
            .get_ref()
            .windows(6)
            .position(|s| s == b"second")
            .unwrap();
        zip.get_mut()[at..at + 6].copy_from_slice(b"edited");
        assert!(
            verify_zip(zip, &data(&[("a", b"other"), ("b", b"edited")]))
                .unwrap_err()
                .to_string()
                .contains("CRC")
        );
    }

    #[test]
    fn compares_notices_by_name_and_content_not_order() {
        let d = tempfile::tempdir().unwrap();
        let (a, b) = (d.path().join("a.zip"), d.path().join("b.zip"));
        let mut files = data(&[
            ("source/fixture.zip", b"source"),
            ("third-party/LICENSE", b"license"),
        ]);
        write_zip(&a, &files).unwrap();
        encode(
            File::create_new(&b).unwrap(),
            files.iter().rev(),
            CompressionMethod::Stored,
        )
        .unwrap();
        assert_eq!(compare_materials(&a, &b).unwrap(), 2);
        files.insert("third-party/LICENSE".into(), b"change!".to_vec());
        encode(File::create(&b).unwrap(), &files, CompressionMethod::Stored).unwrap();
        assert!(compare_materials(&a, &b).is_err());
        files.remove("third-party/LICENSE");
        encode(File::create(&b).unwrap(), &files, CompressionMethod::Stored).unwrap();
        assert!(compare_materials(&a, &b).is_err());
    }
}
