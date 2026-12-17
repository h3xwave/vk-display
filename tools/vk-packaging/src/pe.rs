//! Static PE checks only; no DLL, application or Setup is loaded.
use anyhow::{Context, Result, bail, ensure};
use std::{
    collections::BTreeSet,
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
};

fn slice(bytes: &[u8], at: usize, len: usize) -> Result<&[u8]> {
    bytes
        .get(at..)
        .and_then(|b| b.get(..len))
        .context("PE read is out of bounds")
}
fn word(bytes: &[u8], at: usize) -> Result<u16> {
    Ok(u16::from_le_bytes(slice(bytes, at, 2)?.try_into()?))
}
fn dword(bytes: &[u8], at: usize) -> Result<u32> {
    Ok(u32::from_le_bytes(slice(bytes, at, 4)?.try_into()?))
}

// Match the same CRT/USB dependency families regardless of DLL capitalization.
fn external(name: &str) -> bool {
    [
        "vcruntime",
        "msvcp",
        "libgcc",
        "libstdc",
        "libwinpthread",
        "libc++",
        "libunwind",
        "libusb",
    ]
    .iter()
    .any(|prefix| name.starts_with(prefix))
        || name
            .strip_prefix("msvcr")
            .and_then(|s| s.as_bytes().first())
            .is_some_and(u8::is_ascii_digit)
}

pub(crate) fn imports(data: &[u8]) -> Result<Vec<u8>> {
    let start = dword(data, 60)? as usize;
    let head = slice(data, start, 24)?;
    ensure!(
        data.starts_with(b"MZ") && head.starts_with(b"PE\0\0"),
        "not a PE image"
    );
    let opt = slice(data, start + 24, word(head, 20)? as usize)?;
    ensure!(
        word(head, 4)? == 0x8664 && word(opt, 0)? == 0x20b,
        "expected a Windows x64 executable"
    );
    ensure!(
        opt.len() >= 128 && word(opt, 68)? == 2,
        "expected a Windows GUI subsystem executable"
    );
    let sections = slice(data, start + 24 + opt.len(), 40 * word(head, 6)? as usize)?;
    let resolve = |rva: u32, len: usize| -> Result<usize> {
        for row in sections.as_chunks::<40>().0 {
            if let Some(delta) = rva.checked_sub(dword(row, 12)?) {
                let raw = (dword(row, 20)? as usize)
                    .checked_add(delta as usize)
                    .context("invalid import RVA")?;
                if (dword(row, 16)? as usize).saturating_sub(delta as usize) >= len
                    && slice(data, raw, len).is_ok()
                {
                    return Ok(raw);
                }
            }
        }
        bail!("invalid import RVA")
    };
    let import_rva = dword(opt, 120)?;
    let size = dword(opt, 124)? as usize;
    ensure!(
        dword(opt, 108)? >= 2 && import_rva != 0 && size >= 40,
        "missing PE import directory"
    );
    let mut names = BTreeSet::new();
    for row in slice(data, resolve(import_rva, size)?, size)?
        .as_chunks::<20>()
        .0
    {
        if row == &[0; 20] {
            ensure!(!names.is_empty(), "empty PE import directory");
            let sorted: Vec<String> = names.into_iter().collect();
            return Ok(format!("{}\n", sorted.join("\n")).into_bytes());
        }
        let at = resolve(dword(row, 12)?, 1)?;
        let end = data[at..]
            .iter()
            .take(256)
            .position(|b| *b == 0)
            .context("invalid PE import name")?;
        let name = &data[at..at + end];
        ensure!(
            !name.is_empty() && name.is_ascii(),
            "invalid PE import name"
        );
        let name = std::str::from_utf8(name)?.to_ascii_lowercase();
        ensure!(
            !external(&name),
            "non-portable CRT or USB dependency: {name}"
        );
        names.insert(name);
    }
    bail!("unterminated PE import directory")
}

fn read_at(file: &mut File, at: u64, len: usize) -> Result<Vec<u8>> {
    file.seek(SeekFrom::Start(at))?;
    let mut data = vec![0_u8; len];
    file.read_exact(&mut data)
        .context("setup PE read is out of bounds")?;
    Ok(data)
}

/// Map only the PE resource directory, keeping large installer overlays out of RAM.
pub(crate) fn verify_user_manifest(path: &Path) -> Result<usize> {
    let mut file = File::open(path)?;
    let dos = read_at(&mut file, 0, 64)?;
    ensure!(dos.starts_with(b"MZ"), "setup is not a Windows PE");
    let at = u64::from(dword(&dos, 60)?);
    let pe = read_at(&mut file, at, 24)?;
    ensure!(pe.starts_with(b"PE\0\0"), "setup has no Windows PE header");
    let count = word(&pe, 6)? as usize;
    let opt_len = word(&pe, 20)? as usize;
    ensure!(
        (1..=96).contains(&count) && (2..=1024).contains(&opt_len),
        "unexpected PE section table"
    );
    let opt = read_at(&mut file, at + 24, opt_len)?;
    let table = match (word(&pe, 4)?, word(&opt, 0)?) {
        (0x14c, 0x10b) => 96,
        (0x8664, 0x20b) => 112,
        _ => bail!("setup PE architecture and optional header do not match"),
    };
    ensure!(
        dword(&opt, table - 4)? >= 3,
        "setup has no PE resource directory"
    );
    let rva = dword(&opt, table + 16)?;
    let size = dword(&opt, table + 20)?;
    ensure!(
        rva != 0 && (16..=1024 * 1024).contains(&size),
        "invalid resource directory size"
    );
    let section_at = at + 24 + opt_len as u64;
    let sections = read_at(&mut file, section_at, 40 * count)?;
    let mut mappings = Vec::new();
    for row in sections.as_chunks::<40>().0 {
        let virtual_size = dword(row, 8)?;
        let raw_size = dword(row, 16)?;
        let bound = if virtual_size == 0 {
            raw_size
        } else {
            virtual_size.min(raw_size)
        };
        if let Some(delta) = rva.checked_sub(dword(row, 12)?)
            && bound.saturating_sub(delta) >= size
        {
            mappings.push(u64::from(dword(row, 20)?) + u64::from(delta));
        }
    }
    ensure!(
        mappings.len() == 1 && mappings[0] >= section_at + sections.len() as u64,
        "setup PE resource RVA has no unique file mapping"
    );
    let data = read_at(&mut file, mappings[0], size as usize)?;
    let mut resources = Resources {
        data: &data,
        used: Vec::new(),
    };
    let manifest_type = resources.directory(0, 24)?;
    let process = resources.directory(manifest_type, 1)?;
    let languages = resources.entries(process, true)?;
    let mut xml = Vec::new();
    for (_, ptr) in languages {
        ensure!(ptr & DIRECTORY == 0, "invalid manifest language record");
        let row = resources.record(ptr as usize, 16)?;
        let size = dword(row, 4)? as usize;
        ensure!(
            (1..=65536).contains(&size),
            "missing or oversized manifest XML"
        );
        let offset = dword(row, 0)?
            .checked_sub(rva)
            .context("invalid manifest location")? as usize;
        xml.push((offset, size));
    }
    for &(offset, size) in &xml {
        let bytes = slice(&data, offset, size)?;
        ensure!(
            !resources.overlaps(offset, size),
            "manifest XML overlaps a PE resource record"
        );
        check_xml(bytes)?;
    }
    Ok(xml.len())
}

const DIRECTORY: u32 = 1 << 31;
struct Resources<'a> {
    data: &'a [u8],
    used: Vec<std::ops::Range<usize>>,
}
impl<'a> Resources<'a> {
    fn overlaps(&self, at: usize, len: usize) -> bool {
        self.used.iter().any(|r| at < r.end && r.start < at + len)
    }
    fn record(&mut self, at: usize, len: usize) -> Result<&'a [u8]> {
        let data = slice(self.data, at, len)?;
        ensure!(
            at.is_multiple_of(4) && !self.overlaps(at, len),
            "unaligned or overlapping PE resource records"
        );
        self.used.push(at..at + len);
        Ok(data)
    }
    fn entries(&mut self, at: usize, languages: bool) -> Result<Vec<(u32, u32)>> {
        let header = slice(self.data, at, 16)?;
        let named = word(header, 12)? as usize;
        let numbered = word(header, 14)? as usize;
        ensure!(
            named + numbered <= 512 && (!languages || (named == 0 && (1..=64).contains(&numbered))),
            "invalid process manifest languages or directory"
        );
        let rows = self.record(at, 16 + 8 * (named + numbered))?;
        for row in rows[16..16 + 8 * named].as_chunks::<8>().0 {
            let name = dword(row, 0)?;
            ensure!(name & DIRECTORY != 0, "invalid named resource entries");
            let offset = (name & !DIRECTORY) as usize;
            let len = word(self.data, offset)? as usize;
            ensure!(offset.is_multiple_of(2) && len > 0, "invalid resource name");
            slice(self.data, offset + 2, len * 2)?;
        }
        let mut entries = Vec::new();
        let mut previous = None;
        for row in rows[16 + 8 * named..].as_chunks::<8>().0 {
            let id = dword(row, 0)?;
            ensure!(
                id <= 65535 && previous.is_none_or(|n| id > n),
                "PE numeric resource IDs are invalid or not strictly ordered"
            );
            entries.push((id, dword(row, 4)?));
            previous = Some(id);
        }
        Ok(entries)
    }
    fn directory(&mut self, at: usize, id: u32) -> Result<usize> {
        let ptr = self
            .entries(at, false)?
            .into_iter()
            .find(|e| e.0 == id)
            .map_or(0, |e| e.1);
        ensure!(
            ptr & DIRECTORY != 0,
            "no unique RT_MANIFEST/#1 process manifest"
        );
        Ok((ptr & !DIRECTORY) as usize)
    }
}

fn check_xml(bytes: &[u8]) -> Result<()> {
    const ASM: &str = "urn:schemas-microsoft-com:asm.v1";
    const TRUST: &str = "urn:schemas-microsoft-com:asm.v3";
    let little = bytes.starts_with(&[0xff, 0xfe]) || bytes.starts_with(b"<\0");
    let text = if little || bytes.starts_with(&[0xfe, 0xff]) || bytes.starts_with(b"\0<") {
        ensure!(
            bytes.len().is_multiple_of(2),
            "malformed UTF-16 manifest XML"
        );
        let units: Vec<_> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| {
                if little {
                    u16::from_le_bytes([b[0], b[1]])
                } else {
                    u16::from_be_bytes([b[0], b[1]])
                }
            })
            .collect();
        String::from_utf16(&units)?
    } else {
        std::str::from_utf8(bytes)?.to_owned()
    };
    let upper = text.to_ascii_uppercase();
    ensure!(
        !upper.contains("<!DOCTYPE") && !upper.contains("<!ENTITY"),
        "manifest XML must not include DTDs or entities"
    );
    let doc = roxmltree::Document::parse(text.trim_start_matches('\u{feff}'))
        .context("malformed manifest XML")?;
    let root = doc.root_element();
    ensure!(
        root.has_tag_name((ASM, "assembly")) && root.attribute("manifestVersion") == Some("1.0"),
        "expected asm.v1 assembly with manifestVersion=1.0"
    );
    let mut children = root.children().filter(|node| node.is_element()).peekable();
    children.next_if(|n| n.has_tag_name((ASM, "noInherit")));
    let identity = children.next().context("missing assemblyIdentity")?;
    ensure!(
        identity.has_tag_name((ASM, "assemblyIdentity"))
            && !children.any(|n| n.has_tag_name((ASM, "assemblyIdentity"))),
        "expected one leading assemblyIdentity"
    );
    let name = identity.attribute("name").unwrap_or("");
    let version = identity.attribute("version").unwrap_or("");
    ensure!(
        !name.is_empty()
            && name.trim() == name
            && identity.attribute("type") == Some("win32")
            && version.split('.').count() == 4
            && version.split('.').all(|t| t.len() <= 5
                && t.bytes().all(|b| b.is_ascii_digit())
                && t.parse::<u16>().is_ok())
            && !identity.children().any(|n| n.is_element()
                || (n.is_text() && n.text().is_some_and(|s| !s.trim().is_empty()))),
        "invalid assemblyIdentity"
    );
    let mut levels = root
        .descendants()
        .filter(|n| n.is_element() && n.tag_name().name() == "requestedExecutionLevel");
    let level = levels.next().context("missing requestedExecutionLevel")?;
    let mut current = level;
    for tag in [
        "requestedExecutionLevel",
        "requestedPrivileges",
        "security",
        "trustInfo",
    ] {
        ensure!(
            current.has_tag_name((TRUST, tag)),
            "wrong execution level namespace or ancestry"
        );
        current = current.parent().context("missing manifest ancestor")?;
    }
    ensure!(
        levels.next().is_none()
            && current == root
            && level.attribute("level") == Some("asInvoker")
            && level.attribute("uiAccess") == Some("false"),
        "setup RT_MANIFEST/#1 must consistently declare asInvoker and uiAccess=false"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::*;
    fn verify(data: &[u8]) -> Result<usize> {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("synthetic.exe");
        std::fs::write(&path, data).unwrap();
        verify_user_manifest(&path)
    }
    #[test]
    fn portable_pe_requires_an_amd64_gui_and_system_imports() {
        let app_data = app("KERNEL32.DLL");
        assert_eq!(imports(&app_data).unwrap(), b"kernel32.dll\n");
        for dependency in [
            "vcruntime140.dll",
            "MSVCP140.dll",
            "MSVCR90.dll",
            "libgcc_s_seh-1.dll",
            "libstdc++.dll",
            "libwinpthread-1.dll",
            "libc++.dll",
            "libunwind.dll",
            "libUSB-1.0.dll",
        ] {
            assert!(imports(&app(dependency)).is_err());
        }
        for at in [68, 88, 88 + 68, 88 + 108, 88 + 124] {
            let mut wrong = app_data.clone();
            put16(&mut wrong, at, 0);
            assert!(imports(&wrong).is_err());
        }
        assert!(imports(&app_data[..500]).is_err());
    }
    #[test]
    fn manifests_require_as_invoker_for_every_language() {
        let standard = xml();
        let utf16: Vec<_> = std::iter::once(0xfeff)
            .chain(standard.encode_utf16())
            .flat_map(u16::to_le_bytes)
            .collect();
        assert_eq!(
            verify(&setup(&[standard.as_bytes(), &utf16], false)).unwrap(),
            2
        );
        for other in [
            standard.replace("asInvoker", "requireAdministrator"),
            standard.replace("false", "true"),
            standard.replace("asm.v3", "asm.v1"),
        ] {
            assert!(verify(&setup(&[standard.as_bytes(), other.as_bytes()], false)).is_err());
        }
    }
    #[test]
    fn requires_process_resource_by_numeric_id() {
        for (at, id) in [(16, 16), (40, 2)] {
            let mut data = setup(&[xml().as_bytes()], false);
            put32(&mut data, 512 + at, id);
            assert!(verify(&data).is_err());
        }
        assert!(verify(&setup(&[], false)).is_err());
    }
    #[test]
    fn malformed_or_conflicting_execution_xml_is_rejected() {
        let standard = xml();
        for invalid in ["asInvoker".into(),standard.replace("manifestVersion","<invalid"),standard.replace("requestedPrivileges","display"),
            standard.replace("</requestedPrivileges>",r#"<requestedExecutionLevel level="asInvoker" uiAccess="false"/></requestedPrivileges>"#),
            format!("<!DOCTYPE assembly>{standard}")] {
            assert!(check_xml(invalid.as_bytes()).is_err());
        }
    }
    #[test]
    fn truncated_section_fails() {
        let mut data = setup(&[xml().as_bytes()], false);
        data.truncate(data.len() - 4);
        assert!(
            verify(&data)
                .unwrap_err()
                .to_string()
                .contains("out of bounds")
        );
    }
    #[test]
    fn named_sibling_preserves_numeric_lookup() {
        let mut data = setup(&[xml().as_bytes()], true);
        assert_eq!(verify(&data).unwrap(), 1);
        put16(&mut data, 512 + 12, 0);
        put16(&mut data, 512 + 14, 2);
        assert!(verify(&data).is_err());
    }
    #[test]
    fn resource_partitions_and_language_order_are_checked() {
        let standard = xml();
        let normal = setup(&[standard.as_bytes(), standard.as_bytes()], false);
        for (offset, value) in [
            (12, 1),
            (36, 1),
            (60, 0x10001),
            (64, 0x40a),
            (64, 0x40b),
            (68, 0x100000),
        ] {
            let mut data = normal.clone();
            put32(&mut data, 512 + offset, value);
            assert!(verify(&data).is_err());
        }
    }
    #[test]
    fn identity_and_manifest_version_are_mandatory() {
        let standard = xml();
        for invalid in [
            standard.replace(r#" manifestVersion="1.0""#, ""),
            standard.replace(r#"manifestVersion="1.0""#, r#"manifestVersion="2.0""#),
            standard.replace(IDENTITY, ""),
            standard.replace(IDENTITY, &IDENTITY.repeat(2)),
            standard.replace(
                IDENTITY,
                &format!("<description>Fixture</description>{IDENTITY}"),
            ),
            standard.replace(r#"name="VKDisplay.Smoke.Fixture""#, ""),
            standard.replace(r#"type="win32""#, ""),
            standard.replace("1.0.0.0", "1.0"),
            standard.replace("1.0.0.0", "65536.0.0.0"),
        ] {
            assert!(check_xml(invalid.as_bytes()).is_err());
        }
        check_xml(
            standard
                .replace(IDENTITY, &format!("<noInherit/>{IDENTITY}"))
                .as_bytes(),
        )
        .unwrap();
    }
}
