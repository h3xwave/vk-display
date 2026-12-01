import contextlib
import sys
import subprocess
import unittest

from measure_preview import COLORS, SEQUENCE, counters, eventually, first_pixel, measure_latency, p95


class MockEndpoint:
    def __init__(self):
        self.frame = bytearray(12)
        self.revision = 0

    def state(self):
        return {"revision": self.revision}

    def edit(self, previous, config):
        assert previous["revision"] == self.revision
        self.revision += 1
        SEQUENCE.pack_into(self.frame, 0, 2 * self.revision)
        self.frame[8:12] = bytes((*config["background"]["solid"], 255))
        return self.state()

    @contextlib.contextmanager
    def framebuffer(self):
        yield self.frame


class Measurement(unittest.TestCase):
    def test_p95_nearest_rank(self):
        self.assertEqual(p95(range(1, 21)), 19)
        self.assertEqual(p95(range(1, 41)), 38)

    def test_incomplete_frame_is_not_accepted(self):
        self.assertIsNone(first_pixel(bytearray(12)))
        self.assertIsNone(first_pixel(SEQUENCE.pack(1) + bytes((*COLORS[0], 255))))
        self.assertEqual(first_pixel(SEQUENCE.pack(2) + bytes((*COLORS[0], 255))),
                         bytes((*COLORS[0], 255)))

    def test_distinct_edits_are_measured(self):
        endpoint = MockEndpoint()
        observed = measure_latency(endpoint, 20, {"background": {}})
        self.assertEqual(endpoint.revision, 21)
        self.assertEqual(len(observed["samples_ms"]), 20)
        self.assertGreaterEqual(observed["p95_ms"], 0.)

    @unittest.skipUnless(sys.platform == "win32" or sys.platform.startswith("linux"), "platform")
    def test_own_process_has_working_set(self):
        proc = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(5)"])
        try:
            cpu, memory = eventually(lambda: stat if (stat := counters(proc))[1] else None, 2)
            self.assertGreater(memory, 0)
            self.assertGreaterEqual(cpu, 0)
        finally:
            proc.terminate()
            proc.wait(timeout=5)


if __name__ == "__main__":
    unittest.main()
