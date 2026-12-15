#!/usr/bin/env python3
"""Observe existing processes only. A complete capture is not an acceptance result."""
import argparse
from contextlib import ExitStack
from datetime import datetime, timezone
import json
import ntpath
import os
from pathlib import Path, PureWindowsPath
import sys
import time

from measure_preview import WIN, counters


class Incomplete(Exception):
    def __init__(self, status, **details):
        self.fields = {"status": status, **details}


if WIN:
    from measure_preview import C, W, kernel

    kernel.WaitForSingleObject.argtypes = (W.HANDLE, W.DWORD)
    kernel.WaitForSingleObject.restype = W.DWORD
    kernel.GetProcessHandleCount.argtypes = (W.HANDLE, C.POINTER(W.DWORD))
    kernel.GetProcessHandleCount.restype = W.BOOL
    kernel.QueryUnbiasedInterruptTime.argtypes = (C.POINTER(C.c_ulonglong),)
    kernel.QueryUnbiasedInterruptTime.restype = W.BOOL

    def awake():
        # Unlike Windows' performance counter, this clock excludes suspend.
        ticks = C.c_ulonglong()
        if not kernel.QueryUnbiasedInterruptTime(C.byref(ticks)):
            raise Incomplete("clock_unavailable")
        return ticks.value / 10_000_000

    def bind(pid, stack):
        # Keep a reference to the original process, not a succession of PIDs.
        handle = kernel.OpenProcess(0x100400, False, pid)  # SYNCHRONIZE | PROCESS_QUERY_INFORMATION
        if not handle:
            raise C.WinError(C.get_last_error())
        stack.callback(kernel.CloseHandle, handle)

        def check():
            result = kernel.WaitForSingleObject(handle, 0)
            if result == 0:
                raise Incomplete("process_exited_or_missing")
            if result != 0x102:  # WAIT_TIMEOUT
                raise Incomplete("counter_unavailable")
            count = W.DWORD()
            if not kernel.GetProcessHandleCount(handle, C.byref(count)):
                raise C.WinError(C.get_last_error())
            return count.value

        return check
else:
    awake = time.monotonic

    def bind(pid, stack):
        path = Path(f"/proc/{pid}/stat")

        def start_tick():
            # Field 3 follows the last ')'; field 22 is the process start tick.
            fields = path.read_bytes().rsplit(b")", 1)[1].split()
            if fields[0] in (b"Z", b"X", b"x"):
                raise Incomplete("process_exited_or_missing")
            return int(fields[19])

        original = start_tick()

        def check():
            if start_tick() != original:
                raise Incomplete("pid_reused")
            return None  # Linux file descriptors are not Windows handles.

        return check


class Target:
    def __init__(self, pid):
        self.pid = pid
        self.check = None

    def read(self, stack):
        # Bracket the shared preview counters so a restart cannot mix samples.
        if self.check is None:
            self.check = bind(self.pid, stack)
        self.check()
        cpu, memory = counters(self)
        return {"total_cpu_seconds": cpu, "working_set_bytes": memory, "handles": self.check()}


def snapshot(targets, stack):
    row = {}
    for name, target in targets.items():
        try:
            row[name] = target.read(stack)
        except Incomplete as err:
            err.fields["process"] = name
            raise
        except (OSError, ValueError, IndexError) as err:
            if isinstance(err, (ProcessLookupError, FileNotFoundError)) or getattr(err, "winerror", None) == 87:
                status = "process_exited_or_missing"
            elif isinstance(err, PermissionError):
                status = "access_denied"
            else:
                status = "counter_unavailable"
            raise Incomplete(status, process=name) from err
    return row


def emit(output, record):
    print(json.dumps(record, allow_nan=False), file=output, flush=True)


def observations(targets, stack, seconds, interval):
    last = snapshot(targets, stack)
    start = previous = awake()
    previous_wall = time.time()
    yield 0, last
    # Absolute deadlines avoid cumulative drift. Include the end of a partial interval.
    for offset in range(interval, seconds + interval, interval):
        due = min(offset, seconds)
        while (delay := due - (awake() - start)) > 0:
            time.sleep(delay)
        row = snapshot(targets, stack)
        now, wall = awake(), time.time()
        gap, wall_gap = now - previous, wall - previous_wall
        if abs(wall_gap - gap) >= 1:
            raise Incomplete("sleep_or_clock_change", awake_gap_seconds=gap, wall_gap_seconds=wall_gap)
        if now - start - due > .5:
            raise Incomplete("sample_gap", awake_gap_seconds=gap, wall_gap_seconds=wall_gap)
        for name, item in row.items():
            if item["total_cpu_seconds"] < last[name]["total_cpu_seconds"]:
                raise Incomplete("cpu_counter_decreased", process=name)
        previous, previous_wall, last = now, wall, row
        yield now - start, row


def capture(output, targets, seconds, interval):
    cores = os.cpu_count()
    emit(output, {
        "kind": "header", "schema": "process-sample-v1", "platform": sys.platform,
        "started_utc": datetime.now(timezone.utc).isoformat(), "processes": list(targets),
        "requested_seconds": seconds, "interval_seconds": interval, "logical_cpus": cores,
        "scope": "User-selected roles; sampled Windows WS or Linux RSS. Shared pages can count twice. "
                 "No app identity, workload, device, responsiveness or latency verification.",
    })
    report = {"kind": "summary", "requested_seconds": seconds, "samples": 0,
              "actual_seconds": 0, "per_process": {}, "peak_combined_working_set_bytes": None}
    stats = report["per_process"]
    with ExitStack() as stack:
        try:
            for elapsed, row in observations(targets, stack, seconds, interval):
                if not report["samples"]:
                    first = row
                emit(output, {"kind": "sample", "elapsed_seconds": elapsed, "per_process": row})
                report["samples"] += 1
                report["actual_seconds"] = elapsed
                combined = sum(item["working_set_bytes"] for item in row.values())
                key = "peak_combined_working_set_bytes"
                report[key] = max(report[key] or 0, combined)
                for name, item in row.items():
                    stat = stats.setdefault(name, {})
                    for metric in ("working_set_bytes", "handles"):
                        value = item[metric]
                        stat.setdefault("first_" + metric, value)
                        stat["last_" + metric] = value
                        peak = "peak_" + metric
                        stat[peak] = max(stat.get(peak, value), value) if value is not None else None
                    cpu = item["total_cpu_seconds"] - first[name]["total_cpu_seconds"]
                    pct = 100 * cpu / elapsed if elapsed else None
                    stat["cpu_seconds"] = cpu
                    stat["avg_cpu_pct_of_one_core"] = pct
                    stat["avg_cpu_pct_of_host"] = pct / cores if elapsed and cores else None
            report["status"] = "complete"
        except Incomplete as err:
            report.update(err.fields)
        except KeyboardInterrupt:
            report["status"] = "interrupted"
    emit(output, report)
    return report


def local_output(value, windows):
    # Inspect the spelling only; never resolve, stat or open a rejected path.
    # A mapped drive, current directory or link may still be nonlocal.
    if not value.lower().endswith(".jsonl") or "\0" in value:
        return False
    if not windows:
        return Path(value).suffix.lower() == ".jsonl"
    if value.replace("/", "\\").startswith("\\\\"):
        return False  # UNC, extended paths and the Win32 device namespace.
    path = PureWindowsPath(value)
    if path.suffix.lower() != ".jsonl":
        return False
    parts = path.parts[1:] if path.anchor else path.parts
    for part in parts:
        if part == "..":
            continue
        # The fallback covers Python versions before ntpath.isreserved().
        if (any(ch in ':*?"<>|' or ord(ch) < 32 for ch in part)
                or part.endswith((" ", "."))
                or (ntpath.isreserved(part) if hasattr(ntpath, "isreserved")
                    else PureWindowsPath(part).is_reserved())):
            return False
    return True


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, epilog=(
        "Verify the PIDs yourself. Each run needs a new file. Read only the last summary: "
        "nonzero exit, missing summary or status other than complete means incomplete data. "
        "For strict continuity, stops on >0.5 s lateness, >=1 s wall/awake divergence, "
        "process loss or Ctrl+C. Use a known local directory, not a mapped drive or link."
    ))
    parser.add_argument("--daemon-pid", type=int, required=True, help="running daemon PID")
    parser.add_argument("--studio-pid", type=int, help="optional running Studio PID")
    parser.add_argument("--seconds", type=int, required=True, help="1-604800; 3600 for 1 h, 604800 for 7 days")
    parser.add_argument("--interval", type=int, default=1, help="sample every 1-60 s (default 1)")
    parser.add_argument("--output", required=True, help="new .jsonl file in a local directory; never append")
    args = parser.parse_args(argv)
    if not (WIN or sys.platform.startswith("linux")):
        parser.error("Windows or Linux required")
    pids = {"daemon": args.daemon_pid}
    if args.studio_pid is not None:
        pids["studio"] = args.studio_pid
    if len(set(pids.values())) != len(pids) or not all(0 < pid <= 0xffffffff for pid in pids.values()):
        parser.error("provide distinct positive process IDs in the 32-bit range")
    if not 1 <= args.seconds <= 604800 or not 1 <= args.interval <= min(args.seconds, 60):
        parser.error("use 1-604800 seconds and an interval of 1-60 seconds no longer than the run")
    if not local_output(args.output, WIN):
        parser.error("choose a new .jsonl file; Windows UNC, device and stream paths are not allowed")
    try:
        with Path(args.output).open("x", encoding="utf-8") as output:
            print(f"Sampling for {args.seconds}s. Ctrl+C ends early. This is not a release gate.",
                  file=sys.stderr, flush=True)
            report = capture(output, {name: Target(pid) for name, pid in pids.items()},
                             args.seconds, args.interval)
    except FileExistsError:
        parser.error("output already exists; choose a new file")
    except OSError:
        parser.error("cannot create or write output; check directory, permissions and free space")
    print(json.dumps(report, allow_nan=False))
    return 0 if report["status"] == "complete" else 1


if __name__ == "__main__":
    sys.exit(main())
