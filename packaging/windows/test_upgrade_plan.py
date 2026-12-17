"""Normal read-only upgrade plan and portable fixture tests; never run Setup."""

from dataclasses import replace
import hashlib
from pathlib import PureWindowsPath
import unittest
from unittest.mock import patch

import test_package_installer
import test_upgrade_preflight
import upgrade_plan as upgrade
from package_installer import EXES, NOTES, ownership_footprint


OLD_REV = "a" * 64
NEW_REV = "b" * 64
NEW_SHA = "f" * 64
LOCAL = PureWindowsPath("C:/Users/Maya/AppData/Local")
APPDATA = PureWindowsPath("C:/Users/Maya/AppData/Roaming")
TARGET = LOCAL / "Programs/VK Display"
BACKUP = TARGET.parent / "VK Display Backup Test"
ZIP = PureWindowsPath("C:/Packages/vk-display-v0.2.0-windows-x64-portable.zip")


class PlanFixture(test_upgrade_preflight.MetadataFixture):
    def __init__(self):
        super().__init__()
        self.add(TARGET)
        self.add(APPDATA / "vk-display")
        self.add(APPDATA / "vk-display/config.toml", "file")
        self.add(TARGET / "notes by user.txt", "file")
        self.add(ZIP, "file")
        self.add(ZIP.with_suffix(".zip.sha256"), "file")
        self.owned = {}
        self.space = 200 * 1024 * 1024
        for name in upgrade.BACKUP_NAMES:
            self.add(TARGET / name, "file")
            data = (f"VK Display 0.1.1 | unsigned Windows x64 per-user first install\r\n"
                    f"Source commit: {OLD_REV}\r\nPortable source SHA-256: {'e'*64}\r\n").encode() if name == NOTES else name.encode()
            self.owned[name] = upgrade.FileProof(hashlib.sha256(data).hexdigest(), len(data),
                                                 data if name == NOTES else b"")
        self.reg = upgrade.Registration(str(TARGET), "0.1.1",
                                        ownership_footprint({name: self.owned[name].digest for name in upgrade.PAYLOAD_NAMES}),
                                        self.owned[upgrade.UNINSTALLER].digest, f'"{TARGET / upgrade.UNINSTALLER}"')

    def registration(self):
        self.calls.append(("read registration", None))
        return self.reg

    def read_owned(self, path, *, notes=False):
        self.calls.append(("read file", path))
        assert path.parent == TARGET and path.name in self.owned and notes == (path.name == NOTES)
        return self.owned[path.name]

    def free_bytes(self, path):
        self.calls.append(("free space", path))
        return self.space


class UpgradePlanTests(unittest.TestCase):
    def setUp(self):
        self.fs = PlanFixture()
        self.seen_archives = []

    def scan(self, *, target=TARGET, backup=BACKUP, artifact=ZIP,
             appdata=APPDATA, candidate_version="0.2.0", candidate_revision=NEW_REV):
        def candidate_reader(path, revision, expected_digest):
            self.seen_archives.append((path, revision, expected_digest))
            return upgrade.Candidate(candidate_version, candidate_revision, expected_digest, 1024,
                                     {EXES[0]: self.fs.owned[EXES[0]].digest,
                                      EXES[1]: "0" * 64, "LICENSE": "1" * 64})

        return upgrade.plan_upgrade(str(target), str(backup), str(artifact), NEW_REV, NEW_SHA,
                                    str(LOCAL), str(appdata), self.fs, candidate_reader)

    def test_plan_read_set_only_owned_files_and_preserves_config_and_unknown_data(self):
        snapshot = self.fs.paths.copy()
        result = self.scan()
        self.assertEqual(self.fs.paths, snapshot)
        self.assertEqual(result.backup, BACKUP)
        self.assertEqual(result.config, APPDATA / "vk-display/config.toml")
        self.assertEqual(tuple(result.old_files), upgrade.BACKUP_NAMES)
        self.assertEqual([p.name for activity, p in self.fs.calls if activity == "read file"],
                         list(upgrade.BACKUP_NAMES))
        self.assertEqual(len(self.seen_archives), 1)
        self.assertIn("PLAN ONLY", result.describe())
        self.assertIn("contents were not read", result.describe())
        self.assertIn(f"{EXES[0]}  unchanged", result.describe())
        self.assertIn(f"{EXES[1]}  changed", result.describe())
        self.assertNotIn("notes by user.txt", result.describe())

    def test_old_or_wrong_registration_is_blocked_before_file_reads(self):
        reg = self.fs.reg
        for altered in (replace(reg, footprint=""), replace(reg, uninstaller_digest=""),
                        replace(reg, location=str(TARGET.with_name("VK Display Other"))),
                        replace(reg, uninstall_string=reg.uninstall_string + " /unexpected")):
            with self.subTest(altered=altered):
                self.fs.reg = altered
                with self.assertRaisesRegex(upgrade.Blocked, "REL-3a ownership|does not match"):
                    self.scan()
        self.assertFalse(any(activity == "read file" for activity, _ in self.fs.calls))
        self.assertFalse(self.seen_archives)

    def test_owned_file_hash_missing_file_and_portable_markers_block(self):
        name = EXES[0]
        initial = self.fs.owned[name]
        self.fs.owned[name] = replace(initial, digest="1" * 64)
        with self.assertRaisesRegex(upgrade.Blocked, "ownership footprint"):
            self.scan()
        self.fs.owned[name] = initial
        del self.fs.paths[TARGET / name]
        with self.assertRaisesRegex(upgrade.Blocked, "owned file is missing"):
            self.scan()
        self.fs.add(TARGET / name, "file")
        for filename in ("portable.flag", "config.toml"):
            with self.subTest(filename=filename):
                self.fs.add(TARGET / filename, "file")
                with self.assertRaisesRegex(upgrade.Blocked, "beside the executables"):
                    self.scan()
                del self.fs.paths[TARGET / filename]
        self.assertFalse(self.seen_archives)

    def test_existing_backup_remote_location_and_insufficient_space_are_not_approved(self):
        self.fs.add(BACKUP)
        with self.assertRaisesRegex(upgrade.Blocked, "same direct local volume"):
            self.scan()
        del self.fs.paths[BACKUP]
        for other in (PureWindowsPath("D:/VK Display Backup"), r"\\server\share\VK Display Backup"):
            with self.subTest(other=other), self.assertRaises(upgrade.Blocked):
                self.scan(backup=other)
        self.fs.space = 1
        with self.assertRaisesRegex(upgrade.Blocked, "Not enough free space"):
            self.scan()
        self.assertEqual(len(self.seen_archives), 1)

    def test_config_overlap_redirected_candidates_and_old_versions_block(self):
        for root in (TARGET, APPDATA / "vk-display"):
            with self.subTest(root=root), self.assertRaisesRegex(upgrade.Blocked, "outside"):
                self.scan(artifact=root / ZIP.name)
        self.fs.add(ZIP, "indirect")
        with self.assertRaisesRegex(upgrade.Blocked, "ordinary local file"):
            self.scan()
        self.fs.add(ZIP, "file")
        del self.fs.paths[ZIP.with_suffix(".zip.sha256")]
        with self.assertRaisesRegex(upgrade.Blocked, "Both candidate ZIP"):
            self.scan()
        self.fs.add(ZIP.with_suffix(".zip.sha256"), "file")
        for version in ("0.1.1", "0.1.0", "0.1.2-beta"):
            with self.subTest(version=version), self.assertRaisesRegex(upgrade.Blocked, "must be newer|stable numbered"):
                self.scan(candidate_version=version)
        with self.assertRaisesRegex(upgrade.Blocked, "repeats the installed source revision"):
            self.scan(candidate_revision=OLD_REV)

    def test_real_zip_checks_exact_catalogue_and_hash_without_staging(self):
        fixture = test_package_installer.InstallerPayloadTests()
        fixture.setUp()
        self.addCleanup(fixture.doCleanups)
        fixture.create_portable()
        zip_hash = hashlib.sha256(fixture.portable.read_bytes()).hexdigest()
        original = sorted(f.name for f in fixture.root.iterdir())
        with patch.object(upgrade, "check_pe_data", return_value=(b"", ["kernel32.dll"])) as pe:
            result = upgrade.inspect_candidate(fixture.portable, test_package_installer.REVISION, zip_hash)
        self.assertEqual(pe.call_count, 2)
        self.assertEqual(sorted(f.name for f in fixture.root.iterdir()), original)
        self.assertEqual(result.digest, zip_hash)
        self.assertEqual(set(result.direct_hashes), {*EXES, "LICENSE"})
        # A normal, correctly sidecar-bound bundle still must not enter the
        # ZIP parser if it differs from the separately supplied trusted hash.
        with patch("package_installer.zipfile.ZipFile") as parser:
            with self.assertRaisesRegex(ValueError, "trusted digest"):
                upgrade.inspect_candidate(fixture.portable, test_package_installer.REVISION, "e" * 64)
            parser.assert_not_called()
        fixture.create_portable(change_manifest=lambda text: text.replace(
            hashlib.sha256(fixture.payload["QUICKSTART.md"]).hexdigest(), "0" * 64
        ))
        zip_hash = hashlib.sha256(fixture.portable.read_bytes()).hexdigest()
        with self.assertRaisesRegex(ValueError, "portable member SHA-256 mismatch"):
            upgrade.inspect_candidate(fixture.portable, test_package_installer.REVISION, zip_hash)


if __name__ == "__main__":
    unittest.main()
