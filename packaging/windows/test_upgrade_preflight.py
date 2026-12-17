"""REL-2a state/metadata fixtures, plus an opt-in-by-platform native CLI smoke test."""

import ctypes
import os
from pathlib import Path, PureWindowsPath
import stat
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import Mock, patch

import upgrade_preflight as preflight


class MetadataFixture:
    def __init__(self):
        self.paths = {PureWindowsPath("C:/"): "directory"}
        self.volumes = {"c:": "disk0"}
        self.long_names = {}
        self.calls = []

    def add(self, path, kind="directory"):
        path = PureWindowsPath(path)
        self.paths[path] = kind
        for parent in path.parents:
            self.paths.setdefault(parent, "directory")

    def volume(self, drive):
        self.calls.append(("volume", drive))
        if drive.casefold() not in self.volumes:
            raise preflight.Blocked("Not a local disk volume.")
        return self.volumes[drive.casefold()]

    def kind(self, path):
        self.calls.append(("kind", path))
        return self.paths.get(path)

    def long_path(self, path):
        self.calls.append(("long_path", path))
        return self.long_names.get(path, path)

    def is_empty(self, path):
        self.calls.append(("is_empty", path))
        return not any(p != path and p.parent == path for p in self.paths)


class InspectTests(unittest.TestCase):
    def setUp(self):
        self.fs = MetadataFixture()
        self.target = PureWindowsPath("C:/Users/Maya/Local/VK Display")
        self.appdata = "C:/Users/Maya/Roaming"
        self.profile = PureWindowsPath(self.appdata) / "vk-display"
        self.fs.add(self.profile)

    def scan(self, mode="portable"):
        return preflight.inspect(mode, str(self.target), self.appdata, self.fs)

    def add_binaries(self, portable=False):
        for exe in preflight.EXES:
            self.fs.add(self.target / exe, "file")
        if portable:
            self.fs.add(self.target / preflight.MARKER, "file")

    def test_missing_target_is_clear_in_both_modes_without_creation(self):
        for mode, expected in (("portable", self.target), ("installed", self.profile)):
            with self.subTest(mode=mode):
                before = self.fs.paths.copy()
                result = self.scan(mode)
                self.assertEqual(result.status, "CLEAR")
                self.assertEqual(result.config, expected / "config.toml")
                self.assertEqual(self.fs.paths, before)

    def test_existing_empty_target_is_clear(self):
        self.fs.add(self.target)
        self.assertEqual(self.scan().status, "CLEAR")
        self.assertEqual(self.scan("installed").status, "CLEAR")

    def test_missing_profile_directory_is_not_created(self):
        del self.fs.paths[self.profile]
        result = self.scan("installed")
        self.assertEqual(result.status, "CLEAR")
        self.assertNotIn(self.profile, self.fs.paths)

    def test_regular_portable_install_is_review_even_if_a_profile_exists(self):
        self.add_binaries(portable=True)
        self.fs.add(self.target / preflight.CONFIG, "file")
        self.fs.add(self.profile / preflight.CONFIG, "file")
        result = self.scan()
        self.assertEqual(result.status, "REVIEW")
        self.assertIn("locks are unverified", result.detail)
        self.assertEqual(result.config, self.target / preflight.CONFIG)
        self.assertEqual(preflight.EXIT_CODES[result.status], 1)

    def test_installed_binaries_use_only_roaming_profile(self):
        self.add_binaries()
        self.fs.add(self.profile / preflight.CONFIG, "file")
        result = self.scan("installed")
        self.assertEqual(result.status, "REVIEW")
        self.assertEqual(result.config, self.profile / preflight.CONFIG)

    def test_portable_folder_cannot_be_used_for_installed_mode(self):
        self.add_binaries(portable=True)
        self.assertEqual(self.scan("installed").status, "BLOCKED")
        del self.fs.paths[self.target / preflight.MARKER]
        self.fs.add(self.target / preflight.CONFIG, "file")
        self.assertEqual(self.scan("installed").status, "BLOCKED")

    def test_unmarked_binaries_cannot_be_used_for_portable_mode(self):
        self.add_binaries()
        self.assertEqual(self.scan().status, "BLOCKED")

    def test_partial_or_unrecognized_nonempty_target_is_blocked(self):
        for name in ("vk-daemon.exe", "portable.flag", "config.toml", "other.txt"):
            with self.subTest(name=name):
                self.fs.add(self.target / name, "file")
                self.assertEqual(self.scan().status, "BLOCKED")
                del self.fs.paths[self.target / name]

    def test_markers_binaries_and_effective_configs_must_be_regular(self):
        self.add_binaries(portable=True)
        for member in (*preflight.EXES, preflight.MARKER, preflight.CONFIG):
            for kind in ("directory", "indirect", "device"):
                with self.subTest(member=member, kind=kind):
                    self.fs.add(self.target / member, kind)
                    self.assertEqual(self.scan().status, "BLOCKED")
                    self.fs.add(self.target / member, "file")
        self.fs.add(self.profile / preflight.CONFIG, "indirect")
        del self.fs.paths[self.target / preflight.MARKER]
        del self.fs.paths[self.target / preflight.CONFIG]
        result = self.scan("installed")
        self.assertEqual(result.status, "BLOCKED")
        self.assertIn(str(self.profile / preflight.CONFIG), result.detail)

    def test_profile_ancestor_and_descendant_are_blocked_case_insensitively(self):
        for target in (self.profile, self.profile.parent, self.profile / "app"):
            with self.subTest(target=target):
                self.target = PureWindowsPath(str(target).upper())
                self.assertIn("overlap", self.scan().detail)

    def test_similarly_named_profile_sibling_is_not_an_overlap(self):
        self.target = self.profile.with_name("vk-display-copy")
        self.fs.add(self.target)
        self.assertEqual(self.scan().status, "CLEAR")

    def test_profile_alias_is_detected_even_for_nonexistent_child(self):
        self.appdata = "C:/Users/Maya/Roaming Data"
        alias = PureWindowsPath("C:/Users/Maya/ROAMIN~1")
        self.fs.add(alias)
        self.fs.add(self.appdata)
        self.fs.long_names[alias] = PureWindowsPath(self.appdata)
        self.target = alias / "vk-display" / "subfolder"
        self.assertIn("overlap", self.scan().detail)

    def test_two_letters_on_same_direct_volume_do_not_mask_overlap(self):
        self.fs.volumes["d:"] = "disk0"
        self.target = PureWindowsPath("D:/Users/Maya/Roaming/vk-display/Child")
        self.fs.add(self.target)
        self.assertIn("overlap", self.scan().detail)

    def test_indirect_parent_is_not_followed(self):
        parent = self.target.parent
        self.fs.add(parent, "indirect")
        self.assertEqual(self.scan().status, "BLOCKED")
        self.assertNotIn(("kind", self.target), self.fs.calls)
        self.assertNotIn(("long_path", parent), self.fs.calls)

    def test_network_and_device_names_are_not_touched(self):
        for raw in (r"\\server\share\folder", r"\\?\C:\folder", r"\\.\C:\folder",
                    "C:drive-relative", "relative", "C:/", "C:/one/../two",
                    "C:/folder./child", "C:/folder /child", "C:/CON.txt", "C:/COM¹.log",
                    "C:/file:stream", "C:/invalid*", "C:/" + "长" * 256):
            with self.subTest(raw=raw):
                self.fs.calls.clear()
                result = preflight.inspect("portable", raw, self.appdata, self.fs)
                self.assertEqual(result.status, "BLOCKED")
                self.assertFalse(self.fs.calls)

    def test_mapped_target_or_profile_is_refused_before_metadata(self):
        for target, appdata in (("Z:/target", self.appdata), (str(self.target), "Z:/appdata")):
            with self.subTest(target=target, appdata=appdata):
                self.fs.calls.clear()
                self.assertEqual(preflight.inspect("installed", target, appdata, self.fs).status,
                                 "BLOCKED")
                self.assertTrue(all(call[0] == "volume" for call in self.fs.calls))

    def test_missing_appdata_is_not_assumed_to_be_safe(self):
        self.appdata = None
        self.assertEqual(self.scan().status, "BLOCKED")
        self.assertFalse(self.fs.calls)

    def test_inaccessible_target_is_not_mistaken_for_missing(self):
        for operation in ("kind", "is_empty", "long_path"):
            with self.subTest(operation=operation):
                self.fs.add(self.target)
                with patch.object(self.fs, operation, side_effect=PermissionError(13, "denied")):
                    self.assertEqual(self.scan().status, "BLOCKED")


class WindowsMetadataTests(unittest.TestCase):
    def setUp(self):
        self.api = preflight.WindowsMetadata.__new__(preflight.WindowsMetadata)

    def test_native_attributes_classify_without_following_payload(self):
        self.api.get_attributes = Mock()
        for attrs, expected in [
            (stat.FILE_ATTRIBUTE_DIRECTORY, "directory"),
            (stat.FILE_ATTRIBUTE_NORMAL, "file"),
            (stat.FILE_ATTRIBUTE_READONLY, "file"),
            (stat.FILE_ATTRIBUTE_DEVICE, "device"),
            (stat.FILE_ATTRIBUTE_DIRECTORY | stat.FILE_ATTRIBUTE_REPARSE_POINT, "indirect"),
            (stat.FILE_ATTRIBUTE_OFFLINE, "indirect"),
            (0x00400000, "indirect"),
        ]:
            with self.subTest(attrs=attrs):
                self.api.get_attributes.return_value = attrs
                self.assertEqual(self.api.kind(PureWindowsPath("C:/fixture")), expected)

    def test_native_only_not_found_errors_count_as_missing(self):
        self.api.get_attributes = Mock(return_value=0xFFFFFFFF)
        for error in (2, 3, 5, 32):
            with self.subTest(error=error), (
                patch.object(ctypes, "get_last_error", return_value=error, create=True)
            ), patch.object(ctypes, "WinError", side_effect=OSError(error, "metadata"), create=True):
                if error in (2, 3):
                    self.assertIsNone(self.api.kind(PureWindowsPath("C:/fixture")))
                else:
                    with self.assertRaises(OSError):
                        self.api.kind(PureWindowsPath("C:/fixture"))

    def test_native_only_direct_disk_mappings_are_accepted(self):
        for mapping, expected in (
            (r"\Device\HarddiskVolume12", r"\device\harddiskvolume12"),
            (r"\Device\Mup\server\share", None),
            (r"\??\C:\Substitute", None),
        ):
            with self.subTest(mapping=mapping):
                def query(drive, output, capacity):
                    self.assertEqual(drive, "Q:")
                    self.assertGreater(capacity, len(mapping))
                    output.value = mapping
                    return len(mapping) + 1
                self.api.query_dos_device = query
                if expected is None:
                    with self.assertRaises(preflight.Blocked):
                        self.api.volume("Q:")
                else:
                    self.assertEqual(self.api.volume("Q:"), expected)


@unittest.skipUnless(os.name == "nt", "Windows native metadata/CLI smoke only")
class NativeCliTests(unittest.TestCase):
    def test_reports_three_states_and_does_not_touch_directory_or_config(self):
        with tempfile.TemporaryDirectory() as root:
            base = Path(root)
            target = base / "VK Portable"
            appdata = base / "Profile"
            env = {**os.environ, "APPDATA": str(appdata), "PYTHONUTF8": "1"}

            def run(mode, code, label):
                result = subprocess.run(
                    [sys.executable, "-B", preflight.__file__, "--mode", mode, "--target", str(target)],
                    env=env, capture_output=True, encoding="utf-8", check=False,
                )
                self.assertEqual(result.returncode, code, (result.stdout, result.stderr))
                self.assertTrue(result.stdout.startswith(label + ":"), result.stdout)

            run("portable", 0, "CLEAR")
            self.assertFalse(target.exists())
            target.mkdir()
            run("portable", 0, "CLEAR")
            for name in (*preflight.EXES, preflight.MARKER, preflight.CONFIG):
                (target / name).write_bytes(b"fixture")
            contents = {p.name: (p.read_bytes(), p.stat().st_mtime_ns) for p in target.iterdir()}
            run("portable", 1, "REVIEW")
            run("installed", 2, "BLOCKED")
            self.assertEqual(contents,
                             {p.name: (p.read_bytes(), p.stat().st_mtime_ns) for p in target.iterdir()})
            self.assertFalse(appdata.exists())


if __name__ == "__main__":
    unittest.main()
