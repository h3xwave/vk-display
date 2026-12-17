"""Exercise the portable ZIP verifier without building Windows executables."""
from io import BytesIO
import unittest
from unittest.mock import patch
import zipfile

from package_portable import verify_zip


def make_zip(files, compression=zipfile.ZIP_DEFLATED):
    buf = BytesIO()
    with zipfile.ZipFile(buf, "w", compression) as archive:
        for name, data in files.items():
            archive.writestr(name, data)
    return buf


class PortableZipTests(unittest.TestCase):
    def test_each_member_streamed_once_including_empty_flag(self):
        files = {"portable.flag": b"", "source/vk-display-source.zip": b"chunk" * 250000}
        archive = make_zip(files)
        with patch.object(zipfile.ZipFile, "open", autospec=True,
                          side_effect=zipfile.ZipFile.open) as opened:
            verify_zip(archive, files)
        self.assertEqual(opened.call_count, len(files))

    def test_listing_must_match_including_order(self):
        files = {"a": b"", "b": b""}
        for actual in ({"a": b""}, {**files, "c": b""}, {"b": b"", "a": b""}):
            with self.subTest(actual=actual), self.assertRaisesRegex(ValueError, "listing"):
                verify_zip(make_zip(actual), files)

    def test_valid_crc_does_not_replace_source_comparison(self):
        with self.assertRaisesRegex(ValueError, "portable ZIP changed LICENSE"):
            verify_zip(make_zip({"LICENSE": b"changed"}), {"LICENSE": b"original"})

    def test_crc_failure_still_takes_priority_over_content_mismatch(self):
        archive = make_zip({"a": b"first", "b": b"second"}, zipfile.ZIP_STORED)
        damaged = BytesIO(archive.getvalue().replace(b"second", b"edited"))
        with self.assertRaisesRegex(ValueError, "listing or CRC check failed"):
            verify_zip(damaged, {"a": b"other", "b": b"edited"})
