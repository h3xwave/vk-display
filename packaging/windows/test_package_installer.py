"""Synthetic trusted-artifact fixtures for REL-2b packaging (no Windows install)."""
import hashlib
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch
import warnings
import zipfile

import package_installer as installer


REVISION = "c" * 64
VERSION = "0.1.1"


class InstallerPayloadTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.portable = self.root / f"vk-display-v{VERSION}-windows-x64-portable.zip"
        self.stage = self.root / "stage"
        self.payload = {
            "BUILD.txt": (f"VK Display {VERSION} | Windows x64 portable\n"
                          f"Source commit: {REVISION}\n"
                          "Target: x86_64-pc-windows-msvc\n").encode(),
            "LICENSE": b"fixture license\n",
            "QUICKSTART.md": b"portable-only instructions\n",
            "portable.flag": b"",
            "vk-daemon.exe": b"fixture daemon: not executable",
            "vk-studio.exe": b"fixture studio: not executable",
            "build-info/vk-daemon.exe-imports.txt": b"kernel32.dll\n",
            "build-info/vk-studio.exe-imports.txt": b"kernel32.dll\n",
            "source/vk-display-source.zip": b"fixture source",
            "third-party/DEPENDENCIES.txt": b"fixture dependency notices\n",
        }

    def create_portable(self, change_manifest=lambda text: text, repeat=None):
        expected = "".join(f"{hashlib.sha256(data).hexdigest()}  {name}\n"
                           for name, data in self.payload.items())
        with zipfile.ZipFile(self.portable, "w") as archive:
            files = {**self.payload, "SHA256SUMS.txt": change_manifest(expected).encode()}
            for name, data in files.items():
                entry = zipfile.ZipInfo(name)
                entry.external_attr = 0o100644 << 16
                archive.writestr(entry, data)
            if repeat:
                with warnings.catch_warnings():
                    warnings.simplefilter("ignore", UserWarning)
                    archive.writestr(repeat, b"duplicate fixture")
        self.sidecar = self.portable.with_suffix(".zip.sha256")
        self.sidecar.write_bytes(
            f"{hashlib.sha256(self.portable.read_bytes()).hexdigest()}  {self.portable.name}\n".encode()
        )

    def stage_payload(self, revision=REVISION):
        with patch.object(installer, "check_pe", return_value=(b"", ["kernel32.dll"])):
            return installer.stage_payload(self.portable, revision, self.stage)

    def test_preserves_provenance_and_keeps_portable_and_config_files_out(self):
        self.create_portable()
        self.assertEqual(self.stage_payload(), VERSION)
        self.assertEqual({p.name for p in self.stage.iterdir()},
                         {*installer.EXES, "LICENSE", installer.NOTICES, installer.NOTES})
        for exe in installer.EXES:
            self.assertEqual((self.stage / exe).read_bytes(), self.payload[exe])
        with zipfile.ZipFile(self.stage / installer.NOTICES) as notices:
            self.assertIsNone(notices.testzip())
            self.assertEqual(set(notices.namelist()), {
                name for name in self.payload
                if name == "BUILD.txt" or name.partition("/")[0] in installer.MATERIAL_ROOTS
            })
            for name in notices.namelist():
                self.assertEqual(notices.read(name), self.payload[name])
        self.assertIn(r"%APPDATA%\vk-display\config.toml", (self.stage / installer.NOTES).read_text())

    def test_outer_checksum_binds_the_portable_filename_and_bytes(self):
        for change in (lambda value: b"0" * 64 + value[64:],
                       lambda value: value.replace(b"portable.zip", b"other.zip")):
            with self.subTest(change=change):
                self.create_portable()
                self.sidecar.write_bytes(change(self.sidecar.read_bytes()))
                with self.assertRaisesRegex(ValueError, "SHA-256 or sidecar"):
                    self.stage_payload()
                self.assertFalse(self.stage.exists())

    def test_script_not_content_in_zip_controls_installed_files(self):
        for name in ("config.toml", "source/../config.toml", "source/COM1.txt",
                     "source/file.txt.", "source/vk-display-source.ZIP"):
            with self.subTest(name=name):
                self.payload[name] = b"synthetic out-of-scope entry"
                self.create_portable()
                with self.assertRaises(ValueError):
                    self.stage_payload()
                self.assertFalse(self.stage.exists())
                del self.payload[name]

    def test_duplicate_missing_and_inconsistent_file_lists_are_rejected(self):
        self.create_portable(repeat="vk-studio.exe")
        with self.assertRaisesRegex(ValueError, "duplicated"):
            self.stage_payload()
        self.create_portable(change_manifest=lambda text: text + text.splitlines()[0] + "\n")
        with self.assertRaisesRegex(ValueError, "manifest row"):
            self.stage_payload()
        self.create_portable(change_manifest=lambda text: text.split("\n", 1)[1])
        with self.assertRaisesRegex(ValueError, "exact payload"):
            self.stage_payload()
        del self.payload["source/vk-display-source.zip"]
        self.create_portable()
        with self.assertRaisesRegex(ValueError, "incomplete"):
            self.stage_payload()

    def test_inner_hash_and_import_list_are_verified(self):
        self.create_portable(change_manifest=lambda text: "0" * 64 + text[64:])
        with self.assertRaisesRegex(ValueError, "member SHA-256"):
            self.stage_payload()
        self.stage = self.root / "second-stage"
        self.payload["build-info/vk-daemon.exe-imports.txt"] = b"other.dll\n"
        self.create_portable()
        with self.assertRaisesRegex(ValueError, "import manifest"):
            self.stage_payload()

    def test_revision_and_windows_target_must_match(self):
        self.create_portable()
        with self.assertRaisesRegex(ValueError, "build metadata"):
            self.stage_payload("e" * 64)
        self.payload["BUILD.txt"] = self.payload["BUILD.txt"].replace(
            b"x86_64-pc-windows-msvc", b"x86_64-unknown-linux-gnu"
        )
        self.create_portable()
        with self.assertRaisesRegex(ValueError, "Windows x64"):
            self.stage_payload()

    def test_ownership_include_uses_the_five_staged_file_digests_only(self):
        self.create_portable()
        self.stage_payload()
        payload = self.root / "payload"
        self.stage.rename(payload)
        (payload / "personal.txt").write_bytes(b"not owned")
        installer.write_ownership_include(self.root)
        before = (self.root / "owned-build.nsh").read_text()
        self.assertEqual(len(before.splitlines()), 7)
        self.assertIn(f"!define OWNED_MAX_FILE_BYTES {installer.MAX_OWNED_FILE}", before)
        self.assertNotIn("personal.txt", before)
        exe = payload / "vk-studio.exe"
        old_hash = hashlib.sha256(exe.read_bytes()).hexdigest()
        self.assertIn(f'!define OWNED_STUDIO "{old_hash}"', before)
        original = exe.read_bytes()
        exe.write_bytes(bytes([original[0] ^ 1]) + original[1:])
        installer.write_ownership_include(self.root)
        after = (self.root / "owned-build.nsh").read_text()
        changed = [(a, b) for a, b in zip(before.splitlines(), after.splitlines()) if a != b]
        self.assertEqual([a.split()[1] for a, _ in changed], ["OWNED_STUDIO", "OWNED_FOOTPRINT"])

    def test_owned_hash_bound_is_shared_with_the_uninstaller(self):
        self.create_portable()
        self.stage_payload()
        payload = self.root / "payload"
        self.stage.rename(payload)
        with patch.object(installer, "MAX_OWNED_FILE", 1):
            with self.assertRaisesRegex(ValueError, "ownership limit"):
                installer.write_ownership_include(self.root)
        self.assertFalse((self.root / "owned-build.nsh").exists())
        (payload / "LICENSE").write_bytes(b"")
        with self.assertRaisesRegex(ValueError, "empty or exceeds"):
            installer.write_ownership_include(self.root)

    def test_build_output_publication_never_replaces_existing_artifacts(self):
        setup = self.root / "built.exe"
        setup.write_bytes(b"local fixture")
        output = self.root / "output"
        installer.publish(setup, output, VERSION)
        target, = output.glob("*.exe")
        record = target.with_suffix(".exe.sha256")
        saved = record.read_bytes()
        setup.write_bytes(b"later bytes")
        with self.assertRaises(FileExistsError):
            installer.publish(setup, output, VERSION)
        self.assertEqual(target.read_bytes(), b"local fixture")
        self.assertEqual(saved, record.read_bytes())


if __name__ == "__main__":
    unittest.main()
