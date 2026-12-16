"""Read-only, allowlisted projection of vk-daemon's status reply."""

from datetime import datetime, timezone
import json
import re
import subprocess
import time


SCHEMA = "vk-display/status-snapshot/1"
MAX_SAMPLES, MAX_INTERVAL, STATUS_TIMEOUT = 20, 10, 5
CHECKS = ("usb", "bulk", "official", "descriptor")
LEVELS = ("pending", "ready", "attention", "blocked")
FAULTS = ("busy", "unavailable", "blocked", "cooldown", "worker_stopped")
USB_STAGES = {
    "等待初始化设备": "initializing",
    "正在连接设备": "connecting",
    "已取得设备使用权，正在检查设备": "checking",
    "设备已初始化，等待图像": "awaiting_image",
    "已发送到 MS9132": "submission_reported",
    "已暂停，恢复后将安全重连": "paused",
}


def fields(value):
    return value if isinstance(value, dict) else {}


def uint(value):
    return value if type(value) is int and 0 <= value < (1 << 64) else None


def counter(value):
    return value if type(value) in (int, float) and 0 <= value < (1 << 64) else None


def flag(value):
    return value if type(value) is bool else None


def match(value, pattern):
    return value if isinstance(value, str) and re.fullmatch(pattern, value, re.ASCII) else None


def stage(sample):
    sample = fields(sample)
    frame_no, elapsed_us = uint(sample.get("frame_no")), uint(sample.get("elapsed_us"))
    if frame_no is not None and elapsed_us is not None:
        return {"frame_no": frame_no, "elapsed_us": elapsed_us}
    return None


def usb_stage(device, mock_mode, fault):
    if mock_mode or not isinstance(device, str):
        return None
    if fault == "cooldown":
        if device.startswith("传输停止／冷却："):
            return "transfer_error_cooldown"
        if device.startswith("等待设备／冷却："):
            return "connect_error_cooldown"
    return USB_STAGES.get(device)


def summarize_reply(payload, instances):
    """Never place raw status, device/diagnostic text, or instance ID into the report."""
    try:
        reply = fields(json.loads(payload))
    except (ValueError, RecursionError):
        return "invalid_status", None
    if reply.get("ok") is False:
        return "status_rejected", None
    state = fields(reply.get("state"))
    if reply.get("ok") is not True or type(state.get("mock")) is not bool:
        return "invalid_status", None
    instance = state.get("instance")
    index = None
    if isinstance(instance, str) and instance:
        index = instances.setdefault(instance, len(instances) + 1)
    display = fields(fields(state.get("config")).get("display"))
    timing = reply.get("frame_timing")
    doctor = fields(state.get("doctor"))
    levels = fields(doctor.get("levels"))
    fault = state.get("device_fault")
    if fault is not None and fault not in FAULTS:
        fault = "unrecognized"
    diagnostic = state.get("diagnostic")
    paused = flag(state.get("paused"))
    manual_black = flag(state.get("black"))
    session_blanked = flag(fields(state.get("session_lock")).get("blanked"))
    sleep_blanked = flag(state.get("sleep_blanked"))
    # Older daemons omit sleep_blanked entirely; even when enabled, an
    # explicitly invalid value is not evidence of a clear sleep mask.
    no_sleep_mask = "sleep_blanked" not in state or sleep_blanked is False
    # A known software blackout control is not a pixel or panel readback.
    # After unlock, a paused output might still hold the black frame.
    effective_software_black = None
    if manual_black is True or session_blanked is True or sleep_blanked is True:
        effective_software_black = True
    elif manual_black is False and session_blanked is False and no_sleep_mask and paused is False:
        effective_software_black = False
    return "ok", {
        "instance_index": index,
        "daemon_version": match(state.get("daemon_version"), r"[0-9]+\.[0-9]+\.[0-9]+"),
        "daemon_build": match(state.get("daemon_build"), r"(?:[A-Fa-f0-9]{40}|[A-Fa-f0-9]{64})"),
        "output": {
            "mode": "mock" if state["mock"] else "usb_configured",
            "demo": flag(state.get("demo")),
            "usb_stage": usb_stage(state.get("device"), state["mock"], fault),
            "paused": paused,
            "black": manual_black,  # v1 compatibility: manual only
            "manual_black": manual_black,
            "session_blanked": session_blanked,
            "sleep_blanked": sleep_blanked,
            "effective_software_black": effective_software_black,
            "frame_no": uint(state.get("frame_no")),
            "new_frame_fps": counter(state.get("new_frame_fps")),
            "effective_fps": counter(state.get("effective_fps")),
        },
        "display": {
            "canvas_flip_180": flag(display.get("flip")),
            "configured_fps": uint(display.get("fps")),
        },
        "frame_timing": (
            {"render": stage(timing.get("render")), "encode": stage(timing.get("encode"))}
            if isinstance(timing, dict) else None
        ),
        "daemon_resources": {
            "working_set_bytes": uint(state.get("working_set")),
            "cpu_percent_machine": counter(state.get("cpu")),
        },
        "faults": {
            "device_fault": fault,
            "cooldown_ms": uint(state.get("cooldown_ms")),
            "descriptor_anomaly": flag(doctor.get("descriptor_anomaly")),
            "checks": {key: levels[key] for key in CHECKS if levels.get(key) in LEVELS},
            "diagnostic_present": isinstance(diagnostic, str) and bool(diagnostic),
        },
    }


def read_status(daemon, config, instances):
    command = [str(daemon), "ctl"]
    if config is not None:
        command.extend(["--config", str(config)])
    command.append("status")
    try:
        result = subprocess.run(command, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                stderr=subprocess.DEVNULL, timeout=STATUS_TIMEOUT, check=False)
    except subprocess.TimeoutExpired:
        return "status_timeout", None
    except OSError:
        return "status_could_not_start", None
    status, snapshot = summarize_reply(result.stdout, instances)
    if result.returncode and status != "status_rejected":
        return "status_unavailable", None
    return status, snapshot


def capture(read, count, interval, source):
    samples, instances = [], {}
    interrupted = False
    try:
        for index in range(count):
            if index:
                time.sleep(interval)
            outcome, snapshot = read(instances)
            samples.append({
                "captured_at_utc": datetime.now(timezone.utc).isoformat(timespec="milliseconds"),
                "status": outcome,
                "snapshot": snapshot,
            })
    except KeyboardInterrupt:
        interrupted = True
    successful = sum(sample["status"] == "ok" for sample in samples)
    outcome = "complete" if successful == count else "partial" if successful else "unavailable"
    return {
        "schema": SCHEMA,
        "source": source,
        "evidence_scope": "software_observations_only",
        "manual_acceptance": "not_evaluated",
        "result": "interrupted" if interrupted else outcome,
        "requested_samples": count,
        "interval_seconds": interval if interval else None,
        "successful_samples": successful,
        "samples": samples,
    }
