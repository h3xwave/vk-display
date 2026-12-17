"""Bounded non-executable PE/CMS fixtures; no native signer or trust store touched."""
import io
from pathlib import Path
import struct
import tempfile
import unittest
from unittest.mock import Mock, patch

import verify_authenticode as auth


PIN = "b" * 64


def tlv(tag, data):
    return bytes((tag, len(data))) + data


def record(oid=auth.PKCS7_SIGNED_DATA):
    # Only a labelled envelope with a trivial nonempty body. Never a signature.
    cms = tlv(0x30, tlv(0x06, oid) + tlv(0xa0, tlv(0x30, tlv(2, b"\x01"))))
    data = struct.pack("<IHH", 8 + len(cms), 0x0200, 2) + cms
    return data + bytes((-len(data)) % 8)


def synthetic(external_record=b"", *, pe32=False, unsigned_tail=b""):
    data = bytearray(512)
    data[:2] = b"MZ"
    struct.pack_into("<I", data, 60, 64)
    data[64:68] = b"PE\0\0"
    struct.pack_into("<HH", data, 68, 0x14c if pe32 else 0x8664, 1)
    size, opt = (224, 96) if pe32 else (240, 112)
    struct.pack_into("<H", data, 84, size)
    struct.pack_into("<H", data, 88, 0x10b if pe32 else 0x20b)
    struct.pack_into("<I", data, 88 + opt - 4, 16)
    if external_record:
        struct.pack_into("<II", data, 88 + opt + 32, len(data), len(external_record))
    return data + external_record + unsigned_tail


class StructureTests(unittest.TestCase):
    def test_no_embedded_signature_ignores_unrelated_text(self):
        self.assertEqual(auth.embedded_records(io.BytesIO(synthetic(unsigned_tail=b"PKCS#7 SignedData"))), 0)

    def test_standard_file_offset_and_both_pe_types_can_find_the_record(self):
        for pe32 in (True, False):
            with self.subTest(pe32=pe32):
                self.assertEqual(auth.embedded_records(io.BytesIO(synthetic(record(), pe32=pe32))), 1)
        self.assertEqual(auth.embedded_records(io.BytesIO(synthetic(record() + record()))), 2)

    def test_truncated_table_or_non_signed_data_container_does_not_count(self):
        for data in (synthetic(record())[:-2], synthetic(record(oid=bytes.fromhex("2a864886f70d010701"))),
                     b"MZ", synthetic(record())[:128]):
            with self.subTest(length=len(data)), self.assertRaises(ValueError):
                auth.embedded_records(io.BytesIO(data))


class VerificationTests(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.target = Path(folder.name) / "verified local.exe"
        self.target.write_bytes(synthetic(record()))

    def test_default_does_not_call_windows_and_does_not_signal_trust(self):
        native = Mock()
        got = auth.verify(self.target, native_verifier=native)
        self.assertEqual(got.state, "EMBEDDED_NOT_VERIFIED")
        self.assertNotEqual(got.exit_code, 0)
        native.assert_not_called()

    def test_unsupported_or_unsigned_files_never_start_the_native_verifier(self):
        native = Mock()
        with patch.object(auth, "local_exe", return_value=self.target):
            self.target.write_bytes(synthetic())
            self.assertEqual(auth.verify(self.target, native=True, expected=PIN, windows=True,
                                         allow_trust_network=True, native_verifier=native).state,
                             "NO_EMBEDDED_SIGNATURE")
            self.target.write_bytes(synthetic(record())[:-1])
            self.assertEqual(auth.verify(self.target, native=True, expected=PIN, windows=True,
                                         allow_trust_network=True, native_verifier=native).state,
                             "STRUCTURE_OR_PATH_BLOCKED")
        native.assert_not_called()

    def test_missing_publisher_missing_platform_and_missing_consent_do_not_start_verifier(self):
        native = Mock()
        self.assertEqual(auth.verify(self.target, native=True, expected=PIN, windows=False,
                                     allow_trust_network=True, native_verifier=native).state, "NATIVE_UNAVAILABLE")
        with patch.object(auth, "local_exe", return_value=self.target):
            self.assertEqual(auth.verify(self.target, native=True, windows=True,
                                         allow_trust_network=True, native_verifier=native).state, "EXPECTED_PUBLISHER_REQUIRED")
            self.assertEqual(auth.verify(self.target, native=True, expected=PIN, windows=True,
                                         native_verifier=native).state, "NATIVE_CONSENT_REQUIRED")
        native.assert_not_called()

    def test_only_an_explicit_valid_native_embedded_result_and_matching_pin_can_pass(self):
        rows = (
            ("Valid", "Authenticode", PIN.upper(), "WINDOWS_VALID_PINNED", 0),
            ("Valid", "Catalog", PIN, "CATALOG_NOT_IN_SCOPE", 1),
            ("NotTrusted", "Authenticode", PIN, "NATIVE_NOT_VALID", 2),
            ("HashMismatch", "Authenticode", PIN, "NATIVE_NOT_VALID", 2),
            ("Valid", "Authenticode", "a" * 64, "PUBLISHER_MISMATCH", 2),
            ("Valid", "None", PIN, "NATIVE_UNAVAILABLE", 1),
            ("Valid", "Authenticode", "", "NATIVE_UNAVAILABLE", 1),
            ("Unsupported", "Authenticode", PIN, "NATIVE_UNAVAILABLE", 1),
        )
        with patch.object(auth, "local_exe", return_value=self.target):
            for status, kind, cert, expected_state, exit_code in rows:
                with self.subTest(status=status, kind=kind, cert=cert):
                    native = Mock(return_value=dict(status=status, kind=kind, certificate_sha256=cert))
                    result = auth.verify(self.target, native=True, expected=PIN, windows=True,
                                         allow_trust_network=True, native_verifier=native)
                    self.assertEqual((result.state, result.exit_code), (expected_state, exit_code))
                    native.assert_called_once_with(self.target)

    def test_native_error_is_unavailable_not_trusted(self):
        native = Mock(side_effect=TimeoutError())
        with patch.object(auth, "local_exe", return_value=self.target):
            got = auth.verify(self.target, native=True, expected=PIN, windows=True,
                              allow_trust_network=True, native_verifier=native)
        self.assertEqual(got.state, "NATIVE_UNAVAILABLE")
        self.assertNotEqual(got.exit_code, 0)


if __name__ == "__main__":
    unittest.main()
