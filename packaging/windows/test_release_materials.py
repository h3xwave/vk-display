"""Exercise offline materials with fabricated bytes, never real Setup or key files."""
import argparse
import hashlib
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

import release_materials as rel


TAG = "v0.2.0"
SETUP, ZIP, NOTES = rel.names_for(TAG)


def listed(name, content):
    return f"{hashlib.sha256(content).hexdigest()}  {name}\n"


class ReleaseMaterialsTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name).resolve()
        self.contents = {
            SETUP: b"synthetic installer bytes -- not executable",
            ZIP: b"synthetic portable bytes -- not an archive",
            NOTES: b"# VK Display v0.2.0\r\n\r\nSynthetic note, not a release result.\r\n",
        }
        for name, content in self.contents.items():
            (self.root / name).write_bytes(content)
        self.write_manifest()

    def write_manifest(self):
        lines = "".join(listed(name, data) for name, data in self.contents.items())
        (self.root / rel.SUMS).write_bytes(lines.encode("ascii"))
        return lines

    def call(self, *args):
        tool = Path(__file__).with_name("release_materials.py")
        return subprocess.run(
            [sys.executable, "-B", str(tool), "--directory", str(self.root), *args],
            text=True, capture_output=True, timeout=10, encoding="utf-8",
        )

    def test_valid_materials_match_with_optional_sidecar_but_never_attest(self):
        (self.root / (ZIP + ".sha256")).write_bytes(listed(ZIP, self.contents[ZIP]).encode("ascii"))
        # Irrelevant claimed-attestation files do not become evidence.
        (self.root / "SIGNED.txt").write_bytes(b"fake signature claim")
        before = {p.name: (p.read_bytes(), p.stat().st_mtime_ns) for p in self.root.iterdir()}
        result = self.call("--version", "0.2.0")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(
            {p.name: (p.read_bytes(), p.stat().st_mtime_ns) for p in self.root.iterdir()}, before)
        opened = []
        original = rel.CandidateDirectory.read

        def observed(directory, name, limit, **kwargs):
            opened.append(name)
            return original(directory, name, limit, **kwargs)

        with patch.object(rel.CandidateDirectory, "read", observed):
            rel.check(self.root, TAG)
        self.assertCountEqual(opened, [rel.SUMS, NOTES, SETUP, ZIP, ZIP + ".sha256"])
        self.assertIn("hashes matched: 3; sidecars matched: 1", result.stdout)
        self.assertNotIn("Synthetic note", result.stdout)
        for kind in ("SIGNING", "CI", "NATIVE ACCEPTANCE"):
            self.assertIn(f"{kind}: UNVERIFIED", result.stdout)
        self.assertIn("No release approval", result.stdout)

    def test_cli_does_not_write_bytecode_to_its_script_directory(self):
        scripts = self.root / "tool"
        scripts.mkdir()
        for name in ("release_materials.py", "upgrade_preflight.py"):
            shutil.copyfile(Path(__file__).with_name(name), scripts / name)
        env = dict(os.environ)
        env.pop("PYTHONDONTWRITEBYTECODE", None)
        result = subprocess.run(
            [sys.executable, str(scripts / "release_materials.py"),
             "--directory", str(self.root), "--version", TAG],
            env=env, capture_output=True, timeout=10,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertCountEqual(
            [path.name for path in scripts.iterdir()], ["release_materials.py", "upgrade_preflight.py"])

    def test_preflight_without_sidecar_is_normal_but_missing_root_list_blocks(self):
        _, checked_sidecars = rel.check(self.root, TAG)
        self.assertEqual(checked_sidecars, 0)
        (self.root / rel.SUMS).rename(self.root / "SHA256SUMS.txt")
        (self.root / (ZIP + ".sha256")).write_bytes(listed(ZIP, self.contents[ZIP]).encode("ascii"))
        result = self.call("--version", TAG)
        self.assertEqual(result.returncode, 1)
        self.assertIn("SHA256SUMS", result.stderr)
        self.assertIn("UNVERIFIED", result.stdout)

    def test_rehash_detects_same_size_byte_change_and_wrong_sidecar(self):
        sidecar = self.root / (ZIP + ".sha256")
        sidecar.write_bytes(listed(SETUP, self.contents[SETUP]).encode("ascii"))
        with self.assertRaisesRegex(rel.MaterialError, "unexpected name"):
            rel.check(self.root, TAG)
        sidecar.write_bytes(listed(ZIP, b"wrong bytes").encode("ascii"))
        with self.assertRaisesRegex(rel.MaterialError, "SHA-256 disagrees"):
            rel.check(self.root, TAG)
        sidecar.unlink()
        (self.root / SETUP).write_bytes(b"x" * len(self.contents[SETUP]))
        with self.assertRaisesRegex(rel.MaterialError, "SHA-256 does not match"):
            rel.check(self.root, TAG)

    def test_bad_manifest_shape_does_not_read_an_extra_file(self):
        original = self.write_manifest()
        signed_claim = "must-not-be-read.key"
        (self.root / signed_claim).write_bytes(b"synthetic, not a private key")
        for bad in (
            original + listed(ZIP, self.contents[ZIP]),
            original + listed(signed_claim, b"irrelevant"),
            original + "not a checksum\n",
            listed(SETUP, self.contents[SETUP]),
        ):
            with self.subTest(entries=bad.count("\n")):
                (self.root / rel.SUMS).write_bytes(bad.encode("ascii"))
                with self.assertRaises(rel.MaterialError):
                    rel.check(self.root, TAG)
        result = self.call("--version", TAG)
        self.assertNotIn("must-not-be-read", result.stdout + result.stderr)
        self.assertEqual(result.returncode, 1)

    def test_notes_wrong_version_or_missing_body_remain_invalid_even_with_matched_hash(self):
        for content in (b"# VK Display v0.1.9\nValid body\n", b"# VK Display v0.2.0\n"):
            with self.subTest(content=content):
                self.contents[NOTES] = content
                (self.root / NOTES).write_bytes(content)
                self.write_manifest()
                with self.assertRaisesRegex(rel.MaterialError, "notes body"):
                    rel.check(self.root, TAG)

    def test_names_are_exact_case_and_bound_to_explicit_version(self):
        upper = self.root / SETUP.upper()
        (self.root / SETUP).rename(upper)
        with self.assertRaisesRegex(rel.MaterialError, "filename spelling"):
            rel.check(self.root, TAG)
        self.assertEqual(self.call("--version", "v0.3.0").returncode, 1)
        self.assertEqual(self.call("--version", "latest").returncode, 2)
        self.assertEqual(rel.version_tag("0.2.0-rc.1+test"), "v0.2.0-rc.1+test")
        for malformed in ("v00.1.0", "0.2.0-rc.01", "0.2", "0.2.0-v..2"):
            with self.assertRaises(argparse.ArgumentTypeError):
                rel.version_tag(malformed)

    def test_bounded_read_and_changed_candidate_are_rejected(self):
        (self.root / (ZIP + ".sha256")).write_bytes(b"x" * (rel.MAX_SUMS + 1))
        with self.assertRaisesRegex(rel.MaterialError, "exceeds"):
            rel.check(self.root, TAG)
        directory = rel.CandidateDirectory(self.root)
        directory.read(SETUP, rel.MAX_ARCHIVE, digest_only=True)
        (self.root / SETUP).write_bytes(b"a different local candidate")
        with self.assertRaisesRegex(rel.PathError, "changed"):
            directory.ensure_stable()

    def test_does_not_follow_linked_candidate_file(self):
        (self.root / SETUP).rename(self.root / "saved-fixture.exe")
        try:
            (self.root / SETUP).symlink_to(self.root / "saved-fixture.exe")
        except (OSError, NotImplementedError):
            self.skipTest("links not available")
        self.assertEqual(self.call("--version", TAG).returncode, 2)


if __name__ == "__main__":
    unittest.main()
