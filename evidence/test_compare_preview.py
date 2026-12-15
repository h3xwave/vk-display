import copy
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

from measure_preview import binary_hashes, build_comparison, config_digest, sample_processes


def report(daemon_only=False):
    process = {"avg_cpu_pct_of_one_core": 2, "peak_working_set_bytes": 3 * 1024**2}
    daemon = {"actual_seconds": 2.1, "samples": 9, "logical_cpus": 4,
              "per_process": {"daemon": process}, "peak_combined_working_set_bytes": 3 * 1024**2}
    data = {
        "schema": 2,
        "platform": "linux",
        "mode": "isolated mock",
        "cpu_scope": "logical cores",
        "working_set": "Linux RSS",
        "latency_scope": "IPC to framebuffer",
        "latency_poll_ms": 5,
        "harness_sha256": "1" * 64,
        "workload_config_sha256": config_digest({"display": {"fps": 1}}),
        "binary_sha256": {"vk-daemon": "2" * 64},
        "settings": {"seconds": 2, "warmup": 1, "edits": 20, "daemon_only": daemon_only},
        "environment": {"context": "test-fixture", "build_profile": "release", "os_release": "fixture",
                        "architecture": "test", "logical_cpus": 4,
                        "display": "none" if daemon_only else "x11", "software_gl": False},
        "daemon_idle": daemon,
        "edit_to_observable_framebuffer": {"samples_ms": [2] * 20, "p95_ms": 2},
    }
    if not daemon_only:
        data["binary_sha256"]["vk-studio"] = "3" * 64
        data["studio_idle"] = {**daemon, "per_process": {"daemon": process, "studio": process}}
    return data


class Comparison(unittest.TestCase):
    def test_same_input_reports_signed_delta_with_limits(self):
        before = report()
        after = copy.deepcopy(before)
        after["binary_sha256"]["vk-studio"] = "4" * 64
        after["edit_to_observable_framebuffer"] = {"samples_ms": [1.5] * 20, "p95_ms": 1.5}
        output = build_comparison(before, after)
        self.assertIn("| IPC edit to shared framebuffer | p95 (ms) | 2.000 | 1.500 | -0.500 |", output)
        self.assertIn("not proof of host identity", output)
        self.assertIn("not a performance gate", output)
        self.assertIn("excludes user input, Studio painting, USB", output)
        self.assertIn("Recorded digests only", output)
        self.assertNotIn("repeatability", output)

    def test_different_mode_or_inputs_refused(self):
        before = report()
        cases = [
            (None, "platform", "win32", "binary SHA-256"),
            (None, "workload_config_sha256", "5" * 64, "workload_config_sha256"),
            (None, "harness_sha256", "6" * 64, "harness_sha256"),
            ("settings", "warmup", 5, "settings.warmup"),
            ("settings", "seconds", 60, "settings.seconds"),
            ("settings", "edits", 21, "settings.edits"),
            ("environment", "context", "other", "environment.context"),
            ("environment", "build_profile", "debug", "environment.build_profile"),
            ("environment", "display", "wayland", "environment.display"),
        ]
        for key, field, value, expected in cases:
            with self.subTest(key=key, field=field):
                after = copy.deepcopy(before)
                (after[key] if key else after)[field] = value
                with self.assertRaisesRegex(ValueError, expected):
                    build_comparison(before, after)
        with self.assertRaisesRegex(ValueError, "settings.daemon_only"):
            build_comparison(before, report(daemon_only=True))

    def test_legacy_missing_and_invalid_measurements_refused(self):
        before = report()
        for incoming, expected in (
            ({"schema": 1}, "expected schema 2"),
            ({**before, "environment": {**before["environment"], "context": None}}, "--context"),
            ({**before, "daemon_idle": {**before["daemon_idle"], "actual_seconds": float("nan")}}, "duration"),
            ({**before, "edit_to_observable_framebuffer": {"samples_ms": [2] * 20, "p95_ms": 3}}, "p95"),
        ):
            with self.assertRaisesRegex(ValueError, expected):
                build_comparison(before, incoming)
        after = copy.deepcopy(before)
        del after["studio_idle"]["per_process"]["studio"]
        with self.assertRaisesRegex(ValueError, "processes"):
            build_comparison(before, after)

    def test_partial_sampling_and_noninteger_counts_are_not_comparable(self):
        before = report()
        after = copy.deepcopy(before)
        after["studio_idle"]["actual_seconds"] = .03
        with self.assertRaisesRegex(ValueError, "shorter than requested"):
            build_comparison(before, after)
        after["studio_idle"]["actual_seconds"] = 2.0
        before["settings"]["seconds"] = after["settings"]["seconds"] = 2.0004
        output = build_comparison(before, after)
        self.assertIn("| studio_idle | Resource samples | 9 | 9 | +0 |", output)
        after["studio_idle"]["samples"] = 2.5
        with self.assertRaisesRegex(ValueError, "invalid resource sample count"):
            build_comparison(before, after)

    def test_cli_comparison_verifies_local_files_and_refuses_overwrite(self):
        tool = Path(__file__).with_name("measure_preview.py")
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            before, after = report(daemon_only=True), report(daemon_only=True)
            for name, data in (("before", before), ("after", after)):
                directory = root / name
                directory.mkdir()
                (directory / "vk-daemon").write_bytes(name.encode())
                data["binary_sha256"] = binary_hashes(directory, ("vk-daemon",))
                (root / (name + ".json")).write_text(json.dumps(data), encoding="utf-8")
            output = root / "comparison.md"
            command = [sys.executable, "-B", str(tool), "compare", "before.json", "after.json",
                       "--before-bin", "before", "--after-bin", "after", "--output", "comparison.md"]
            # A console without UTF-8 must still print the report.
            legacy_console = {**os.environ, "PYTHONIOENCODING": "cp1252"}
            run = subprocess.run(command, cwd=root, capture_output=True, encoding="utf-8",
                                 check=True, env=legacy_console)
            self.assertIn("Local binaries verified", run.stdout)
            self.assertIn("daemon only; no Studio window", run.stdout)
            self.assertTrue(run.stdout.isascii(), "report must print on consoles without UTF-8")
            self.assertEqual(run.stdout, output.read_text(encoding="utf-8"))
            run = subprocess.run(command, cwd=root, capture_output=True, encoding="utf-8")
            self.assertEqual(run.returncode, 2)
            self.assertIn("File exists", run.stderr)
            (root / "after" / "vk-daemon").write_bytes(b"tamper")
            run = subprocess.run(command, cwd=root, capture_output=True, encoding="utf-8")
            self.assertEqual(run.returncode, 2)
            self.assertIn("do not match the recorded", run.stderr)
            incomplete = json.loads((root / "after.json").read_text(encoding="utf-8"))
            del incomplete["environment"]["architecture"]
            (root / "after.json").write_text(json.dumps(incomplete), encoding="utf-8")
            run = subprocess.run(command, cwd=root, capture_output=True, encoding="utf-8")
            self.assertIn("incomplete report: missing 'architecture'", run.stderr)

    @unittest.skipUnless(sys.platform == "win32" or sys.platform.startswith("linux"), "platform")
    def test_live_resource_fixture_is_not_a_gui_measurement(self):
        # Only the resource sample is real. Latency values in report() are fixtures.
        a, b = report(daemon_only=True), report(daemon_only=True)
        proc = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(10)"])
        try:
            for data in (a, b):
                data["settings"]["seconds"] = 1
                phase = sample_processes({"daemon": proc}, 1)
                data["daemon_idle"] = phase
                data["environment"]["logical_cpus"] = phase["logical_cpus"]
        finally:
            proc.terminate()
            proc.wait(timeout=5)
        output = build_comparison(a, b)
        self.assertIn("daemon only; no Studio window", output)
        self.assertIn("same binaries", output)
        self.assertIn("daemon peak working set", output)
        self.assertNotIn("studio peak working set", output)


if __name__ == "__main__":
    unittest.main()
