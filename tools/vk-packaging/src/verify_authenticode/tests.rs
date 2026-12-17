//! Inert PE/CMS envelopes only. These are not signed programs, and the native
//! verifier, publisher infrastructure and trust store are never contacted.
use super::*;
use std::io::Cursor;

fn tlv(tag: u8, data: &[u8]) -> Vec<u8> {
    [&[tag, data.len() as u8][..], data].concat()
}

fn record(oid: &[u8]) -> Vec<u8> {
    let body = tlv(
        0x30,
        &[tlv(6, oid), tlv(0xa0, &tlv(0x30, &tlv(2, &[1])))].concat(),
    );
    let mut data = ((8 + body.len()) as u32).to_le_bytes().to_vec();
    data.extend([0, 2, 2, 0]);
    data.extend(body);
    data.resize(data.len().next_multiple_of(8), 0);
    data
}

fn synthetic(records: &[u8], pe32: bool) -> Vec<u8> {
    let mut data = vec![0; 512];
    data[..2].copy_from_slice(b"MZ");
    data[60] = 64;
    data[64..68].copy_from_slice(b"PE\0\0");
    let (machine, len, magic, offset): (u16, u16, u16, usize) = if pe32 {
        (0x14c, 224, 0x10b, 96)
    } else {
        (0x8664, 240, 0x20b, 112)
    };
    data[68..70].copy_from_slice(&machine.to_le_bytes());
    data[70] = 1;
    data[84..86].copy_from_slice(&len.to_le_bytes());
    data[88..90].copy_from_slice(&magic.to_le_bytes());
    data[88 + offset - 4] = 16;
    if !records.is_empty() {
        let start = 88 + offset + 32;
        data[start..start + 4].copy_from_slice(&512u32.to_le_bytes());
        data[start + 4..start + 8].copy_from_slice(&(records.len() as u32).to_le_bytes());
        data.extend(records);
    }
    data
}
fn pin() -> String {
    "b".repeat(64)
}
fn fixture() -> (tempfile::TempDir, Args) {
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("verified local.exe");
    std::fs::write(&exe, synthetic(&record(SIGNED_DATA), false)).unwrap();
    (
        dir,
        Args {
            exe,
            native_windows: true,
            allow_windows_trust_network: true,
            expected_cert_sha256: Some(pin()),
        },
    )
}
fn never(_path: &Path) -> Result<NativeResult> {
    panic!("must not invoke native verification")
}

#[test]
fn unsigned_overlay_is_not_a_signature() {
    let mut data = synthetic(&[], false);
    data.extend(b"PKCS#7 SignedData");
    assert_eq!(embedded_records(&mut Cursor::new(data)).unwrap(), 0);
}
#[test]
fn recognizes_both_optional_header_types_and_multiple_records() {
    for pe32 in [true, false] {
        for n in [1, 2] {
            let data = synthetic(&record(SIGNED_DATA).repeat(n), pe32);
            assert_eq!(embedded_records(&mut Cursor::new(data)).unwrap(), n as u32);
        }
    }
}
#[test]
fn truncated_or_non_signed_data_is_not_accepted() {
    let data = synthetic(&record(SIGNED_DATA), false);
    let mut other = SIGNED_DATA.to_vec();
    *other.last_mut().unwrap() = 1;
    for input in [
        &data[..data.len() - 2],
        &synthetic(&record(&other), false),
        &data[..128],
        b"MZ",
    ] {
        assert!(embedded_records(&mut Cursor::new(input)).is_err());
    }
}
#[test]
fn offline_never_conveys_trust() {
    let (_tmp, mut a) = fixture();
    a.native_windows = false;
    let r = verify(&a, true, never).unwrap();
    assert_eq!((r.state, r.code), ("EMBEDDED_NOT_VERIFIED", 1));
}
#[test]
fn unsigned_or_unsupported_never_invokes_native() {
    let (_tmp, a) = fixture();
    std::fs::write(&a.exe, synthetic(&[], false)).unwrap();
    assert_eq!(
        verify(&a, true, never).unwrap().state,
        "NO_EMBEDDED_SIGNATURE"
    );
    let mut invalid = synthetic(&record(SIGNED_DATA), false);
    invalid.pop();
    std::fs::write(&a.exe, invalid).unwrap();
    assert!(verify(&a, true, never).is_err());
}
#[test]
fn native_needs_pin_platform_and_explicit_consent() {
    let (_tmp, mut a) = fixture();
    assert_eq!(
        verify(&a, false, never).unwrap().state,
        "NATIVE_UNAVAILABLE"
    );
    a.allow_windows_trust_network = false;
    assert_eq!(
        verify(&a, true, never).unwrap().state,
        "NATIVE_CONSENT_REQUIRED"
    );
    a.expected_cert_sha256 = None;
    assert_eq!(
        verify(&a, true, never).unwrap().state,
        "EXPECTED_PUBLISHER_REQUIRED"
    );
}
#[test]
fn only_windows_valid_embedded_and_matching_publisher_can_pass() {
    let (_tmp, a) = fixture();
    for (status, kind, cert, state, code) in [
        (
            "Valid",
            "Authenticode",
            pin().to_uppercase(),
            "WINDOWS_VALID_PINNED",
            0,
        ),
        ("Valid", "Catalog", pin(), "CATALOG_NOT_IN_SCOPE", 1),
        ("NotTrusted", "Authenticode", pin(), "NATIVE_NOT_VALID", 2),
        ("HashMismatch", "Authenticode", pin(), "NATIVE_NOT_VALID", 2),
        (
            "Valid",
            "Authenticode",
            "a".repeat(64),
            "PUBLISHER_MISMATCH",
            2,
        ),
        ("Valid", "None", pin(), "NATIVE_UNAVAILABLE", 1),
        (
            "Valid",
            "Authenticode",
            String::new(),
            "NATIVE_UNAVAILABLE",
            1,
        ),
        (
            "Unsupported",
            "Authenticode",
            pin(),
            "NATIVE_UNAVAILABLE",
            1,
        ),
    ] {
        let got = verify(&a, true, |path| {
            assert_eq!(path, a.exe);
            Ok(NativeResult {
                status: status.into(),
                kind: kind.into(),
                certificate_sha256: cert,
            })
        })
        .unwrap();
        assert_eq!((got.state, got.code), (state, code));
    }
}
#[test]
fn native_error_is_not_trusted() {
    let (_tmp, a) = fixture();
    let got = verify(&a, true, |_| bail!("timeout")).unwrap();
    assert_eq!((got.state, got.code), ("NATIVE_UNAVAILABLE", 1));
}
#[test]
fn file_changed_while_checking_is_rejected() {
    let (_tmp, a) = fixture();
    let result = verify(&a, true, |path| {
        let mut data = std::fs::read(path)?;
        data[42] ^= 1;
        std::fs::write(path, data)?;
        Ok(NativeResult {
            status: "Valid".into(),
            kind: "Authenticode".into(),
            certificate_sha256: pin(),
        })
    });
    assert!(result.is_err());
}
