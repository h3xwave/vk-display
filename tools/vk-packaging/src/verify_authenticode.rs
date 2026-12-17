//! Inspect the embedded record envelope offline. Only an explicit, pinned,
//! successful native Windows check conveys trust. Never run the selected EXE.
use crate::{Result, hash_exact, valid_digest};
use anyhow::{bail, ensure};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};

const SIGNED_DATA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 7, 2];
const MAX_EXE: u64 = 512 * 1024 * 1024;
const MAX_TABLE: u64 = 8 * 1024 * 1024;

#[derive(clap::Args)]
pub(crate) struct Args {
    /// Explicit, trusted local Windows executable.
    exe: PathBuf,
    /// Ask Windows to verify. System certificate trust can use the network.
    #[arg(long)]
    native_windows: bool,
    /// Acknowledge possible network use by native Windows trust verification.
    #[arg(long)]
    allow_windows_trust_network: bool,
    /// Trusted publisher certificate DER SHA-256, not the file's hash.
    #[arg(long)]
    expected_cert_sha256: Option<String>,
}

#[derive(serde::Deserialize)]
struct NativeResult {
    status: String,
    kind: String,
    certificate_sha256: String,
}

struct Inspection {
    state: &'static str,
    detail: String,
    code: i32,
}

fn report(state: &'static str, code: i32, detail: impl Into<String>) -> Inspection {
    Inspection {
        state,
        code,
        detail: detail.into(),
    }
}

// Read one bounded definite-length DER field, returning its contents and tail.
// No certificate parsing or cryptographic verification takes place here.
fn field(data: &[u8], tag: u8) -> Result<(&[u8], &[u8])> {
    ensure!(
        data.len() >= 2 && data[0] == tag,
        "unexpected PKCS#7 envelope field"
    );
    let mut rest = &data[2..];
    let mut len = data[1] as usize;
    if len & 0x80 != 0 {
        let width = len & 0x7f;
        ensure!(
            (1..=4).contains(&width) && rest.len() >= width && rest[0] != 0,
            "unsupported PKCS#7 envelope length"
        );
        len = rest[..width]
            .iter()
            .fold(0usize, |v, b| (v << 8) | usize::from(*b));
        ensure!(len >= 128, "noncanonical PKCS#7 envelope length");
        rest = &rest[width..];
    }
    ensure!(
        len <= rest.len(),
        "PKCS#7 envelope exceeds its certificate record"
    );
    Ok(rest.split_at(len))
}

fn signed_data(data: &[u8]) -> Result<()> {
    let (content, padding) = field(data, 0x30)?;
    ensure!(
        padding.len() <= 7 && padding.iter().all(|b| *b == 0),
        "unexpected data after the PKCS#7 envelope"
    );
    let (oid, rest) = field(content, 6)?;
    ensure!(
        oid == SIGNED_DATA,
        "PE certificate record is not PKCS#7 SignedData"
    );
    let (enclosed, tail) = field(rest, 0xa0)?;
    let (body, end) = field(enclosed, 0x30)?;
    ensure!(
        !body.is_empty() && tail.is_empty() && end.is_empty(),
        "invalid PKCS#7 SignedData envelope"
    );
    Ok(())
}

// Offsets below are constrained by the complete fixed-size headers and records
// read before accessing each field.
fn u16_at(data: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes(data[offset..offset + 2].try_into().unwrap())
}
fn u32_at(data: &[u8], offset: usize) -> u64 {
    u64::from(u32::from_le_bytes(
        data[offset..offset + 4].try_into().unwrap(),
    ))
}

fn embedded_records(stream: &mut (impl Read + Seek)) -> Result<u32> {
    let size = stream.seek(SeekFrom::End(0))?;
    ensure!(
        (64..=MAX_EXE).contains(&size),
        "file size is outside the supported PE range"
    );
    let mut read = |at: u64, len: u64| -> Result<Vec<u8>> {
        ensure!(at + len <= size, "PE data is out of bounds");
        stream.seek(SeekFrom::Start(at))?;
        let mut out = vec![0u8; len as usize];
        stream.read_exact(&mut out)?;
        Ok(out)
    };
    let header = read(0, 64)?;
    let pe = u32_at(&header, 60);
    ensure!(
        &header[..2] == b"MZ" && (64..=1024 * 1024).contains(&pe),
        "not a supported Windows EXE"
    );
    let coff = read(pe, 24)?;
    ensure!(&coff[..4] == b"PE\0\0", "missing Windows PE header");
    let sections = u64::from(u16_at(&coff, 6));
    let opt_len = u64::from(u16_at(&coff, 20));
    ensure!(
        (1..=96).contains(&sections) && (2..=1024).contains(&opt_len),
        "unsupported PE header or section count"
    );
    let optional = read(pe + 24, opt_len)?;
    let directory = match u16_at(&optional, 0) {
        0x10b => 96,
        0x20b => 112,
        _ => bail!("unsupported PE optional header"),
    };
    ensure!(
        optional.len() >= directory,
        "unsupported PE optional header"
    );
    if u32_at(&optional, directory - 4) <= 4 {
        return Ok(0);
    }
    ensure!(
        optional.len() >= directory + 40,
        "truncated PE certificate data-directory entry"
    );
    // Unlike other directory entries, the Security Directory uses a file offset.
    let start = u32_at(&optional, directory + 32);
    let len = u32_at(&optional, directory + 36);
    if start == 0 && len == 0 {
        return Ok(0);
    }
    let section_at = pe + 24 + opt_len;
    let table = read(section_at, 40 * sections)?;
    let header_end = section_at + 40 * sections;
    ensure!(
        start.is_multiple_of(8)
            && len.is_multiple_of(8)
            && start >= header_end
            && (8..=MAX_TABLE).contains(&len),
        "misaligned or unsupported PE certificate table"
    );
    for section in table.as_chunks::<40>().0 {
        let n = u32_at(section, 16);
        let offset = u32_at(section, 20);
        ensure!(
            n == 0 || (offset >= header_end && offset + n <= start),
            "PE certificate table overlaps section data"
        );
    }
    let end = start + len;
    ensure!(end <= size, "PE certificate table is out of bounds");
    let mut matched = 0;
    let mut cursor = start;
    let mut entries = 0;
    while cursor < end {
        entries += 1;
        ensure!(
            entries <= 64 && cursor + 8 <= end,
            "unsupported PE certificate entry count"
        );
        let item = read(cursor, 8)?;
        let n = u32_at(&item, 0);
        let padded = (n + 7) & !7;
        ensure!(
            n > 8
                && cursor + padded <= end
                && read(cursor + n, padded - n)?.iter().all(|b| *b == 0),
            "invalid PE certificate entry length or padding"
        );
        if matches!(u16_at(&item, 4), 0x100 | 0x200) && u16_at(&item, 6) == 2 {
            signed_data(&read(cursor + 8, n - 8)?)?;
            matched += 1;
        }
        cursor += padded;
    }
    Ok(matched)
}

fn local_exe(path: &Path) -> Result<PathBuf> {
    let target = std::path::absolute(path)?;
    ensure!(
        target
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("exe")),
        "select one Windows .exe file, not a ZIP, DLL, script, or certificate"
    );
    #[cfg(windows)]
    crate::upgrade_preflight::check_local_path(&target, false)?;
    #[cfg(not(windows))]
    {
        let mut parents = target.ancestors().skip(1).collect::<Vec<_>>();
        while let Some(dir) = parents.pop() {
            ensure!(
                dir.symlink_metadata()?.is_dir(),
                "selected path has a symbolic or non-directory parent"
            );
        }
    }
    ensure!(
        target.symlink_metadata()?.is_file(),
        "selected EXE is not an ordinary file"
    );
    Ok(target)
}

fn native_windows_result(_path: &Path) -> Result<NativeResult> {
    #[cfg(windows)]
    {
        use crate::system_powershell::{self, Probe};
        Ok(serde_json::from_slice(&system_powershell::run(
            Probe::Authenticode(_path),
        )?)?)
    }
    #[cfg(not(windows))]
    bail!("native verifier unavailable")
}

fn verify(
    args: &Args,
    windows: bool,
    native: impl FnOnce(&Path) -> Result<NativeResult>,
) -> Result<Inspection> {
    let path = local_exe(&args.exe)?;
    let mut file = File::open(&path)?;
    let before = file.metadata()?;
    let count = embedded_records(&mut file)?;
    let after = file.metadata()?;
    ensure!(
        before.len() == after.len() && before.modified()? == after.modified()?,
        "selected file changed during inspection"
    );
    if count == 0 {
        return Ok(report(
            "NO_EMBEDDED_SIGNATURE",
            1,
            "No supported embedded PKCS#7 record. Catalog signatures were not checked.",
        ));
    }
    if !args.native_windows {
        return Ok(report(
            "EMBEDDED_NOT_VERIFIED",
            1,
            format!("{count} embedded record(s); Windows trust was not requested."),
        ));
    }
    let Some(expected) = args
        .expected_cert_sha256
        .as_ref()
        .map(|p| p.to_ascii_lowercase())
        .filter(|p| valid_digest(p))
    else {
        return Ok(report(
            "EXPECTED_PUBLISHER_REQUIRED",
            1,
            "Supply the publisher's independently trusted certificate DER SHA-256.",
        ));
    };
    if !windows {
        return Ok(report(
            "NATIVE_UNAVAILABLE",
            1,
            "An embedded record exists, but native Windows trust is unavailable here.",
        ));
    }
    if !args.allow_windows_trust_network {
        return Ok(report(
            "NATIVE_CONSENT_REQUIRED",
            1,
            "Windows certificate trust may use the network; explicitly acknowledge that before invoking it.",
        ));
    }
    file.rewind()?;
    let digest = hash_exact(file, before.len())?;
    let Ok(result) = native(&path) else {
        return Ok(report(
            "NATIVE_UNAVAILABLE",
            1,
            "Windows verification did not return a usable result.",
        ));
    };
    let file = File::open(local_exe(&path)?)?;
    ensure!(
        file.metadata()?.len() == before.len() && hash_exact(file, before.len())? == digest,
        "selected file changed during native verification"
    );
    let NativeResult {
        status,
        kind,
        certificate_sha256,
    } = result;
    if !matches!(
        status.as_str(),
        "Valid"
            | "UnknownError"
            | "NotSigned"
            | "HashMismatch"
            | "NotTrusted"
            | "NotSupportedFileFormat"
            | "Incompatible"
    ) {
        return Ok(report(
            "NATIVE_UNAVAILABLE",
            1,
            "Windows returned an unrecognized verification result.",
        ));
    }
    if kind == "Catalog" {
        return Ok(report(
            "CATALOG_NOT_IN_SCOPE",
            1,
            "Windows chose a catalog signature; it did not validate the embedded signature for this check.",
        ));
    }
    if status != "Valid" {
        return Ok(report(
            "NATIVE_NOT_VALID",
            2,
            format!("Current Windows verification reported {status}."),
        ));
    }
    if kind != "Authenticode" || !valid_digest(&certificate_sha256.to_ascii_lowercase()) {
        return Ok(report(
            "NATIVE_UNAVAILABLE",
            1,
            "Windows did not supply an embedded signer certificate fingerprint.",
        ));
    }
    if !certificate_sha256.eq_ignore_ascii_case(&expected) {
        return Ok(report(
            "PUBLISHER_MISMATCH",
            2,
            "The certificate selected by Windows does not match the trusted fingerprint.",
        ));
    }
    Ok(report(
        "WINDOWS_VALID_PINNED",
        0,
        "Current Windows policy returned Valid for the embedded signature and expected certificate. This is not release authorization or a guarantee on another machine.",
    ))
}

pub(crate) fn run(args: Args) -> i32 {
    let out = verify(&args, cfg!(windows), native_windows_result)
        .unwrap_or_else(|e| report("STRUCTURE_OR_PATH_BLOCKED", 2, e.to_string()));
    println!("{}: {}", out.state, out.detail);
    out.code
}

#[cfg(test)]
mod tests;
