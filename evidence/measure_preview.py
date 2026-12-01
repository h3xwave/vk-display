#!/usr/bin/env python3
"""Measure a temporary mock vk-display profile on Windows or Linux."""
import argparse
import copy
import errno
import hashlib
import json
import math
import mmap
import os
from pathlib import Path
import re
import socket
import struct
import subprocess
import sys
import tempfile
import time
from contextlib import contextmanager

WIN = sys.platform == "win32"
WORDS = struct.Struct("<I")
SEQUENCE = struct.Struct("<Q")
FRAME_SIZE = 8 + 960 * 360 * 4
# Two opaque backgrounds sufficiently far apart that unrelated sensor frames
# cannot satisfy the wait for either color at (0,0).
COLORS = ((21, 47, 91), (79, 28, 53))


def eventually(check, seconds, pause=.005):
    limit = time.monotonic() + seconds
    while time.monotonic() < limit:
        value = check()
        if value is not None:
            return value
        time.sleep(pause)
    raise TimeoutError("timed out awaiting the expected mock result")


if WIN:
    import ctypes as C
    from ctypes import wintypes as W
    import msvcrt

    kernel = C.WinDLL("kernel32", use_last_error=True)
    psapi = C.WinDLL("psapi", use_last_error=True)

    class ProcessMemory(C.Structure):
        _fields_ = [
            ("cb", W.DWORD), ("PageFaultCount", W.DWORD),
            *((name, C.c_size_t) for name in (
                "PeakWorkingSetSize", "WorkingSetSize", "QuotaPeakPagedPoolUsage",
                "QuotaPagedPoolUsage", "QuotaPeakNonPagedPoolUsage",
                "QuotaNonPagedPoolUsage", "PagefileUsage", "PeakPagefileUsage",
            )),
        ]

    kernel.OpenProcess.argtypes = (W.DWORD, W.BOOL, W.DWORD)
    kernel.OpenProcess.restype = W.HANDLE
    kernel.GetProcessTimes.argtypes = (W.HANDLE, *([C.POINTER(W.FILETIME)] * 4))
    kernel.GetProcessTimes.restype = W.BOOL
    kernel.CloseHandle.argtypes = (W.HANDLE,)
    kernel.CloseHandle.restype = W.BOOL
    psapi.GetProcessMemoryInfo.argtypes = (W.HANDLE, C.POINTER(ProcessMemory), W.DWORD)
    psapi.GetProcessMemoryInfo.restype = W.BOOL
    kernel.PeekNamedPipe.argtypes = (
        W.HANDLE, W.LPVOID, W.DWORD, C.POINTER(W.DWORD), C.POINTER(W.DWORD),
        C.POINTER(W.DWORD),
    )
    kernel.PeekNamedPipe.restype = W.BOOL

    def pipe_reader(conn, n):
        def available():
            size = W.DWORD()
            if not kernel.PeekNamedPipe(
                msvcrt.get_osfhandle(conn.fileno()), None, 0, None, C.byref(size), None,
            ):
                raise C.WinError(C.get_last_error())
            return size.value or None

        return conn.read(min(n, eventually(available, 2, .001)))

    def counters(proc):
        # PROCESS_QUERY_INFORMATION | PROCESS_VM_READ
        h = kernel.OpenProcess(0x410, False, proc.pid)
        if not h:
            raise C.WinError(C.get_last_error())
        try:
            stamp = [W.FILETIME() for _ in range(4)]
            mem = ProcessMemory(cb=C.sizeof(ProcessMemory))
            if not kernel.GetProcessTimes(h, *(C.byref(t) for t in stamp)):
                raise C.WinError(C.get_last_error())
            if not psapi.GetProcessMemoryInfo(h, C.byref(mem), mem.cb):
                raise C.WinError(C.get_last_error())
            cpu = sum((t.dwHighDateTime << 32) | t.dwLowDateTime for t in stamp[2:])
            return cpu / 10_000_000, mem.WorkingSetSize
        finally:
            kernel.CloseHandle(h)
else:
    def counters(proc):
        stat = Path(f"/proc/{proc.pid}/stat").read_text()
        # comm may contain spaces or parentheses; field 3 follows the last ')'.
        fields = stat[stat.rindex(")") + 2:].split()
        cpu = (int(fields[11]) + int(fields[12])) / os.sysconf("SC_CLK_TCK")
        rss = int(fields[21]) * os.sysconf("SC_PAGE_SIZE")
        return cpu, rss


def exact(read, n):
    buf = bytearray()
    while len(buf) < n:
        b = read(n - len(buf))
        if not b:
            raise EOFError("mock control response was cut short")
        buf.extend(b)
    return buf


class Control:
    def __init__(self, root, daemon):
        self.root, self.daemon = root, daemon
        self.key = None

    def request(self, op, **values):
        if self.daemon.poll() is not None:
            raise RuntimeError(f"mock daemon exited: {self.daemon.returncode}")
        if self.key is None:
            try:
                key = (self.root / "config.ipc-key").read_text()
            except FileNotFoundError as err:
                raise ConnectionError("mock key not initialized") from err
            if not re.fullmatch(r"[0-9a-f]{32}", key):
                raise ConnectionError("mock key not ready")
            self.key = key
        name = "vk_display_ctl_" + self.key
        payload = json.dumps({"key": self.key, "cmd": {"op": op, **values}}).encode()
        packet = WORDS.pack(len(payload)) + payload
        if WIN:
            def open_pipe():
                try:
                    return open(r"\\.\pipe" + "\\" + name, "r+b", buffering=0)
                except OSError as e:
                    if (getattr(e, "winerror", None) in (2, 231)
                            or e.errno in (errno.ENOENT, errno.EACCES, errno.EAGAIN)):
                        return None
                    raise
            with eventually(open_pipe, 2, .005) as conn:
                while packet:
                    sent = conn.write(packet[:256])
                    if not sent:
                        raise EOFError("mock control request was cut short")
                    packet = packet[sent:]
                reply = self.response(lambda n: pipe_reader(conn, n))
        else:
            with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as conn:
                conn.settimeout(2)
                conn.connect("\0" + name)
                conn.sendall(packet)
                reply = self.response(conn.recv)
        if not reply.get("ok"):
            raise RuntimeError(f"mock daemon rejected {op}")
        return reply

    @staticmethod
    def response(read):
        size = WORDS.unpack(exact(read, WORDS.size))[0]
        if size == 0 or size > 256 * 1024:
            raise ValueError("invalid mock control response size")
        return json.loads(exact(read, size))

    @contextmanager
    def framebuffer(self):
        frame_id = self.request("frame")["frame_id"]
        if not re.fullmatch(r"[0-9a-f]{32}", frame_id):
            raise ValueError("invalid mock mapping identity")
        if WIN:
            with mmap.mmap(
                -1, FRAME_SIZE, tagname="Local\\vk_display_fb_" + frame_id, access=mmap.ACCESS_READ,
            ) as view:
                yield view
        else:
            with (self.root / f"preview-{frame_id}.map").open("rb") as f:
                with mmap.mmap(f.fileno(), FRAME_SIZE, access=mmap.ACCESS_READ) as view:
                    yield view

    def state(self):
        state = self.request("state")["state"]
        if not state["mock"] or not state["demo"]:
            raise RuntimeError("not the isolated demo profile")
        return state

    def edit(self, state, config):
        return self.request(
            "update", instance=state["instance"], base=state["revision"], config=config,
        )["state"]


def first_pixel(buffer):
    number = SEQUENCE.unpack_from(buffer)[0]
    if not number or number % 2:
        return None
    pixel = buffer[8:12]
    if SEQUENCE.unpack_from(buffer)[0] == number:
        return pixel


def p95(values):
    return sorted(values)[math.ceil(len(values) * .95) - 1]


def sample_processes(processes, seconds):
    def read_all():
        now = time.monotonic()
        for name, proc in processes.items():
            if proc.poll() is not None:
                raise RuntimeError(f"{name} exited during resource sampling: {proc.returncode}")
        return now, {name: counters(proc) for name, proc in processes.items()}

    start, first = read_all()
    peak = {name: stat[1] for name, stat in first.items()}
    peak_total = sum(peak.values())
    samples = 1
    while time.monotonic() - start < seconds:
        time.sleep(min(.25, max(.001, seconds - (time.monotonic() - start))))
        last, end = read_all()
        peak_total = max(peak_total, sum(v[1] for v in end.values()))
        for name, detail in end.items():
            peak[name] = max(peak[name], detail[1])
        samples += 1
    cores = os.cpu_count() or 1
    return {
        "actual_seconds": round(last - start, 3),
        "samples": samples,
        "logical_cpus": cores,
        "per_process": {
            name: {
                "cpu_seconds": round(end[name][0] - first[name][0], 4),
                "avg_cpu_pct_of_one_core": round(
                    (end[name][0] - first[name][0]) / (last - start) * 100, 4,
                ),
                "avg_cpu_pct_of_host": round(
                    (end[name][0] - first[name][0]) / (last - start) / cores * 100, 4,
                ),
                "peak_working_set_bytes": peak[name],
            }
            for name in sorted(processes)
        },
        "peak_combined_working_set_bytes": peak_total,
    }


def measure_latency(control, edits, static_config):
    state = control.state()
    config = copy.deepcopy(static_config)
    config["background"]["solid"] = list(COLORS[-1])
    state = control.edit(state, config)
    with control.framebuffer() as view:
        eventually(lambda: True if first_pixel(view) == bytes((*COLORS[-1], 255)) else None, 2)
    values = []
    for i in range(edits):
        color = COLORS[i % 2]
        config["background"]["solid"] = list(color)
        expected = bytes((*color, 255))
        with control.framebuffer() as view:
            start = time.monotonic()
            state = control.edit(state, config)
            eventually(lambda: True if first_pixel(view) == expected else None, 2)
            values.append((time.monotonic() - start) * 1000)
    return {"samples_ms": [round(x, 2) for x in values], "p95_ms": round(p95(values), 2)}


def bounded_float(s):
    v = float(s)
    if not math.isfinite(v):
        raise argparse.ArgumentTypeError("must be finite")
    return v


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--bin", required=True, type=Path, help="built vk-daemon and vk-studio directory")
    p.add_argument("--seconds", type=bounded_float, default=60, help="sample time for each phase")
    p.add_argument("--warmup", type=bounded_float, default=8, help="warm-up time per phase")
    p.add_argument("--edits", type=int, default=40, help="number of timed IPC edits")
    p.add_argument("--daemon-only", action="store_true", help="omit Studio's visible-window sample")
    p.add_argument("--output", type=Path, help="save JSON to a new file")
    a = p.parse_args()
    if not (1 <= a.seconds <= 7200 and 0 <= a.warmup <= 60 and 20 <= a.edits <= 500):
        p.error("seconds range 1–7200, warmup range 0–60, edits range 20–500")
    if not (WIN or sys.platform.startswith("linux")):
        p.error("Windows or Linux required")
    daemon_name = "vk-daemon.exe" if WIN else "vk-daemon"
    studio_name = "vk-studio.exe" if WIN else "vk-studio"
    daemon_path = (a.bin / daemon_name).resolve()
    studio_path = (a.bin / studio_name).resolve()
    if not daemon_path.is_file() or (not a.daemon_only and not studio_path.is_file()):
        p.error("cannot find the requested compiled executables")
    if not a.daemon_only and not WIN and not (os.getenv("DISPLAY") or os.getenv("WAYLAND_DISPLAY")):
        p.error("Studio mode needs an active graphical desktop (e.g. use xvfb-run on Linux)")

    binaries = [daemon_path] if a.daemon_only else [daemon_path, studio_path]
    hashes = {p.name: hashlib.sha256(p.read_bytes()).hexdigest() for p in binaries}

    with tempfile.TemporaryDirectory(prefix="vk-measure-mock-") as local:
        root = Path(local)
        config_path = root / "config.toml"
        options = {"cwd": root, "stdout": subprocess.DEVNULL, "stderr": subprocess.DEVNULL}
        daemon = subprocess.Popen([daemon_path, "serve", "--demo", "--no-tray", "--config",
                                   config_path], **options)
        control = Control(root, daemon)
        studio = None
        reply = {
            "schema": 1,
            "platform": sys.platform,
            "binary_sha256": hashes,
            "mode": "isolated demo; no USB or tray; static 1 FPS",
            "cpu_scope": "logical-CPU denominator; see also one-core percentage",
            "working_set": "sampled Windows WS / Linux RSS bytes; summed WS can count shared pages twice",
            "latency_scope": "test-client IPC edit to observed RGBA mmap; excludes user input, desktop paint and USB",
            "latency_poll_ms": 5,
        }
        try:
            def ready():
                try:
                    return control.state()
                except (ConnectionError, TimeoutError):
                    return None

            state = eventually(ready, 8, .05)
            config = state["config"]
            config["display"].update(fps=1, dirty_check=True, flip=False)
            config["background"].update(path="", effect="off", dim=0)
            control.edit(state, config)
            time.sleep(a.warmup)
            reply["daemon_idle"] = sample_processes({"daemon": daemon}, a.seconds)
            if not a.daemon_only:
                studio = subprocess.Popen([studio_path, "--config", config_path], **options)
                time.sleep(a.warmup)
                reply["studio_idle"] = sample_processes(
                    {"daemon": daemon, "studio": studio}, a.seconds,
                )
            reply["edit_to_observable_framebuffer"] = measure_latency(control, a.edits, config)
        finally:
            if studio is not None and studio.poll() is None:
                studio.terminate()
                studio.wait(timeout=5)
            if daemon.poll() is None:
                try:
                    control.request("quit")
                    daemon.wait(timeout=5)
                except (OSError, EOFError, RuntimeError, subprocess.TimeoutExpired):
                    daemon.terminate()
                    daemon.wait(timeout=5)

    rendered = json.dumps(reply, ensure_ascii=False, indent=2) + "\n"
    if a.output:
        with a.output.open("x", encoding="utf-8") as f:
            f.write(rendered)
    print(rendered, end="")


if __name__ == "__main__":
    main()
