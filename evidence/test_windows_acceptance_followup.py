"""Synthetic fixtures only: no hardware, daemon, logs, or other records."""
import contextlib
import copy
import io
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

import windows_acceptance as qa


def declared_fixture():
    record = qa.followup_template()
    record["windows"] = "Windows 11 x64"
    record["physical_vk03m"] = True
    for name, booleans in qa.FOLLOWUP_BOOLEANS.items():
        record[name].update(dict.fromkeys(booleans, True), status=qa.PASSED, source=qa.MANUAL)
    record["seven_day_soak"].update(
        elapsed_seconds=qa.SEVEN_DAYS_SECONDS, write_errors=0, sleep_wake_events=0, hotplug_events=0,
    )
    return record


class FollowupFormat(unittest.TestCase):
    def outcome(self, record, name):
        qa.validate_followup(record)
        return qa.followup_result(record, name)[0]

    def test_template_starts_unobserved_with_no_identifying_or_free_text_fields(self):
        record = qa.followup_template()
        self.assertEqual(set(record),
                         {"schema", "windows", "physical_vk03m", "session_lock", "seven_day_soak"})
        self.assertIsNone(record["windows"])
        self.assertIsNone(record["physical_vk03m"])
        for name in qa.FOLLOWUP_BOOLEANS:
            self.assertEqual(self.outcome(record, name), qa.UNTESTED)
            self.assertEqual(record[name]["source"], "")

    def test_missing_sample_or_software_cannot_be_counted_as_pass(self):
        for name in qa.FOLLOWUP_BOOLEANS:
            for label, change in (
                ("simulated", lambda r: r[name].update(source="模拟")),
                ("readonly", lambda r: r[name].update(source="只读预检")),
                ("no source", lambda r: r[name].update(source="")),
                ("no panel", lambda r: r.update(physical_vk03m=False)),
                ("unknown panel", lambda r: r.update(physical_vk03m=None)),
                ("unsupported platform", lambda r: r.update(windows="其他")),
            ):
                with self.subTest(name=name, case=label):
                    record = declared_fixture()
                    change(record)
                    self.assertEqual(self.outcome(record, name), qa.UNTESTED)

    def test_lock_requires_every_physical_observation(self):
        for key in qa.FOLLOWUP_BOOLEANS["session_lock"]:
            for missing in (None, False):
                with self.subTest(key=key, value=missing):
                    record = declared_fixture()
                    record["session_lock"][key] = missing
                    self.assertEqual(self.outcome(record, "session_lock"), qa.UNTESTED)
        self.assertEqual(self.outcome(declared_fixture(), "session_lock"), qa.PASSED)

    def test_seven_day_exact_boundary_and_required_counts(self):
        for seconds, wanted in (
            (604799, qa.UNTESTED), (604800, qa.PASSED), (604801, qa.PASSED), (None, qa.UNTESTED),
        ):
            with self.subTest(seconds=seconds):
                record = declared_fixture()
                record["seven_day_soak"]["elapsed_seconds"] = seconds
                self.assertEqual(self.outcome(record, "seven_day_soak"), wanted)
        for key in ("write_errors", "sleep_wake_events", "hotplug_events"):
            with self.subTest(key=key):
                record = declared_fixture()
                record["seven_day_soak"][key] = None
                self.assertEqual(self.outcome(record, "seven_day_soak"), qa.UNTESTED)

    def test_changed_setup_interruption_or_sleep_cannot_count_as_continuous(self):
        changes = [
            {"same_device_build_and_process": False}, {"uninterrupted_observation": False},
            {"uninterrupted_observation": None}, {"sleep_wake_events": 1},
            {"working_set_stable": None}, {"no_unresolved_write_error": False},
        ]
        for fields in changes:
            with self.subTest(fields=fields):
                record = declared_fixture()
                record["seven_day_soak"].update(fields)
                self.assertEqual(self.outcome(record, "seven_day_soak"), qa.UNTESTED)

    def test_short_failed_run_reports_observed_hang_not_missing_duration(self):
        record = declared_fixture()
        record["seven_day_soak"].update(
            status=qa.FAILED, elapsed_seconds=3600, uninterrupted_observation=False)
        self.assertEqual(self.outcome(record, "seven_day_soak"), qa.UNTESTED)
        record["seven_day_soak"]["no_unexpected_exit_or_hang"] = False
        self.assertEqual(self.outcome(record, "seven_day_soak"), qa.FAILED)
        record["session_lock"].update(status=qa.FAILED, manual_pause_preserved=False)
        self.assertEqual(self.outcome(record, "session_lock"), qa.FAILED)
        record["session_lock"]["source"] = "模拟"
        self.assertEqual(self.outcome(record, "session_lock"), qa.UNTESTED)

    def test_invalid_types_unknown_fields_and_personal_fields_are_rejected(self):
        for field, value in (
            ("elapsed_seconds", True), ("elapsed_seconds", 604800.0),
            ("hotplug_events", -1), ("write_errors", "0"),
            ("handles_stable", 1), ("notes", "no arbitrary text"),
            ("source", "custom source"),
        ):
            with self.subTest(field=field, value=value):
                changed = declared_fixture()
                changed["seven_day_soak"][field] = value
                with self.assertRaises(ValueError):
                    qa.validate_followup(changed)
        for name in ("name", "host", "serial", "path", "build", "evidence", "image", "log"):
            with self.subTest(private_field=name):
                record = declared_fixture()
                record[name] = "synthetic"
                with self.assertRaises(ValueError):
                    qa.validate_followup(record)
        record = declared_fixture()
        del record["session_lock"]["physical_screen_blanks"]
        with self.assertRaises(ValueError):
            qa.validate_followup(record)

    def test_check_follows_no_status_sampler(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "synthetic.json"
            path.write_text(json.dumps(declared_fixture()), encoding="utf-8")
            with patch.object(sys, "argv", ["windows_acceptance.py", "check-followup", str(path)]),                     patch.object(qa, "sample_status", side_effect=AssertionError("not an input")),                     patch.object(qa.ss, "read_status", side_effect=AssertionError("no device access")),                     contextlib.redirect_stdout(io.StringIO()) as output:
                self.assertEqual(qa.main(), 0)
            self.assertIn("Manual self-reports only", output.getvalue())


class FollowupCLI(unittest.TestCase):
    def call(self, *args):
        tool = Path(__file__).with_name("windows_acceptance.py")
        return subprocess.run(
            [sys.executable, "-B", str(tool), *map(str, args)],
            text=True, capture_output=True, timeout=10, encoding="utf-8",
        )

    def test_fresh_template_no_overwrite_and_manual_declarations_only(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "local-record.json"
            self.assertEqual(self.call("init-followup", path).returncode, 0)
            original = path.read_bytes()
            self.assertEqual(self.call("init-followup", path).returncode, 2)
            self.assertEqual(path.read_bytes(), original)
            self.assertEqual(self.call("check-followup", path).returncode, 1)
            fixture = declared_fixture()
            path.write_text(json.dumps(fixture), encoding="utf-8-sig")
            before = path.read_bytes()
            complete = self.call("check-followup", path)
            self.assertEqual(complete.returncode, 0, complete.stderr)
            self.assertIn("No hardware", complete.stdout)
            self.assertEqual(path.read_bytes(), before)

            fixture = copy.deepcopy(fixture)
            fixture["seven_day_soak"]["elapsed_seconds"] = 604799
            path.write_text(json.dumps(fixture), encoding="utf-8")
            partial = self.call("check-followup", path)
            self.assertEqual(partial.returncode, 1)
            self.assertIn("604800", partial.stdout)

    def test_duplicate_or_oversize_inputs_are_not_echoed(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "local-record.json"
            for data in (
                b'{"schema":"PRIVATE-FIXTURE","schema":"dup"}',
                b"PRIVATE-FIXTURE" + b" " * qa.FOLLOWUP_LIMIT,
            ):
                with self.subTest(size=len(data)):
                    path.write_bytes(data)
                    result = self.call("check-followup", path)
                    self.assertEqual(result.returncode, 2)
                    self.assertNotIn("PRIVATE-FIXTURE", result.stdout + result.stderr)

    def test_rejects_link_to_an_otherwise_valid_local_record(self):
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory) / "synthetic.json"
            link = Path(directory) / "link.json"
            source.write_text(json.dumps(declared_fixture()), encoding="utf-8")
            try:
                link.symlink_to(source)
            except (OSError, NotImplementedError):
                self.skipTest("links not available")
            self.assertEqual(self.call("check-followup", link).returncode, 2)
