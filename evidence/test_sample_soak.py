import contextlib
import io
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

import sample_soak as soak


def sample(cpu, memory, handles=None):
    return {"total_cpu_seconds": cpu, "working_set_bytes": memory, "handles": handles}


class Clock:
    def __init__(self, late=0, skew=0):
        self.now = self.wall = 0
        self.late, self.skew = late, skew

    def sleep(self, seconds):
        self.now += seconds + self.late
        self.wall += seconds + self.late + self.skew

    def time(self):
        return self.wall


class Soak(unittest.TestCase):
    def fake_capture(self, rows, clock=None):
        clock = clock or Clock()
        out = io.StringIO()
        with patch.object(soak, "time", clock), patch.object(soak, "awake", lambda: clock.now), \
                patch.object(soak, "snapshot", side_effect=rows), patch.object(soak.os, "cpu_count", return_value=4):
            report = soak.capture(out, dict.fromkeys(rows[0]), 3, 2)
        records = [json.loads(line) for line in out.getvalue().splitlines()]
        self.assertEqual(records[0]["kind"], "header")
        self.assertEqual(records[-1], report)
        return records

    def test_combined_peak_uses_same_round_and_cpu_uses_actual_duration(self):
        records = self.fake_capture([
            {"daemon": sample(5, 10, 4), "studio": sample(0, 40, 3)},
            {"daemon": sample(5.5, 30, 9), "studio": sample(1, 10, 2)},
            {"daemon": sample(6.5, 15, 6), "studio": sample(2, 25, 5)},
        ])
        self.assertEqual([s["elapsed_seconds"] for s in records[1:-1]], [0, 2, 3])
        report = records[-1]
        self.assertEqual(report["status"], "complete")
        self.assertEqual(report["actual_seconds"], 3)
        self.assertEqual(report["peak_combined_working_set_bytes"], 50)
        daemon = report["per_process"]["daemon"]
        self.assertEqual(daemon["avg_cpu_pct_of_one_core"], 50)
        self.assertEqual(daemon["avg_cpu_pct_of_host"], 12.5)
        self.assertEqual(daemon["peak_working_set_bytes"], 30)
        self.assertEqual([daemon[key + "_handles"] for key in ("first", "peak", "last")], [4, 9, 6])

    def test_partial_windows_do_not_count_invalid_observations(self):
        first = {"daemon": sample(1, 12)}
        for clock, second, reason in (
            (Clock(late=.6), first, "sample_gap"),
            (Clock(skew=10), first, "sleep_or_clock_change"),
            (Clock(skew=-2), first, "sleep_or_clock_change"),
            (Clock(), {"daemon": sample(.9, 18)}, "cpu_counter_decreased"),
            (Clock(), KeyboardInterrupt(), "interrupted"),
        ):
            with self.subTest(reason=reason):
                report = self.fake_capture([first, second], clock)[-1]
                self.assertEqual(report["status"], reason)
                self.assertEqual(report["actual_seconds"], 0)
                self.assertEqual(report["samples"], 1)
                self.assertIsNone(report["per_process"]["daemon"]["avg_cpu_pct_of_host"])

    @unittest.skipUnless(sys.platform.startswith("linux"), "proc stat format")
    def test_pid_reuse_and_zombie_are_not_samples(self):
        stat = b"3 (fixture) with spaces) S " + b"0 " * 18 + b"100"
        for changed, reason in (
            (stat.replace(b"100", b"101"), "pid_reused"),
            (stat.replace(b" S ", b" Z "), "process_exited_or_missing"),
        ):
            with self.subTest(reason=reason), patch.object(Path, "read_bytes", side_effect=[stat, stat, changed]), \
                    patch.object(soak, "counters", return_value=(2, 1024)):
                report = soak.capture(io.StringIO(), {"daemon": soak.Target(3)}, 1, 1)
                self.assertEqual(report["status"], reason)
                self.assertEqual(report["samples"], 0)
                self.assertEqual(report["process"], "daemon")
                self.assertIsNone(report["peak_combined_working_set_bytes"])

    @unittest.skipUnless(soak.WIN or sys.platform.startswith("linux"), "supported platforms")
    def test_cli_requires_positive_distinct_pids_and_valid_intervals(self):
        with tempfile.TemporaryDirectory() as tmp, contextlib.redirect_stderr(io.StringIO()):
            path = Path(tmp) / "unused.jsonl"
            for args in ("--daemon-pid 0", "--daemon-pid 4294967297", "--daemon-pid 1 --studio-pid 1",
                         "--daemon-pid 1 --interval 0", "--daemon-pid 1 --interval 2"):
                with self.subTest(args=args), self.assertRaises(SystemExit) as exc:
                    soak.main([*args.split(), "--seconds", "1", "--output", str(path)])
                self.assertEqual(exc.exception.code, 2)
            self.assertFalse(path.exists())

    def test_output_validation_accepts_normal_windows_and_linux_names(self):
        for path in ("idle.jsonl", "./reports/idle.JSONL", r"C:\bench data\资源.jsonl", r"..\long-run.jsonl"):
            with self.subTest(path=path):
                self.assertTrue(soak.local_output(path, windows=True))
        self.assertTrue(soak.local_output("/tmp/idle.jsonl", windows=False))
        self.assertFalse(soak.local_output("idle.json", windows=False))

    def test_unsafe_output_is_rejected_before_opening_or_sampling(self):
        for path in (
            r"\\host\share\resource.jsonl", "//host/share/resource.jsonl",
            r"/\host/share/resource.jsonl", r"\\?\C:\resource.jsonl",
            r"\\?\UNC\host\share\resource.jsonl", r"\\.\pipe\resource.jsonl",
            r"reports\NUL.jsonl", r"reports\CONOUT$.JSONL", "reports/COM¹.jsonl",
            r"reports\AUX\resource.jsonl", r"reports\NUL .jsonl",
            r"C:\data\file:resource.jsonl", r"C:\data:stream\resource.jsonl",
            "report.txt", "report.jsonl/.", "report.jsonl ",
        ):
            with self.subTest(path=path):
                with patch.object(soak, "WIN", True), patch.object(Path, "open") as open_file, \
                        patch.object(soak, "capture") as capture, contextlib.redirect_stderr(io.StringIO()) as stderr, \
                        self.assertRaises(SystemExit) as exc:
                    soak.main(["--daemon-pid", "42", "--seconds", "1", "--output", path])
                self.assertEqual(exc.exception.code, 2)
                self.assertIn("choose a new .jsonl file", stderr.getvalue())
                open_file.assert_not_called()
                capture.assert_not_called()

    @unittest.skipUnless(soak.WIN or sys.platform.startswith("linux"), "supported platforms")
    def test_cli_failure_is_nonzero_and_redacts_error_details(self):
        with tempfile.TemporaryDirectory() as tmp, contextlib.redirect_stdout(io.StringIO()), \
                contextlib.redirect_stderr(io.StringIO()), patch.object(soak.Target, "read") as read:
            read.side_effect = PermissionError("fixture private data")
            path = Path(tmp) / "failed.jsonl"
            code = soak.main(["--daemon-pid", "42", "--seconds", "1", "--output", str(path)])
            self.assertEqual(code, 1)
            data = path.read_text(encoding="utf-8")
            self.assertNotIn("fixture private data", data)
            self.assertEqual(json.loads(data.splitlines()[-1])["status"], "access_denied")

    @unittest.skipUnless(soak.WIN or sys.platform.startswith("linux"), "supported platforms")
    def test_cli_observes_only_own_fixture_and_preserves_existing_output(self):
        tool = Path(__file__).with_name("sample_soak.py")
        child = subprocess.Popen([sys.executable, "-B", "-c", "import time; time.sleep(15)", "private-marker"])
        try:
            with tempfile.TemporaryDirectory() as tmp:
                path = Path(tmp) / "local.jsonl"
                args = [sys.executable, "-B", str(tool), "--daemon-pid", str(child.pid),
                        "--seconds", "1", "--output", str(path)]
                result = subprocess.run(args, capture_output=True, check=True, timeout=10)
                data = path.read_text(encoding="utf-8")
                self.assertNotIn("private-marker", data)
                self.assertNotIn('"pid"', data)
                report = json.loads(data.splitlines()[-1])
                self.assertEqual(report, json.loads(result.stdout))
                self.assertEqual(report["status"], "complete")
                self.assertEqual(report["samples"], 2)
                self.assertGreaterEqual(report["actual_seconds"], 1)
                self.assertLess(report["actual_seconds"], 2)
                stats = report["per_process"]["daemon"]
                self.assertGreater(stats["peak_working_set_bytes"], 0)
                self.assertEqual(stats["peak_handles"] is None, not soak.WIN)
                retry = subprocess.run(args, capture_output=True, timeout=10)
                self.assertEqual(retry.returncode, 2)
                self.assertEqual(data, path.read_text(encoding="utf-8"))
                self.assertIsNone(child.poll())
        finally:
            child.terminate()
            child.wait(timeout=5)


if __name__ == "__main__":
    unittest.main()
