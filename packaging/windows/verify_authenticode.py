#!/usr/bin/env python3
"""Inspect local Windows EXE signing without running the target."""

import argparse
from dataclasses import dataclass
import hashlib
import json
import os
from pathlib import Path
import re
import stat
import struct
import subprocess
import sys

if __name__ == "__main__":
    sys.dont_write_bytecode = True

from system_powershell import AUTHENTICODE, run_system_powershell
from upgrade_preflight import Blocked, WindowsMetadata, directory_identity, regular_file_present, windows_path


MAX_EXECUTABLE = 512 * 1024 * 1024
MAX_CERTIFICATE_TABLE = 8 * 1024 * 1024
SHA256 = re.compile(r"[0-9a-fA-F]{64}")
PKCS7_SIGNED_DATA = bytes.fromhex("2a864886f70d010702")
WINDOWS_STATES = {"Valid", "UnknownError", "NotSigned", "HashMismatch",
                  "NotTrusted", "NotSupportedFileFormat", "Incompatible"}
NATIVE_COMMAND = r"""
$ErrorActionPreference = 'Stop'
$signature = Microsoft.PowerShell.Security\Get-AuthenticodeSignature -LiteralPath $env:VK_SIGN_CHECK_PATH
$digest = ''
if ($null -ne $signature.SignerCertificate) {
  $sha = [System.Security.Cryptography.SHA256]::Create()
  try {
    $digest = [BitConverter]::ToString($sha.ComputeHash($signature.SignerCertificate.GetRawCertData())).Replace('-','').ToLowerInvariant()
  } finally {
    $sha.Dispose()
  }
}
[pscustomobject]@{
  status = [string]$signature.Status
  kind = [string]$signature.SignatureType
  certificate_sha256 = $digest
} | Microsoft.PowerShell.Utility\ConvertTo-Json -Compress
"""


@dataclass(frozen=True)
class Inspection:
    state: str
    detail: str
    exit_code: int = 1


def bounded_der_field(data, at, end, tag):
    if at + 2 > end or data[at] != tag:
        raise ValueError("unexpected PKCS#7 envelope field")
    length = data[at + 1]
    at += 2
    if length & 0x80:
        width = length & 0x7F
        if not 1 <= width <= 4 or at + width > end or not data[at]:
            raise ValueError("unsupported PKCS#7 envelope length")
        length = int.from_bytes(data[at:at + width], "big")
        if length < 128:
            raise ValueError("noncanonical PKCS#7 envelope length")
        at += width
    if at + length > end:
        raise ValueError("PKCS#7 envelope exceeds its certificate record")
    return at, at + length


def supported_signed_data(data):
    """Check only the PKCS#7 ContentInfo envelope, not a digital signature."""
    content, end = bounded_der_field(data, 0, len(data), 0x30)
    if len(data) - end > 7 or any(data[end:]):
        raise ValueError("unexpected data after the PKCS#7 envelope")
    oid, next_at = bounded_der_field(data, content, end, 0x06)
    if data[oid:next_at] != PKCS7_SIGNED_DATA:
        raise ValueError("PE certificate record is not PKCS#7 SignedData")
    enclosed, after = bounded_der_field(data, next_at, end, 0xA0)
    signed, signed_end = bounded_der_field(data, enclosed, after, 0x30)
    if after != end or signed_end != after or signed == signed_end:
        raise ValueError("invalid PKCS#7 SignedData envelope")


def embedded_records(stream):
    """Read the Security Directory, whose address is a file offset, not an RVA."""
    size = stream.seek(0, os.SEEK_END)
    if not 64 <= size <= MAX_EXECUTABLE:
        raise ValueError("file size is outside the supported PE range")

    def take(at, length):
        if at < 0 or length < 0 or at + length > size:
            raise ValueError("PE data is out of bounds")
        stream.seek(at)
        data = stream.read(length)
        if len(data) != length:
            raise ValueError("file changed during PE inspection")
        return data

    header = take(0, 64)
    pe, = struct.unpack_from("<I", header, 60)
    if header[:2] != b"MZ" or not 64 <= pe <= 1024 * 1024:
        raise ValueError("not a supported Windows EXE")
    coff = take(pe, 24)
    if coff[:4] != b"PE\0\0":
        raise ValueError("missing Windows PE header")
    sections, = struct.unpack_from("<H", coff, 6)
    opt_len, = struct.unpack_from("<H", coff, 20)
    if not (1 <= sections <= 96 and 2 <= opt_len <= 1024):
        raise ValueError("unsupported PE header or section count")
    optional = take(pe + 24, opt_len)
    magic, = struct.unpack_from("<H", optional)
    directory = {0x10B: 96, 0x20B: 112}.get(magic)
    if directory is None or opt_len < directory:
        raise ValueError("unsupported PE optional header")
    total, = struct.unpack_from("<I", optional, directory - 4)
    if total <= 4:
        return 0
    if opt_len < directory + 40:
        raise ValueError("truncated PE certificate data-directory entry")
    cert_at, cert_size = struct.unpack_from("<II", optional, directory + 32)
    if not cert_at and not cert_size:
        return 0

    section_at = pe + 24 + opt_len
    section_table = take(section_at, 40 * sections)
    header_end = section_at + len(section_table)
    if (cert_at % 8 or cert_size % 8 or cert_at < header_end
            or not 8 <= cert_size <= MAX_CERTIFICATE_TABLE):
        raise ValueError("misaligned or unsupported PE certificate table")
    for at in range(0, len(section_table), 40):
        raw_size, raw_at = struct.unpack_from("<II", section_table, at + 16)
        if raw_size and (raw_at < header_end or raw_at + raw_size > cert_at):
            raise ValueError("PE certificate table overlaps section data")
    if cert_at + cert_size > size:
        raise ValueError("PE certificate table is out of bounds")
    cursor, end = cert_at, cert_at + cert_size
    matched = records = 0
    while cursor < end:
        records += 1
        if records > 64 or cursor + 8 > end:
            raise ValueError("unsupported PE certificate entry count")
        length, revision, kind = struct.unpack("<IHH", take(cursor, 8))
        padded = (length + 7) & ~7
        if length <= 8 or cursor + padded > end or any(take(cursor + length, padded - length)):
            raise ValueError("invalid PE certificate entry length or padding")
        if revision in (0x0100, 0x0200) and kind == 2:
            supported_signed_data(take(cursor + 8, length - 8))
            matched += 1
        cursor += padded
    return matched


def local_exe(value, windows):
    target = value.absolute()
    if target.suffix.casefold() != ".exe":
        raise ValueError("select one Windows .exe file, not a ZIP, DLL, script, or certificate")
    if windows:
        logical = windows_path(str(target), "Selected EXE")
        fs = WindowsMetadata()
        _, present = directory_identity(fs, logical.parent, fs.volume(logical.drive))
        if not present or not regular_file_present(fs, logical):
            raise ValueError("selected EXE is not an ordinary local file")
    else:
        for parent in reversed(target.parents):
            if not stat.S_ISDIR(parent.lstat().st_mode):
                raise ValueError("selected path has a symbolic or non-directory parent")
    if not stat.S_ISREG(target.lstat().st_mode):
        raise ValueError("selected EXE is not an ordinary file")
    return target


def native_windows_result(path):
    # Invoke the Windows-supplied read-only verifier, never the target file.
    data = json.loads(run_system_powershell(NATIVE_COMMAND, AUTHENTICODE, selection=path, timeout=30))
    if not isinstance(data, dict) or not all(isinstance(data.get(k), str)
                                            for k in ("status", "kind", "certificate_sha256")):
        raise ValueError("native verifier did not return a supported result")
    return data


def hash_exact(stream, size):
    stream.seek(0)
    hasher = hashlib.sha256()
    remaining = size
    while remaining:
        data = stream.read(min(remaining, 1024 * 1024))
        if not data:
            raise ValueError("selected file became shorter during verification")
        hasher.update(data)
        remaining -= len(data)
    if stream.read(1):
        raise ValueError("selected file became longer during verification")
    return hasher.hexdigest()


def verify(path, *, native=False, expected=None, windows=False, allow_trust_network=False,
           native_verifier=native_windows_result):
    try:
        target = local_exe(path, windows)
        with target.open("rb") as stream:
            before = os.fstat(stream.fileno())
            count = embedded_records(stream)
            after = os.fstat(stream.fileno())
            if (before.st_size, before.st_mtime_ns) != (after.st_size, after.st_mtime_ns):
                raise ValueError("selected file changed during inspection")
            if not count:
                return Inspection("NO_EMBEDDED_SIGNATURE", "No supported embedded PKCS#7 record. Catalog signatures were not checked.")
            if not native:
                return Inspection("EMBEDDED_NOT_VERIFIED", f"{count} embedded record(s); Windows trust was not requested.")
            if expected is None or not SHA256.fullmatch(expected):
                return Inspection("EXPECTED_PUBLISHER_REQUIRED", "Supply the publisher's independently trusted certificate DER SHA-256.")
            if not windows:
                return Inspection("NATIVE_UNAVAILABLE", "An embedded record exists, but native Windows trust is unavailable here.")
            if not allow_trust_network:
                return Inspection("NATIVE_CONSENT_REQUIRED",
                                  "Windows certificate trust may use the network; explicitly acknowledge that before invoking it.")
            digest = hash_exact(stream, before.st_size)
        try:
            result = native_verifier(target)
        except (OSError, ValueError, subprocess.SubprocessError):
            return Inspection("NATIVE_UNAVAILABLE", "Windows verification did not return a usable result.")
        with target.open("rb") as stream:
            if os.fstat(stream.fileno()).st_size != before.st_size or hash_exact(stream, before.st_size) != digest:
                raise ValueError("selected file changed during native verification")
        status, kind, certificate = (result[k] for k in ("status", "kind", "certificate_sha256"))
        if status not in WINDOWS_STATES:
            return Inspection("NATIVE_UNAVAILABLE", "Windows returned an unrecognized verification result.")
        if kind == "Catalog":
            return Inspection("CATALOG_NOT_IN_SCOPE", "Windows chose a catalog signature; it did not validate the embedded signature for this check.")
        if status != "Valid":
            return Inspection("NATIVE_NOT_VALID", f"Current Windows verification reported {status}.", 2)
        if kind != "Authenticode" or not SHA256.fullmatch(certificate):
            return Inspection("NATIVE_UNAVAILABLE", "Windows did not supply an embedded signer certificate fingerprint.")
        if certificate.casefold() != expected.casefold():
            return Inspection("PUBLISHER_MISMATCH", "The certificate selected by Windows does not match the trusted fingerprint.", 2)
        return Inspection("WINDOWS_VALID_PINNED",
                          "Current Windows policy returned Valid for the embedded signature and expected certificate. "
                          "This is not release authorization or a guarantee on another machine.", 0)
    except (Blocked, OSError, ValueError) as error:
        return Inspection("STRUCTURE_OR_PATH_BLOCKED", str(error), 2)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("exe", type=Path, help="explicit trusted local Windows executable")
    parser.add_argument("--native-windows", action="store_true",
                        help="ask Windows to verify; system certificate trust may make network requests")
    parser.add_argument("--allow-windows-trust-network", action="store_true",
                        help="explicitly acknowledge that the optional Windows verifier may make network requests")
    parser.add_argument("--expected-cert-sha256", help="trusted publisher certificate DER SHA-256, not file SHA-256")
    args = parser.parse_args()
    result = verify(args.exe, native=args.native_windows, expected=args.expected_cert_sha256,
                    windows=os.name == "nt", allow_trust_network=args.allow_windows_trust_network)
    print(f"{result.state}: {result.detail}")
    return result.exit_code


if __name__ == "__main__":
    raise SystemExit(main())
