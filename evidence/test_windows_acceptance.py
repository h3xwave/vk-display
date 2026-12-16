"""Offline fixtures only. Nothing here exercises a Windows service or hardware."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

import status_snapshot as ss
import windows_acceptance as wa


def fixture():
    form = wa.template("W11-fixture", "test-only")
    form["environment"].update(
        date="2026-02-11", windows="Windows 11 x64", os_build="26100.1",
        driver="libusb0 1.2.6.0", panel="MCVKC03 360x960",
        daemon_version="0.1.1-test", studio_version="0.1.1-test",
    )
    for i, row in enumerate(form["cases"].values()):
        row.update(status=wa.PASSED, source=wa.MANUAL, observation="仅测试表单格式的夹具",
                   evidence=f"FIXTURE-{i}")
    for name, ms in (("cooldown", 2500), ("wake", 10000), ("studio_close", 3000), ("login", 15000)):
        form["cases"][name]["observed_ms"] = ms
    return form


def status_fixture():
    return {
        "ok": True, "error": None, "frame_timing": {
            "render": {"frame_no": 21, "elapsed_us": 0},
            "encode": {"frame_no": 18, "elapsed_us": 570},
        },
        "state": {
            "instance": "private-instance-fixture", "daemon_version": "0.1.1",
            "daemon_build": "a" * 64, "mock": False, "demo": False, "frame_no": 21,
            "paused": False, "black": False, "device": "已发送到 MS9132",
            "config": {"display": {"flip": True, "fps": 5}, "background": {
                "path": r"C:\\Users\\PRIVATE-FIXTURE\\wallpaper.png",
            }},
            "reading": {"fans": [{"name": "private-fan-fixture"}],
                        "music": {"title": "private-track-fixture"}},
            "working_set": 1234, "cpu": 0.0, "effective_fps": 2.5, "new_frame_fps": 0.0,
            "doctor": {"levels": {"usb": "pending", "descriptor": "attention",
                                  "official": "private-level-fixture"},
                       "usb": "private-probe-text-fixture", "descriptor_anomaly": False},
            "diagnostic": "private-diagnostic-fixture",
        },
    }


class StatusSnapshotTests(unittest.TestCase):
    def output_of(self, state):
        outcome, snapshot = ss.summarize_reply(json.dumps({"ok": True, "state": state}), {})
        self.assertEqual(outcome, "ok")
        return snapshot["output"]

    def test_software_blackout_controls_legacy_unknown_and_frozen_pause(self):
        for label, flags, expected in (
            ("old daemon", {"black": False, "paused": False}, (False, None, None)),
            ("old manual black", {"black": True}, (True, None, True)),
            ("missing manual flag", {"paused": False, "session_lock": {"blanked": False}},
             (None, False, None)),
            ("missing pause flag", {"black": False, "session_lock": {"blanked": False}},
             (False, False, None)),
            ("policy off while locked", {
                "black": False, "paused": False, "session_lock": {"state": "locked", "blanked": False},
            }, (False, False, False)),
            ("unknown session with opt-in", {
                "black": False, "paused": False, "session_lock": {"state": "unknown", "blanked": True},
            }, (False, True, True)),
            ("confirmed locked", {
                "black": False, "paused": True, "session_lock": {"state": "locked", "blanked": True},
            }, (False, True, True)),
            ("manual remains on after unlock", {
                "black": True, "paused": False, "session_lock": {"state": "unlocked", "blanked": False},
            }, (True, False, True)),
            ("unlocked but paused frame may still be black", {
                "black": False, "paused": True, "session_lock": {"state": "unlocked", "blanked": False},
            }, (False, False, None)),
            ("unlocked and unpaused", {
                "black": False, "paused": False, "session_lock": {"state": "unlocked", "blanked": False},
            }, (False, False, False)),
            ("auto proven despite unknown manual", {"session_lock": {"blanked": True}},
             (None, True, True)),
        ):
            with self.subTest(case=label):
                output = self.output_of({"mock": False, **flags})
                for field, value in zip(("manual_black", "session_blanked",
                                         "effective_software_black"), expected):
                    self.assertIs(output[field], value)
                self.assertIs(output["black"], expected[0])

    def test_software_sleep_blank_uses_only_the_reported_output_mask(self):
        base = {
            "mock": False, "black": False, "paused": False,
            "session_lock": {"blanked": False},
            "config": {"display": {"blank_on_sleep": True}},
        }
        for raw, projected, effective in (
            (True, True, True), (False, False, False), ("true", None, None),
        ):
            with self.subTest(sleep_blanked=raw):
                output = self.output_of({**base, "sleep_blanked": raw})
                self.assertIs(output["sleep_blanked"], projected)
                self.assertIs(output["effective_software_black"], effective)
        old = self.output_of(base)
        self.assertIsNone(old["sleep_blanked"])
        self.assertIs(old["effective_software_black"], False)
        resumed_paused = self.output_of({**base, "sleep_blanked": False, "paused": True})
        self.assertIsNone(resumed_paused["effective_software_black"])

    def test_software_blackout_does_not_infer_from_settings_or_export_session_details(self):
        output = self.output_of({
            "mock": False, "black": 0, "paused": "false",
            "config": {"display": {"blank_on_lock": True}},
            "session_lock": {"blanked": "false", "state": "private-state-fixture",
                             "session_id": "private-id-fixture", "path": "private-path-fixture"},
        })
        for field in ("paused", "black", "manual_black", "session_blanked", "effective_software_black"):
            self.assertIsNone(output[field])
        self.assertNotIn("private", json.dumps(output))
        for malformed in (None, [], {"state": "locked", "listening": True}, {"blanked": 1}):
            with self.subTest(session_lock=malformed):
                output = self.output_of({"mock": False, "black": False, "paused": False,
                                         "session_lock": malformed})
                self.assertIsNone(output["session_blanked"])
                self.assertIsNone(output["effective_software_black"])

    def test_shell_free_live_status_invocation_and_sanitized_projection(self):
        data = status_fixture()
        data["state"]["session_lock"] = {
            "blanked": True, "state": "locked", "session_id": "private-session-fixture",
        }
        raw = json.dumps(data)
        daemon, config = Path("/local test/vk-daemon"), Path("/copy/test config.json")
        with mock.patch.object(ss.subprocess, "run", return_value=subprocess.CompletedProcess(
                [], 0, stdout=raw.encode("utf-8"))) as run:
            report = ss.capture(lambda ids: ss.read_status(daemon, config, ids), 1, 1, "local_ctl_status")
        run.assert_called_once_with(
            [str(daemon), "ctl", "--config", str(config), "status"], stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, timeout=ss.STATUS_TIMEOUT, check=False,
        )
        self.assertEqual(report["result"], "complete")
        self.assertEqual(report["manual_acceptance"], "not_evaluated")
        self.assertEqual(report["evidence_scope"], "software_observations_only")
        self.assertRegex(report["samples"][0]["captured_at_utc"], r"^\d{4}-\d\d-\d\dT.+\+00:00$")
        sample = report["samples"][0]["snapshot"]
        self.assertEqual(sample["output"]["mode"], "usb_configured")
        self.assertEqual(sample["output"]["usb_stage"], "submission_reported")
        self.assertEqual(sample["output"]["new_frame_fps"], 0)
        self.assertIs(sample["output"]["manual_black"], False)
        self.assertIs(sample["output"]["session_blanked"], True)
        self.assertIs(sample["output"]["effective_software_black"], True)
        self.assertEqual(sample["display"], {"canvas_flip_180": True, "configured_fps": 5})
        self.assertEqual(sample["frame_timing"], status_fixture()["frame_timing"])
        self.assertEqual(sample["daemon_resources"], {"working_set_bytes": 1234, "cpu_percent_machine": 0})
        self.assertEqual(sample["faults"]["checks"], {"usb": "pending", "descriptor": "attention"})
        self.assertTrue(sample["faults"]["diagnostic_present"])
        exported = json.dumps(report).lower()
        for private in ("private", "wallpaper", "copy/test", "local test", "reading"):
            self.assertNotIn(private, exported)

    def test_missing_values_mock_and_daemon_restart_stay_distinct(self):
        data = status_fixture()
        state = data["state"]
        state.update(mock=True, demo=True, device="private-device-error", device_fault="cooldown",
                     diagnostic=None, cooldown_ms=2500, working_set=True)
        del data["frame_timing"]
        ids = {}
        first = ss.summarize_reply(json.dumps(data), ids)[1]
        self.assertEqual(first["instance_index"], 1)
        self.assertEqual(first["output"]["mode"], "mock")
        self.assertIsNone(first["output"]["usb_stage"])
        self.assertIsNone(first["frame_timing"])
        self.assertIsNone(first["daemon_resources"]["working_set_bytes"])
        self.assertEqual(first["faults"]["cooldown_ms"], 2500)
        self.assertEqual(first["faults"]["device_fault"], "cooldown")
        data["frame_timing"] = {"render": {"frame_no": 41, "elapsed_us": 0}, "encode": None}
        self.assertEqual(ss.summarize_reply(json.dumps(data), ids)[1]["instance_index"], 1)
        state.update(instance="private-restarted", device_fault=r"private-C:\\Users\\diagnostic")
        after = ss.summarize_reply(json.dumps(data), ids)[1]
        self.assertEqual(after["instance_index"], 2)
        self.assertEqual(after["frame_timing"]["render"]["elapsed_us"], 0)
        self.assertIsNone(after["frame_timing"]["encode"])
        self.assertEqual(after["faults"]["device_fault"], "unrecognized")
        self.assertNotIn("private", json.dumps(after))
        state.update(mock=False, device_fault="cooldown", device="传输停止／冷却：private-device-error")
        retry = ss.summarize_reply(json.dumps(data), ids)[1]
        self.assertEqual(retry["output"]["usb_stage"], "transfer_error_cooldown")
        self.assertNotIn("private", json.dumps(retry))

    def test_error_categories_and_partial_snapshot_without_raw_diagnostics(self):
        def invoke(cause):
            if isinstance(cause, BaseException):
                wrapper = mock.patch.object(ss.subprocess, "run", side_effect=cause)
            else:
                wrapper = mock.patch.object(ss.subprocess, "run", return_value=cause)
            with wrapper:
                return ss.read_status(Path("vk-daemon"), None, {})

        for cause, code in (
            (subprocess.CompletedProcess([], 1, stdout=b""), "status_unavailable"),
            (subprocess.CompletedProcess([], 1, stdout=b'{"ok":false,"error":"private"}'), "status_rejected"),
            (subprocess.CompletedProcess([], 0, stdout=b'{"ok":true,"state":[]}'), "invalid_status"),
            (subprocess.TimeoutExpired(["private"], ss.STATUS_TIMEOUT), "status_timeout"),
            (OSError("private"), "status_could_not_start"),
        ):
            with self.subTest(code=code):
                self.assertEqual(invoke(cause), (code, None))

        read = mock.Mock(side_effect=[("ok", {}), ("status_timeout", None), KeyboardInterrupt()])
        with mock.patch.object(ss.time, "sleep") as sleep:
            report = ss.capture(read, 3, 5, "local_ctl_status")
        self.assertEqual(sleep.call_args_list, [mock.call(5), mock.call(5)])
        self.assertEqual(report["result"], "interrupted")
        self.assertEqual(report["successful_samples"], 1)
        self.assertEqual(len(report["samples"]), 2)
        with mock.patch.object(ss.time, "sleep"):
            report = ss.capture(mock.Mock(side_effect=[("ok", {}), ("status_timeout", None)]),
                                2, 1, "local_ctl_status")
        self.assertEqual(report["result"], "partial")


class WorksheetTests(unittest.TestCase):
    def test_required_hardware_cases_are_distinct_and_start_untested(self):
        form = wa.template("W10-A", "test-only")
        gaps, status = wa.inspect(form)
        self.assertEqual(set(gaps), set(wa.ENVIRONMENT))
        required = {
            "identity", "orientation", "black", "exit_black", "shutdown", "owner", "hotplug",
            "cooldown", "wake", "conflict", "fan", "fan_missing", "psu", "psu_missing",
            "login_guard", "login", "login_restore", "media_previous", "media_toggle",
            "media_next", "media_guard", "tray_dpi", "tray_mixed",
        }
        self.assertTrue(required.issubset(status[wa.UNTESTED]))
        self.assertEqual(len(status[wa.UNTESTED]), len(wa.CASES))
        self.assertFalse(status[wa.PASSED] or status[wa.FAILED])

    def test_preflight_and_mock_cannot_claim_a_real_result(self):
        for source in ("", "只读预检", "模拟"):
            form = fixture()
            row = form["cases"]["identity"]
            for status in (wa.PASSED, wa.FAILED):
                with self.subTest(source=source, status=status):
                    row.update(source=source, status=status)
                    with self.assertRaisesRegex(ValueError, "identity.*source"):
                        wa.inspect(form)
            row["status"] = wa.UNTESTED
            self.assertEqual(wa.inspect(form)[1][wa.UNTESTED], ["identity"])

    def test_nonempty_observations_and_local_ids_required_for_both_outcomes(self):
        for status in (wa.PASSED, wa.FAILED):
            for field, value in (("observation", " \t"), ("observation", None), ("evidence", ""),
                                 ("observation", "未测试"), ("evidence", "TBD"),
                                 ("evidence", "../private.json"), ("evidence", "https://example.invalid"),
                                 ("evidence", r"C:\Users\somebody\local.txt")):
                with self.subTest(status=status, field=field, value=value):
                    form = fixture()
                    form["cases"]["fan"].update({"status": status, field: value})
                    with self.assertRaisesRegex(ValueError, "fan.*(observation|evidence)"):
                        wa.inspect(form)

    def test_missing_or_unsupported_environment_blocks_even_complete_rows(self):
        for field, value in (("windows", "Windows 11 ARM64"), ("driver", "other 1.2"),
                             ("driver", "libusb0"), ("panel", "VID_345F&PID_9132"),
                             ("studio_version", " "), ("daemon_version", "unknown"),
                             ("os_build", ""), ("date", "")):
            with self.subTest(field=field, value=value):
                form = fixture()
                form["environment"][field] = value
                self.assertEqual(wa.inspect(form)[0], [field])
        form = fixture()
        form["environment"]["windows"] = "Windows 10 x64"
        self.assertEqual(wa.inspect(form)[0], [])
        form["environment"]["date"] = "2026-02-29"
        with self.assertRaisesRegex(ValueError, "date"):
            wa.inspect(form)

    def test_timing_limits_are_inclusive_and_failures_can_record_timeouts(self):
        self.assertEqual(len(wa.inspect(fixture())[1][wa.PASSED]), len(wa.CASES))
        for key, ms in (("cooldown", 2499), ("wake", 10001), ("studio_close", 3001), ("login", 15001)):
            for value in (ms, 0, None, True, float("inf"), float("nan"), "5"):
                with self.subTest(key=key, value=value):
                    form = fixture()
                    form["cases"][key]["observed_ms"] = value
                    with self.assertRaisesRegex(ValueError, "observed_ms"):
                        wa.inspect(form)
            form["cases"][key].update(status=wa.FAILED, observed_ms=None)
            self.assertEqual(wa.inspect(form)[1][wa.FAILED], [key])
            form["cases"][key].update(status=wa.UNTESTED, observed_ms=100)
            with self.assertRaisesRegex(ValueError, "untested"):
                wa.inspect(form)

    def test_windows_file_names_checked_without_opening_devices_or_shares(self):
        self.assertTrue(wa.local_json(Path(r"C:\records\A-01.json")))
        for name in (r"\\server\share\record.json", "COM1.json", "NUL.json",
                     "record.json:extra.json", "https://example.invalid/a.json"):
            with self.subTest(name=name):
                self.assertFalse(wa.local_json(Path(name)))

    def test_removed_renamed_extra_or_malformed_rows_rejected(self):
        form = fixture()
        cases = form["cases"]
        for change in ({"cases": []}, {"cases": {**cases, "extra": {}}},
                       {"cases": {k: v for k, v in cases.items() if k != "login"}},
                       {"cases": {**cases, "media_next": cases["media_previous"]}},
                       {"cases": {**cases, "fan": {**cases["fan"], "status": "OK"}}},
                       {"schema": "old"}, {"bench": ""}, {"build": "path/to/build"}):
            with self.assertRaises(ValueError):
                wa.inspect({**form, **change})


class CliTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.file = self.root / "本地记录.json"

    def run_tool(self, *args, code=0):
        tool = Path(__file__).with_name("windows_acceptance.py").resolve()
        run = subprocess.run([sys.executable, "-B", str(tool), *args], cwd=self.root,
                             capture_output=True, encoding="cp1252",
                             env={**os.environ, "PYTHONIOENCODING": "cp1252"})
        self.assertEqual(run.returncode, code, run.stdout + run.stderr)
        self.assertNotIn("Traceback", run.stderr)
        return run.stdout + run.stderr

    def test_init_no_overwrite_then_read_only_check(self):
        args = ("init", self.file.name, "--bench", "W11-A", "--build", "test-only")
        self.run_tool(*args)
        original = self.file.read_bytes()
        self.assertIn("already exists", self.run_tool(*args, code=2))
        result = self.run_tool("check", self.file.name, code=1)
        self.assertIn("BLOCKED", result)
        self.assertIn("Untested: identity", result)
        self.assertEqual(self.file.read_bytes(), original)
        self.assertEqual(list(self.root.iterdir()), [self.file])

    def test_bom_complete_failed_and_unsupported_are_not_conflated(self):
        form = fixture()
        self.file.write_text(json.dumps(form, ensure_ascii=False), encoding="utf-8-sig")
        result = self.run_tool("check", self.file.name)
        self.assertIn("reported passed by the operator", result)
        self.assertIn("No hardware", result)
        self.assertNotIn("FIXTURE-0", result)
        form["environment"]["panel"] = "unverified"
        self.file.write_text(json.dumps(form), encoding="utf-8")
        self.assertIn("environment: panel", self.run_tool("check", self.file.name, code=1))
        form["cases"]["owner"]["status"] = wa.FAILED
        self.file.write_text(json.dumps(form), encoding="utf-8")
        self.assertIn("Failed: owner", self.run_tool("check", self.file.name, code=1))

    def test_invalid_json_duplicate_result_and_incomplete_claim(self):
        raw = json.dumps(fixture())
        for data, diagnostic in (("{", "line 1"), (raw.replace('"status":', '"status":"", "status":', 1), "duplicate"),
                                 (raw.replace('"FIXTURE-0"', '""'), "identity")):
            self.file.write_text(data, encoding="utf-8")
            self.assertIn(diagnostic, self.run_tool("check", self.file.name, code=2))

    def test_offline_replay_writes_separate_utf8_report_keeps_worksheet_and_never_overwrites(self):
        response = self.root / "private-input.json"
        fixture = status_fixture()
        fixture["state"].update(mock=True, demo=True)
        fixture["state"]["session_lock"] = {
            "blanked": True, "state": "unknown", "session_id": "private-session-fixture",
        }
        fixture["frame_timing"].pop("encode")
        response.write_text(json.dumps(fixture, ensure_ascii=False), encoding="utf-8")
        self.run_tool("init", "worksheet.json", "--bench", "W11-A", "--build", "test-only")
        worksheet = self.root / "worksheet.json"
        manual_before = worksheet.read_bytes()
        reply_before = response.read_bytes()
        args = ("sample", self.file.name, "--from-json", response.name)
        self.assertIn("Manual hardware acceptance not evaluated.", self.run_tool(*args))
        written = self.file.read_bytes()
        report = json.loads(written)
        self.assertEqual(report["schema"], ss.SCHEMA)
        self.assertEqual(report["source"], "replayed_reply")
        output = report["samples"][0]["snapshot"]["output"]
        self.assertEqual(output["mode"], "mock")
        self.assertIs(output["black"], False)
        self.assertIs(output["manual_black"], False)
        self.assertIs(output["session_blanked"], True)
        self.assertIs(output["effective_software_black"], True)
        self.assertIsNone(report["samples"][0]["snapshot"]["frame_timing"]["encode"])
        self.assertNotIn(b"private", written)
        self.assertIn("already exists", self.run_tool(*args, code=2))
        self.assertEqual(self.file.read_bytes(), written)
        self.assertEqual(worksheet.read_bytes(), manual_before)
        self.assertEqual(response.read_bytes(), reply_before)
        self.assertIn("BLOCKED", self.run_tool("check", worksheet.name, code=1))

    def test_offline_invalid_reply_gets_local_error_summary_and_bounds_are_enforced(self):
        response = self.root / "response.json"
        response.write_text("private-invalid-json", encoding="utf-8")
        self.run_tool("sample", self.file.name, "--from-json", response.name, "--samples", "2", code=2)
        self.run_tool("sample", self.file.name, "--daemon", "vk-daemon.exe", "--samples", "0", code=2)
        self.run_tool("sample", self.file.name, "--daemon", "vk-daemon.exe", "--interval", "11", code=2)
        self.assertFalse(self.file.exists())
        self.assertIn("unavailable", self.run_tool("sample", self.file.name, "--from-json", response.name, code=1))
        content = self.file.read_text(encoding="utf-8")
        self.assertEqual(json.loads(content)["samples"][0]["status"], "invalid_status")
        self.assertNotIn("private", content)

    def test_invalid_arguments_never_create_output(self):
        for name in ("report.txt", "report.json:extra.json"):
            self.run_tool("init", name, "--bench", "W11-A", "--build", "test-only", code=2)
        self.run_tool("init", self.file.name, "--bench", "bad/path", "--build", "test-only", code=2)
        self.assertFalse(list(self.root.iterdir()))


if __name__ == "__main__":
    unittest.main()
