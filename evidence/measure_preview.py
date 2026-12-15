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
import platform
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
SECONDS_RANGE = (1, 7200)
WARMUP_RANGE = (0, 60)
EDITS_RANGE = (20, 500)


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
    last = start
    while last - start < seconds:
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


def environment(args):
    return {
        "context": args.context,
        "build_profile": args.build_profile,
        "os_release": platform.release(),
        "architecture": platform.machine(),
        "logical_cpus": os.cpu_count() or 1,
        "display": ("none" if args.daemon_only else "windows"
                    if WIN else "+".join(name for name, variable in
                    (("x11", "DISPLAY"), ("wayland", "WAYLAND_DISPLAY")) if os.getenv(variable))),
        "software_gl": os.getenv("LIBGL_ALWAYS_SOFTWARE", "").lower() in ("true", "1"),
    }


def binary_names(daemon_only, windows):
    names = ("vk-daemon",) if daemon_only else ("vk-daemon", "vk-studio")
    return tuple(name + (".exe" if windows else "") for name in names)


def binary_hashes(directory, names):
    return {name: hashlib.sha256((directory / name).read_bytes()).hexdigest() for name in names}


def config_digest(config):
    return hashlib.sha256(json.dumps(config, sort_keys=True, separators=(",", ":")).encode()).hexdigest()


def valid_digest(value):
    return isinstance(value, str) and re.fullmatch(r"[a-f0-9]{64}", value)


def finite(value, field, minimum=0):
    if type(value) not in (int, float) or not math.isfinite(value) or value < minimum:
        raise ValueError(f"invalid numeric value: {field}")
    return value


def valid_settings(seconds, warmup, edits):
    return (
        type(seconds) in (int, float) and SECONDS_RANGE[0] <= seconds <= SECONDS_RANGE[1]
        and type(warmup) in (int, float) and WARMUP_RANGE[0] <= warmup <= WARMUP_RANGE[1]
        and type(edits) is int and EDITS_RANGE[0] <= edits <= EDITS_RANGE[1]
    )


def compare_metadata(before, after):
    parity = {
        "settings": ("seconds", "warmup", "edits", "daemon_only"),
        "environment": ("context", "build_profile", "os_release", "architecture",
                        "logical_cpus", "display", "software_gl"),
    }
    for name, report in (("baseline", before), ("candidate", after)):
        if not isinstance(report, dict) or report.get("schema") != 2:
            raise ValueError(f"{name}: expected schema 2; resample using this version of the tool")
        settings, env = report["settings"], report["environment"]
        if not isinstance(env["context"], str) or not re.fullmatch(r"[A-Za-z0-9_-]{1,80}", env["context"]):
            raise ValueError(f"{name}: resample with the shared --context label for your test setup")
        if env["build_profile"] not in ("release", "debug"):
            raise ValueError(f"{name}: resample with --build-profile release or debug")
        if type(settings["daemon_only"]) is not bool or type(env["software_gl"]) is not bool:
            raise ValueError(f"{name}: invalid measurement mode")
        if not valid_settings(settings["seconds"], settings["warmup"], settings["edits"]):
            raise ValueError(f"{name}: sample seconds, warmup or edit count out of range")
        if settings["daemon_only"] and "studio_idle" in report:
            raise ValueError(f"{name}: daemon-only report contains Studio measurements")
        system = report["platform"]
        if system not in ("win32", "linux"):
            raise ValueError(f"{name}: unknown measurement platform")
        hashes = report["binary_sha256"]
        if (set(hashes) != set(binary_names(settings["daemon_only"], system == "win32"))
                or not all(valid_digest(value) for value in hashes.values())):
            raise ValueError(f"{name}: invalid binary SHA-256 inventory")
        for field in ("harness_sha256", "workload_config_sha256"):
            if not valid_digest(report[field]):
                raise ValueError(f"{name}: invalid {field}")
    for group, fields in parity.items():
        for field in fields:
            if before[group][field] is None or before[group][field] != after[group][field]:
                raise ValueError(f"different or missing {group}.{field}; resample with the same setup")
    for field in ("platform", "mode", "cpu_scope", "working_set", "latency_scope",
                  "latency_poll_ms", "harness_sha256", "workload_config_sha256"):
        if not before[field] or before[field] != after[field]:
            raise ValueError(f"different or missing {field}; resample with identical conditions")


def comparison_metrics(report):
    rows = {}
    phases = ("daemon_idle",) if report["settings"]["daemon_only"] else ("daemon_idle", "studio_idle")
    for phase in phases:
        section = report[phase]
        elapsed = finite(section["actual_seconds"], phase + ".duration", .001)
        # The sampler rounds recorded wall time to milliseconds. Allow that rounding,
        # but never compare a partial phase as if the requested window completed.
        requested = report["settings"]["seconds"]
        if requested - elapsed > .0005 + 1e-9:
            raise ValueError(f"{phase}: actual duration {elapsed:g}s is shorter than requested {requested:g}s")
        samples = section["samples"]
        if type(samples) is not int or samples < 2:
            raise ValueError(f"{phase}: invalid resource sample count")
        rows[phase, "Actual duration (s)"] = elapsed
        rows[phase, "Resource samples"] = samples
        if section["logical_cpus"] != report["environment"]["logical_cpus"]:
            raise ValueError(f"{phase}: processor count does not match the environment")
        processes = section["per_process"]
        expected = {"daemon"} if phase == "daemon_idle" else {"daemon", "studio"}
        if set(processes) != expected:
            raise ValueError(f"{phase}: missing or unexpected processes")
        for name, stats in sorted(processes.items()):
            rows[phase, f"{name} CPU (% of one core)"] = finite(
                stats["avg_cpu_pct_of_one_core"], f"{phase}.{name}.CPU")
            rows[phase, f"{name} peak working set (MiB)"] = finite(
                stats["peak_working_set_bytes"], f"{phase}.{name}.peak") / 1024**2
        rows[phase, "Combined peak working set (MiB)"] = finite(
            section["peak_combined_working_set_bytes"], phase + ".combined_peak") / 1024**2
    latency = report["edit_to_observable_framebuffer"]
    raw = latency["samples_ms"]
    if not isinstance(raw, list) or len(raw) != report["settings"]["edits"]:
        raise ValueError("latency sample count differs from the stated edit count")
    actual = p95([finite(value, "latency sample") for value in raw])
    if actual != finite(latency["p95_ms"], "p95"):
        raise ValueError("recorded p95 disagrees with raw latency samples")
    rows["IPC edit to shared framebuffer", "p95 (ms)"] = actual
    return rows


def build_comparison(before, after, builds=None):
    compare_metadata(before, after)
    old, new = comparison_metrics(before), comparison_metrics(after)
    pairs = (("Baseline", before), ("Candidate", after))
    if builds:
        for (name, report), directory in zip(pairs, builds):
            hashes = report["binary_sha256"]
            if binary_hashes(directory, hashes) != hashes:
                raise ValueError(f"{name}: local binaries do not match the recorded SHA-256 digests")
    mode = "daemon only; no Studio window" if before["settings"]["daemon_only"] else "daemon with Studio window"
    env, settings = before["environment"], before["settings"]
    lines = [
        "# Mock preview comparison",
        "",
        f"Declared setup: `{env['context']}`; {mode}.",
        f"Build profile: {env['build_profile']}; requested {settings['seconds']:g} s per phase, "
        f"{settings['warmup']:g} s warm-up, {settings['edits']} edits.",
        "Recorded conditions match. The label is a same-setup attestation, not proof of host identity.",
        "One pair of mock runs, not a performance gate. Compare several alternating runs before drawing conclusions.",
        "",
        "| Phase | Metric | Baseline | Candidate | Delta (candidate - baseline) |",
        "| --- | --- | ---: | ---: | ---: |",
    ]
    for (phase, label), a in old.items():
        b = new[phase, label]
        if label == "Resource samples":
            lines.append(f"| {phase} | {label} | {a:d} | {b:d} | {b - a:+d} |")
        else:
            lines.append(f"| {phase} | {label} | {a:.3f} | {b:.3f} | {b - a:+.3f} |")
    lines += ["", "CPU deltas are percentage points. Memory values are sampled peaks.",
              "Framebuffer p95 excludes user input, Studio painting, USB and the physical panel.", ""]
    if before["binary_sha256"] == after["binary_sha256"]:
        lines += ["Both reports identify the same binaries. This is repeatability, not a build change.", ""]
    lines += ["## Binary SHA-256", "",
              "Local binaries verified." if builds else "Recorded digests only; local binaries not supplied.", ""]
    for name, report in pairs:
        for binary, digest in sorted(report["binary_sha256"].items()):
            lines.append(f"- {name} `{binary}`: `{digest}`")
    return "\n".join(lines) + "\n"


def compare_main(argv):
    p = argparse.ArgumentParser(prog="measure_preview.py compare", description="Compare two mock reports.")
    p.add_argument("baseline", type=Path)
    p.add_argument("candidate", type=Path)
    p.add_argument("--before-bin", type=Path, help="verify baseline binaries against the recorded digests")
    p.add_argument("--after-bin", type=Path, help="verify candidate binaries against the recorded digests")
    p.add_argument("--output", type=Path, help="save Markdown to a new file")
    a = p.parse_args(argv)
    if (a.before_bin is None) != (a.after_bin is None):
        p.error("provide both --before-bin and --after-bin, or neither")
    try:
        before, after = (json.loads(p.read_text(encoding="utf-8")) for p in (a.baseline, a.candidate))
        report = build_comparison(before, after, (a.before_bin, a.after_bin) if a.before_bin else None)
        if a.output:
            with a.output.open("x", encoding="utf-8") as f:
                f.write(report)
    except KeyError as err:
        p.error(f"incomplete report: missing {err}")
    except (OSError, ValueError, TypeError, AttributeError, OverflowError) as err:
        p.error(str(err))
    print(report, end="")


def context_label(value):
    if not re.fullmatch(r"[A-Za-z0-9_-]{1,80}", value):
        raise argparse.ArgumentTypeError("use 1 to 80 letters, digits, dashes or underscores")
    return value


def main():
    if sys.argv[1:2] == ["compare"]:
        compare_main(sys.argv[2:])
        return
    p = argparse.ArgumentParser(
        description=__doc__, epilog="Compare existing reports with: measure_preview.py compare --help",
    )
    p.add_argument("--bin", required=True, type=Path, help="built vk-daemon and vk-studio directory")
    p.add_argument("--seconds", type=bounded_float, default=60, help="sample time for each phase")
    p.add_argument("--warmup", type=bounded_float, default=8, help="warm-up time per phase")
    p.add_argument("--edits", type=int, default=40, help="number of timed IPC edits")
    p.add_argument("--daemon-only", action="store_true", help="omit Studio's visible-window sample")
    p.add_argument("--context", type=context_label, help="same-setup label, required for later comparison")
    p.add_argument("--build-profile", choices=("release", "debug"), help="build profile, required for comparison")
    p.add_argument("--output", type=Path, help="save JSON to a new file")
    a = p.parse_args()
    if not valid_settings(a.seconds, a.warmup, a.edits):
        p.error("seconds range 1-7200, warmup range 0-60, edits range 20-500")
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

    hashes = binary_hashes(a.bin, binary_names(a.daemon_only, WIN))

    with tempfile.TemporaryDirectory(prefix="vk-measure-mock-") as local:
        root = Path(local)
        config_path = root / "config.toml"
        options = {"cwd": root, "stdout": subprocess.DEVNULL, "stderr": subprocess.DEVNULL}
        daemon = subprocess.Popen([daemon_path, "serve", "--demo", "--no-tray", "--config",
                                   config_path], **options)
        control = Control(root, daemon)
        studio = None
        reply = {
            "schema": 2,
            "platform": sys.platform,
            "binary_sha256": hashes,
            "harness_sha256": hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
            "environment": environment(a),
            "settings": {"seconds": a.seconds, "warmup": a.warmup, "edits": a.edits, "daemon_only": a.daemon_only},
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
            config = control.edit(state, config)["config"]
            reply["workload_config_sha256"] = config_digest(config)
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
