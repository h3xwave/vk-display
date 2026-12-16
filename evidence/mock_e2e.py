#!/usr/bin/env python3
"""Drive two real processes. Linux's abstract Unix socket and file mmap are used."""
import argparse
import hashlib
import json
import mmap
import shutil
import sys
import os
from pathlib import Path
import socket
import struct
import subprocess
import tempfile
import time
import tomllib
import zlib

p = argparse.ArgumentParser()
p.add_argument("--bin", required=True, type=Path)
p.add_argument("--evidence", type=Path)
p.add_argument("--gui", action="store_true")
p.add_argument("--daemon-only", action="store_true")
p.add_argument("--boot-only", action="store_true", help="only verify isolated boot mode; never opens a control socket")
p.add_argument("--portable", action="store_true", help="stage the binaries and verify a portable-profile restart")
a = p.parse_args()
bin_dir = a.bin.resolve()
win = sys.platform == "win32"
suffix = ".exe" if win else ""
daemon, studio = bin_dir / ("vk-daemon"+suffix), bin_dir / ("vk-studio"+suffix)
ev = a.evidence.resolve() if a.evidence else None
if ev:
    ev.mkdir(parents=True, exist_ok=True)

# The privileged-task executable profile must never expose Studio's control endpoint.
# This check runs as the CI user with no devices and registers no scheduled task.
with tempfile.TemporaryDirectory(prefix="vk-boot-isolated-") as boot_root:
    boot_root=Path(boot_root)
    boot_config=boot_root/"boot.toml"
    boot_config.write_text("intentionally invalid; boot mode must not import settings")
    boot=subprocess.Popen([daemon,"serve","--boot-profile","--no-tray","--config",boot_config],
                          stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        for _ in range(100):
            if list((boot_root/"logs").glob("*.log")):
                break
            assert boot.poll() is None, "isolated boot profile exited unexpectedly"
            time.sleep(.03)
        assert list((boot_root/"logs").glob("*.log")), "isolated boot profile did not enter run loop"
        assert not list(boot_root.glob("*.ipc-key"))
        denied=subprocess.run([daemon,"ctl","--config",boot_config,"status"],capture_output=True,timeout=4)
        assert denied.returncode!=0
    finally:
        if boot.poll() is None:
            boot.terminate()
            boot.wait(timeout=5)
    print("protected boot mode: no imported config, tray or Studio IPC: PASS")
if a.boot_only:
    sys.exit(0)

with tempfile.TemporaryDirectory(prefix="vk-e2e-") as d:
    d = Path(d)
    cfg = d / "config.toml"
    config_args = ["--config", cfg]
    if a.portable:
        for binary in ((daemon,) if a.daemon_only else (daemon, studio)):
            shutil.copy2(binary, d / binary.name)
        daemon, studio = d / daemon.name, d / studio.name
        (d / "portable.flag").touch()
        config_args = []
    trace = d / "daemon-stderr.log"
    trace_file = trace.open("wb")
    def start():
        return subprocess.Popen([daemon, "serve", "--demo", "--no-tray", *config_args],
                                env={**os.environ, "VK_DISPLAY_MOCK_TRACE":"1"},
                                stdout=subprocess.DEVNULL, stderr=trace_file)
    def wait_ready(proc):
        for _ in range(100):
            result = subprocess.run([daemon,"ctl",*config_args,"status"],capture_output=True,timeout=5)
            if result.returncode == 0:
                break
            if proc.poll() is not None:
                raise RuntimeError(trace.read_text(errors="replace"))
            time.sleep(.04)
        else:
            raise RuntimeError("daemon not ready: " + result.stderr.decode() + "\n" + trace.read_text(errors="replace")[-3500:])
    proc = start()
    try:
        wait_ready(proc)
        # Synthetic IPC only: no TCP or USB.
        key = cfg.with_suffix(".ipc-key").read_text()
        path = (r"\\.\pipe" + "\\" if win else "\0") + "vk_display_ctl_" + key
        def exact(conn, n):
            buf = bytearray()
            while len(buf) != n:
                b = (conn.read if win else conn.recv)(n-len(buf))
                if not b:
                    raise EOFError("incomplete IPC response")
                buf.extend(b)
            return buf
        def connect():
            if win:
                for i in range(15):
                    try:
                        return open(path,"r+b",buffering=0)
                    except OSError:
                        if i == 14:
                            raise
                        time.sleep(.02)
            conn = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            conn.settimeout(2.0)
            conn.connect(path)
            return conn
        def send_command(conn, op, **fields):
            obj = json.dumps({"key": key, "cmd": {"op":op, **fields}}).encode()
            pkt = struct.pack("<I",len(obj))+obj
            if win:
                while pkt:
                    written = conn.write(pkt)
                    assert written
                    pkt = pkt[written:]
            else:
                conn.sendall(pkt)
        def response(conn):
            length = struct.unpack("<I", exact(conn,4))[0]
            return json.loads(exact(conn,length))
        def request(op, **fields):
            with connect() as conn:
                send_command(conn, op, **fields)
                return response(conn)
        def state():
            return request("state")["state"]
        def wait_until(check, sleep=.025, limit=5.0):
            now=time.monotonic()
            while time.monotonic()-now<limit:
                val=check()
                if val:
                    return val
                time.sleep(sleep)
            raise AssertionError("condition timed out")
        wait_until(lambda: state()["reading"]["gpu_pct"] is not None)
        base=state()
        assert base["mock"] and base["reading"]["ram_total"] == 32*(1<<30)
        assert base["doctor"]["levels"] == dict.fromkeys(("usb","bulk","official","descriptor"),"pending")
        sensors = request("sensor_page", offset=0)["sensors"]
        assert sensors["total"] >= 12 and sensors["offset"] == 0
        assert all(row["source"] == "演示" for row in sensors["rows"])
        assert base["reading"]["disk_read_bps"] == 6_291_456
        assert base["reading"]["disk_write_bps"] == 1_572_864
        assert base["reading"]["run_sensor_extrema"] == {
            "cpu_temp": {"min": 54, "max": 54}, "cpu_watts": {"min": 47, "max": 47},
            "gpu_temp": {"min": 58, "max": 58}, "gpu_watts": {"min": 137, "max": 137},
        }
        assert "cpu_origin" not in base["reading"] and "gpu_origin" not in base["reading"]
        disk_rows = {
            row["name"]: (row["value"], row["unit"])
            for row in sensors["rows"] if row["group"] == "物理磁盘合计"
        }
        assert disk_rows == {"读取速率": ("6291456", "B/s"), "写入速率": ("1572864", "B/s")}
        assert request("sensor_page", offset=999999)["sensors"]["offset"] == 0
        print("service discovery, mock sensor snapshot and status: PASS")

        config=base["config"]
        config["sensor"]["interval_ms"]=5000
        config["cards"]=[{"metric":"music","span":2,"accent":[255,110,172,255]},
                         {"metric":"memory","span":1,"accent":[114,228,169,255]}]
        config["cards"][1].update(border=[31,81,171,255],progress=[25,190,239,255],
                                  highlight=[240,204,88,200])
        config["display"]["flip"]=True
        gradient_colors = [[23, 61, 137], [192, 119, 47]]
        linear = {"kind": "linear", "colors": gradient_colors,
                  "start": [250, 500], "end": [750, 500]}
        radial = {"kind": "radial", "colors": gradient_colors,
                  "center": [0, 0], "radius": 400}
        config["background"].update(gradient=linear, dim=0, effect="off")
        config["presets"][0]["visual"]={
            "background": {**config["background"], "gradient": radial, "dim": 42, "effect": "stars"},
            "flip": True,
        }
        change=time.monotonic()
        ok=request("update",instance=base["instance"],base=base["revision"],config=config)
        assert ok["ok"] and not ok["state"]["persisted"]
        assert not request("update",instance=base["instance"],base=base["revision"],config=config)["ok"]
        assert not request("update",instance="old_instance",base=ok["state"]["revision"],config=config)["ok"]
        invalid=json.loads(json.dumps(config))
        invalid["cards"][0]["span"]=99
        assert not request("update",instance=base["instance"],base=ok["state"]["revision"],config=invalid)["ok"]
        fresh=wait_until(lambda: state()["frame_no"] > base["frame_no"])
        print(f"config hot update, stale/invalid edit rejection: PASS (new frame within {(time.monotonic()-change)*1000:.1f} ms in this sample)")
        wait_until(lambda: cfg.exists() and state()["persisted"])
        with cfg.open("rb") as f:
            saved=tomllib.load(f)
        assert saved["cards"]==config["cards"] and saved["display"]["flip"]
        assert saved["background"]["gradient"] == linear
        assert saved["presets"][0]["visual"]==config["presets"][0]["visual"]
        assert not list(d.glob(".vk-*.tmp"))
        print("debounced TOML save and atomic replace: PASS")

        def snap(name, output=False):
            out=d/name
            if not a.daemon_only and not output:
                subprocess.run([studio,*config_args,"--snapshot",out],check=True,timeout=10)
                data=out.read_bytes()
                assert data[:2]==b"BM" and struct.unpack_from("<ii",data,18)==(960,360)
                return data[54:]
            frame=request("output_frame" if output else "frame")
            assert frame["ok"] and frame["frame_id"]
            path=d/f'preview-{frame["frame_id"]}.map'
            size=8+960*360*4
            if win:
                with mmap.mmap(-1,size,tagname="Local\\vk_display_fb_"+frame["frame_id"],access=mmap.ACCESS_READ) as m:
                    data=m[:]
            else:
                data=path.read_bytes()
            assert len(data)==size
            assert (seq:=struct.unpack_from("<Q",data)[0]) != 0 and seq % 2 == 0
            return bytes(x for i,x in enumerate(data[8:]) if i%4!=3)

        def rgb(data, x, y):
            if a.daemon_only:  # the synthetic mmap is top-down RGB
                offset = (y * 960 + x) * 3
                return list(data[offset:offset+3])
            offset = ((359-y) * 960 + x) * 3  # Studio's BMP is bottom-up BGR
            return list(data[offset:offset+3][::-1])

        line_frame = snap("linear.bmp")
        assert rgb(line_frame, 0, 0) == gradient_colors[1]  # output is rotated 180°
        assert rgb(line_frame, 959, 0) == gradient_colors[0]

        # Exercise the user-facing ctl path and the actual shared output without USB.
        before_banner = state()
        baseline_pixel = rgb(line_frame, 560, 315)
        notify = subprocess.run(
            [daemon, "ctl", *config_args, "banner", "Local build finished"],
            check=True, capture_output=True, timeout=5,
        )
        receipt = json.loads(notify.stdout.decode("utf-8"))
        assert receipt["ok"] and receipt["state"] is None and receipt["frame_id"] is None
        assert b"Local build finished" not in notify.stdout

        def banner_pixel():
            # Real Studio snapshots are exclusive-create. Each probe gets a new path.
            with tempfile.TemporaryDirectory(dir=d, prefix="banner-pixel-") as sample:
                return rgb(snap(Path(sample) / "probe.bmp"), 560, 315)

        def show_banner(text):
            current = state()
            return request("show_banner", instance=current["instance"],
                           base=current["revision"], text=text)["ok"]

        capsule = [18, 28, 47]
        wait_until(lambda: banner_pixel() == capsule, sleep=.05)
        assert not request("show_banner", instance=before_banner["instance"],
                           base=before_banner["revision"] - 1, text="stale request")["ok"]
        wait_until(lambda: banner_pixel() == baseline_pixel, sleep=.05)
        assert state()["revision"] == before_banner["revision"]

        assert show_banner("Active during pause")
        wait_until(lambda: banner_pixel() == capsule, sleep=.05)
        assert request("pause")["ok"] and not show_banner("paused request")
        frozen_rgb = snap("banner-frozen.bmp", output=True)  # raw top-down RGB
        pixel_at = (315 * 960 + 560) * 3
        assert list(frozen_rgb[pixel_at:pixel_at+3]) == capsule, "pause preserves the actual frozen pixels"
        assert request("resume")["ok"]
        wait_until(lambda: banner_pixel() == baseline_pixel, sleep=.05)

        assert show_banner("Active before black")
        wait_until(lambda: banner_pixel() == capsule, sleep=.05)
        black = request("black")["state"]
        wait_until(lambda: state()["frame_no"] > black["frame_no"])
        assert not show_banner("manual black request")
        assert not any(snap("banner-manual-black.bmp", output=True))
        assert request("resume")["ok"]
        wait_until(lambda: banner_pixel() == baseline_pixel, sleep=.05)
        assert state()["revision"] == before_banner["revision"]
        print("local ctl banner affects the live frame, expires without edits, and never replays: PASS")

        original = state()
        colored_config = json.loads(json.dumps(config))
        colored_config["display"]["color"] = {"contrast_pct": 75, "gamma_pct": 150}
        assert request("update", instance=original["instance"], base=original["revision"],
                       config=colored_config)["ok"]
        wait_until(lambda: state()["frame_no"] > original["frame_no"])
        corrected = snap("output-color.bmp")
        assert rgb(corrected, 0, 0) == [199, 155, 105]
        assert rgb(corrected, 959, 0) == [85, 115, 167]
        assert state()["config"]["display"]["color"] == colored_config["display"]["color"]

        local = time.localtime()
        now_minutes = local.tm_hour * 60 + local.tm_min
        start_hour, start_minute = divmod((now_minutes - 120) % (24 * 60), 60)
        end_hour, end_minute = divmod((now_minutes + 120) % (24 * 60), 60)
        colored_config["display"]["night_dimming"] = {
            "enabled": True, "start_hour": start_hour, "start_minute": start_minute,
            "end_hour": end_hour, "end_minute": end_minute, "brightness_pct": 50,
        }
        original = state()
        assert request("update", instance=original["instance"], base=original["revision"],
                       config=colored_config)["ok"]
        wait_until(lambda: state()["frame_no"] > original["frame_no"])
        night = snap("output-night.bmp")
        assert rgb(night, 0, 0) == [100, 78, 53]
        assert rgb(night, 959, 0) == [43, 58, 84]
        assert state()["config"]["display"]["night_dimming"] == colored_config["display"]["night_dimming"]

        def signal_session(locked):
            assert request("simulate_session_lock", locked=locked)["ok"]
            return wait_until(lambda: state()["session_lock"]["blanked"] == locked)

        # A freshly started demo has not yet delivered any lock/unlock state.
        # Enabling the policy without reliable evidence must not expose a frame.
        assert state()["session_lock"]["state"] == "unknown"
        assert not state()["session_lock"]["blanked"]
        night_baseline = rgb(night, 560, 315)
        assert show_banner("Active before unknown lock policy")
        wait_until(lambda: banner_pixel() != night_baseline, sleep=.05)
        lock_config = json.loads(json.dumps(colored_config))
        lock_config["display"]["blank_on_lock"] = True
        original = state()
        assert request("update", instance=original["instance"], base=original["revision"],
                       config=lock_config)["ok"]
        wait_until(lambda: state()["persisted"])
        wait_until(lambda: state()["session_lock"]["blanked"])
        assert state()["session_lock"]["state"] == "unknown"
        assert not any(snap("session-state-unknown.bmp", output=True))
        assert not show_banner("unconfirmed session request")
        pending_frame = state()["frame_no"]
        signal_session(False)
        wait_until(lambda: state()["frame_no"] > pending_frame)
        assert rgb(snap("session-state-confirmed.bmp"), 0, 0) == [100, 78, 53]
        assert banner_pixel() == night_baseline, "pending unknown-session banner must not replay"
        assert show_banner("Active before confirmed lock")
        wait_until(lambda: banner_pixel() != night_baseline, sleep=.05)
        saved_lock_config = cfg.read_bytes()
        saved_lock_revision = state()["revision"]
        prior_frame = state()["frame_no"]
        signal_session(True)
        wait_until(lambda: state()["frame_no"] > prior_frame)
        assert not any(snap("session-lock.bmp", output=True))
        assert not show_banner("locked session request")
        automatic_frame = state()["frame_no"]
        assert not state()["black"] and not state()["paused"]
        time.sleep(.25)
        assert state()["frame_no"] == automatic_frame
        signal_session(False)
        wait_until(lambda: state()["frame_no"] > automatic_frame)
        assert rgb(snap("session-unlocked.bmp"), 0, 0) == [100, 78, 53]
        assert banner_pixel() == night_baseline, "locked banner must not replay"
        assert cfg.read_bytes() == saved_lock_config and state()["revision"] == saved_lock_revision

        assert request("pause")["state"]["paused"]
        assert list(snap("session-before-lock-paused.bmp", output=True)[:3]) == [100, 78, 53]
        prior_frame = state()["frame_no"]
        signal_session(True)
        wait_until(lambda: state()["frame_no"] > prior_frame)
        assert not any(snap("session-lock-while-paused.bmp", output=True))
        signal_session(False)
        assert state()["paused"] and not state()["black"]
        assert not any(snap("session-unlocked-still-paused.bmp", output=True))
        paused_frame = state()["frame_no"]
        # Both requests are already connected before either command is sent.
        with connect() as resuming, connect() as pausing:
            send_command(resuming, "resume")
            send_command(pausing, "pause")
            early_resume = response(resuming)
            kept_pause = response(pausing)
        assert early_resume["ok"] and kept_pause["ok"]
        for result in (early_resume, kept_pause):
            assert result["state"]["paused"] and result["state"]["frame_no"] == paused_frame
        assert not any(snap("session-resume-cancelled.bmp", output=True))
        assert state()["frame_no"] == paused_frame

        resumed = request("resume")
        assert resumed["ok"] and resumed["state"]["paused"]
        resume_frame = resumed["state"]["frame_no"]
        fresh = wait_until(lambda: result if (result := state())["frame_no"] > resume_frame else None)
        assert not fresh["paused"] and fresh["frame_no"] == resume_frame + 1
        assert list(snap("session-unlocked-manually-resumed.bmp", output=True)[:3]) == [100, 78, 53]

        # A 75% contrast curve lifts ordinary source black; explicit blackout must bypass it.
        black = request("black")["state"]
        wait_until(lambda: state()["frame_no"] > black["frame_no"])
        assert not any(snap("output-color-black.bmp"))
        assert state()["black"]
        signal_session(True)
        black = state()
        assert request("update", instance=black["instance"], base=black["revision"], config=config)["ok"]
        wait_until(lambda: not state()["session_lock"]["blanked"])
        assert state()["session_lock"]["state"] == "locked"
        assert state()["black"], "disabling the lock policy must not undo manual clear"
        assert not any(snap("session-option-off-while-black.bmp", output=True))
        resumed = request("resume")["state"]
        wait_until(lambda: state()["frame_no"] > resumed["frame_no"])
        neutral = snap("output-color-reset.bmp")
        assert rgb(neutral, 0, 0) == gradient_colors[1]
        assert rgb(neutral, 959, 0) == gradient_colors[0]
        print("color/night output and opt-in session masking preserve orientation, manual controls and clear black: PASS")

        # Only demo IPC, never a Windows/system sleep action or hardware access.
        def signal_sleep(suspended, masked):
            assert request("simulate_system_sleep", suspended=suspended)["ok"]
            wait_until(lambda: state().get("sleep_blanked") is masked)

        assert not state()["config"]["display"].get("blank_on_sleep", False)
        signal_sleep(True, False)
        assert list(snap("sleep-default-off.bmp", output=True)[:3]) == gradient_colors[1]
        signal_sleep(False, False)
        assert request("simulate_session_lock", locked=False)["ok"]
        wait_until(lambda: state()["session_lock"]["state"] == "unlocked")
        original = state()
        sleep_config = json.loads(json.dumps(original["config"]))
        sleep_config["display"]["blank_on_sleep"] = True
        sleep_config["display"]["blank_on_lock"] = True
        assert request("update", instance=original["instance"], base=original["revision"],
                       config=sleep_config)["ok"]
        wait_until(lambda: state()["persisted"])
        original = state()
        original_bytes = cfg.read_bytes()
        signal_sleep(True, True)
        assert not state()["black"] and not state()["paused"]
        assert not any(snap("sleep-masked.bmp", output=True))
        assert not show_banner("simulated sleep must reject a banner")
        stopped_frame = state()["frame_no"]
        time.sleep(.25)
        assert state()["frame_no"] == stopped_frame
        signal_session(True)
        signal_sleep(False, False)
        assert state()["session_lock"]["blanked"]
        assert state()["frame_no"] == stopped_frame
        assert not any(snap("sleep-resume-locked.bmp", output=True))
        signal_session(False)
        wait_until(lambda: state()["frame_no"] > stopped_frame)
        assert list(snap("sleep-resume-unlocked.bmp", output=True)[:3]) == gradient_colors[1]

        assert request("pause")["state"]["paused"]
        signal_sleep(True, True)
        assert not any(snap("sleep-manually-paused.bmp", output=True))
        signal_sleep(False, False)
        assert state()["paused"]
        assert not any(snap("sleep-resume-still-paused.bmp", output=True))
        assert request("resume")["ok"]
        wait_until(lambda: not state()["paused"])
        assert list(snap("sleep-explicit-resume.bmp", output=True)[:3]) == gradient_colors[1]

        assert request("black")["state"]["black"]
        signal_sleep(True, True)
        signal_sleep(False, False)
        assert state()["black"] and not state()["paused"]
        assert not any(snap("sleep-resume-still-black.bmp", output=True))
        black_frame = state()["frame_no"]
        assert request("resume")["ok"]
        wait_until(lambda: not state()["black"] and state()["frame_no"] > black_frame)
        assert list(snap("sleep-manual-clear-resumed.bmp", output=True)[:3]) == gradient_colors[1]
        assert original_bytes == cfg.read_bytes() and original["revision"] == state()["revision"]
        print("synthetic sleep masking stays separate from session and manual output controls: PASS")

        original = state()
        round_config = json.loads(json.dumps(config))
        round_config["background"]["gradient"] = radial
        assert request("update", instance=original["instance"], base=original["revision"],
                       config=round_config)["ok"]
        wait_until(lambda: state()["frame_no"] > original["frame_no"])
        round_frame = snap("radial.bmp")
        assert rgb(round_frame, 0, 0) == gradient_colors[1]
        center = rgb(round_frame, 959, 359)
        assert all(abs(a-b) <= 2 for a, b in zip(center, gradient_colors[0])), center
        invalid_gradient = json.loads(json.dumps(round_config))
        invalid_gradient["background"]["gradient"]["radius"] = 0
        original = state()
        assert not request("update", instance=original["instance"], base=original["revision"],
                           config=invalid_gradient)["ok"]
        print("live linear/radial gradient and invalid geometry rejection: PASS")

        # Refresh a replaced image through the real IPC and shared framebuffer.
        # No external image tools, file watcher, or simulated device probe.
        def write_picture(rgb, name="picture.png"):
            def chunk(tag, data):
                return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", zlib.crc32(tag + data))
            header = struct.pack(">IIBBBBB", 1, 1, 8, 2, 0, 0, 0)
            (d / name).write_bytes(
                b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header)
                + chunk(b"IDAT", zlib.compress(b"\0" + bytes(rgb))) + chunk(b"IEND", b"")
            )

        red, blue = [245, 20, 7], [4, 58, 239]
        write_picture(red)
        image_config = json.loads(json.dumps(config))
        image_config["display"]["flip"] = False
        image_config["cards"] = [{"metric": "image", "image": {"path": "picture.png"},
                                  "placement": {"x": 50, "y": 60, "width": 160, "height": 100}}]
        original = state()
        applied = request("update", instance=original["instance"], base=original["revision"], config=image_config)
        assert applied["ok"]
        wait_until(lambda: state()["frame_no"] > applied["state"]["frame_no"])
        assert rgb(snap("png-first.bmp"), 130, 110) == red
        # A theme change can reuse the same slot before an earlier reload arrives.
        previous = applied["state"]
        image_config["background"]["dim"] = 7
        changed = request("update", instance=previous["instance"], base=previous["revision"], config=image_config)
        assert changed["ok"]
        current = changed["state"]
        wait_until(lambda: state()["frame_no"] > current["frame_no"])
        write_picture(blue)
        stale = request("reload_image", instance=previous["instance"], base=previous["revision"], card=0)
        assert not stale["ok"] and state()["config"]["background"]["dim"] == 7
        assert rgb(snap("png-unchanged.bmp"), 130, 110) == red
        refresh = request("reload_image", instance=current["instance"], base=current["revision"], card=0)
        assert refresh["ok"] and refresh["state"]["revision"] == current["revision"]
        wait_until(lambda: state()["frame_no"] > refresh["state"]["frame_no"])
        assert rgb(snap("png-replaced.bmp"), 130, 110) == blue
        print("picture card reload updates actual pixels without a config revision: PASS")

        # Keep a single static card so another sensor or clock cannot dirty it.
        conditional = json.loads(json.dumps(image_config))
        conditional["sensor"]["interval_ms"] = 1000
        conditional["display"]["dirty_check"] = True
        backup = d / "conditional.png"
        orange, green = [241, 90, 8], [26, 218, 101]
        write_picture(orange, backup.name)
        rule = {"sensor": "cpu", "threshold_c": 54, "alternate_path": backup.name}
        conditional["cards"][0]["image"]["temperature_swap"] = rule
        saved_backup = "second-hot-picture.png"
        write_picture(green, saved_backup)
        saved_card = json.loads(json.dumps(conditional["cards"][0]))
        saved_card["image"]["temperature_swap"]["alternate_path"] = saved_backup
        conditional["presets"] = [{"name": "Temperature picture", "cards": [saved_card]}]
        current = state()
        changed = request("update", instance=current["instance"], base=current["revision"],
                          config=conditional)
        assert changed["ok"]
        wait_until(lambda: state()["frame_no"] > current["frame_no"])
        assert state()["reading"]["cpu_temp"] == rule["threshold_c"]
        assert rgb(snap("conditional-png-boundary.bmp"), 130, 110) == orange
        # The authorized editing response and persisted scene retain each file;
        # printed CLI status omits just the newly added alternate paths.
        wait_until(lambda: state()["persisted"])
        private_config = state()["config"]
        with cfg.open("rb") as f:
            saved_config = tomllib.load(f)
        printed = subprocess.run([daemon, "ctl", *config_args, "status"],
                                 check=True, capture_output=True, timeout=5).stdout
        public_config = json.loads(printed)["state"]["config"]
        for cards, original_cards, saved_cards, name in [
            (public_config["cards"], private_config["cards"], saved_config["cards"], backup.name),
            (public_config["presets"][0]["cards"], private_config["presets"][0]["cards"],
             saved_config["presets"][0]["cards"], saved_backup),
        ]:
            assert cards[0]["image"]["path"] == "picture.png"
            assert cards[0]["image"]["temperature_swap"] == {"sensor": "cpu", "threshold_c": 54}
            assert original_cards[0]["image"]["temperature_swap"]["alternate_path"] == name
            assert saved_cards[0]["image"]["temperature_swap"]["alternate_path"] == name
            assert name.encode() not in printed
        after = state()
        time.sleep(1.15)
        assert state()["frame_no"] == after["frame_no"]
        backup.write_bytes(b"damaged PNG")
        refused = request("reload_image", instance=after["instance"], base=after["revision"],
                          card=0, slot="alternate")
        assert not refused["ok"]
        assert rgb(snap("conditional-png-kept.bmp"), 130, 110) == orange
        write_picture(green, backup.name)
        reloaded = request("reload_image", instance=after["instance"], base=after["revision"],
                           card=0, slot="alternate")
        assert reloaded["ok"] and reloaded["state"]["revision"] == after["revision"]
        wait_until(lambda: state()["frame_no"] > after["frame_no"])
        assert rgb(snap("conditional-png-reloaded.bmp"), 130, 110) == green

        # The other built-in channel remains below its new threshold.
        rule.update(sensor="gpu", threshold_c=59)
        current = state()
        changed = request("update", instance=current["instance"], base=current["revision"],
                          config=conditional)
        assert changed["ok"]
        wait_until(lambda: state()["frame_no"] > current["frame_no"])
        assert state()["reading"]["gpu_temp"] < rule["threshold_c"]
        assert rgb(snap("conditional-png-main.bmp"), 130, 110) == blue
        print("temperature PNG switches actual pixels at equality and retains dirty-frame and reload behavior: PASS")

        # A flat tint applies to the main and alternate picture equally.
        # Crossing the threshold with identical alpha must not make a new frame.
        tint = [33, 137, 206]
        conditional["cards"][0]["image"]["tint"] = tint
        current = state()
        changed = request("update", instance=current["instance"], base=current["revision"],
                          config=conditional)
        assert changed["ok"]
        wait_until(lambda: state()["frame_no"] > current["frame_no"])
        assert rgb(snap("picture-tint-main.bmp"), 130, 110) == tint
        colored = state()
        rule.update(sensor="cpu", threshold_c=54)
        changed = request("update", instance=colored["instance"], base=colored["revision"],
                          config=conditional)
        assert changed["ok"]
        wait_until(lambda: state()["persisted"])
        time.sleep(1.15)
        assert state()["frame_no"] == colored["frame_no"]
        assert rgb(snap("picture-tint-alternate.bmp"), 130, 110) == tint
        print("single-color pictures preserve the same pixels and frame ID across the alternate switch: PASS")

        # Tile clipping changes real output corners, not the image source or cadence.
        conditional["cards"][0]["image"].update(scale=200, rounded_clip=True)
        plain = [10, 20, 32]
        conditional["background"].update(solid=plain, gradient=None, dim=0, effect="off")
        current = state()
        clipped = request("update", instance=current["instance"], base=current["revision"],
                          config=conditional)
        assert clipped["ok"]
        wait_until(lambda: state()["frame_no"] > current["frame_no"])
        picture = snap("picture-rounded-clip.bmp")
        assert rgb(picture, 50, 60) == plain
        assert rgb(picture, 130, 110) == tint
        assert rgb(picture, 53, 63) not in (plain, tint)
        quiet_clip = state()["frame_no"]
        time.sleep(1.15)
        assert state()["frame_no"] == quiet_clip
        print("picture rounded clipping antialiases actual corners without a new frame cadence: PASS")

        # Ordinary two-frame GIF: one-pixel screen, two palette colors and
        # GIF centisecond delays. No image library is needed on CI runners.
        gif_file = d / "motion.gif"

        def gif_matches(name, expected):
            # Studio deliberately creates a new file and will not overwrite an
            # earlier snapshot. Each observable poll gets fresh scratch space.
            with tempfile.TemporaryDirectory(dir=d, prefix="gif-pixel-") as sample:
                return rgb(snap(Path(sample) / name), 130, 110) == expected

        def gif_data(loop, first_delay=None):
            screen = b"GIF89a" + struct.pack("<HHBBB", 1, 1, 0x80, 0, 0) + bytes(red + blue)
            repeat = b"\x21\xff\x0bNETSCAPE2.0\x03\x01\x00\x00\x00" if loop else b""

            def frame(index, delay):
                graphic = b"\x21\xf9\x04\x04" + struct.pack("<H", delay) + b"\0\0"
                image = b"\x2c" + struct.pack("<HHHHB", 0, 0, 1, 1, 0)
                data = (4 | (index << 3) | (5 << 6)).to_bytes(2, "little")
                return graphic + image + b"\x02\x02" + data + b"\0"

            first = first_delay if first_delay is not None else (55 if loop else 140)
            return screen + repeat + frame(0, first) + frame(1, 25) + b"\x3b"

        gif_file.write_bytes(gif_data(False))
        gif_config = json.loads(json.dumps(image_config))
        gif_config["display"]["dirty_check"] = True
        gif_config["display"]["fps"] = 5
        gif_config["display"]["color"] = {"contrast_pct": 75, "gamma_pct": 150}
        gif_red, gif_blue = [228, 82, 71], [68, 113, 225]
        gif_config["cards"][0]["image"]["path"] = gif_file.name
        st = state()
        gif = request("update", instance=st["instance"], base=st["revision"], config=gif_config)
        assert gif["ok"]
        wait_until(lambda: state()["frame_no"] > gif["state"]["frame_no"])
        assert rgb(snap("gif-initial.bmp"), 130, 110) == gif_red
        wait_until(lambda: gif_matches("gif-final.bmp", gif_blue), sleep=.05)
        terminal = state()
        time.sleep(.35)
        assert state()["frame_no"] == terminal["frame_no"], "GIF without loop extension must stop"
        gif_file.write_bytes(gif_data(True)[:-1])
        rejected = request("reload_image", instance=terminal["instance"], base=terminal["revision"], card=0)
        assert not rejected["ok"]
        assert rgb(snap("gif-kept.bmp"), 130, 110) == gif_blue

        gif_file.write_bytes(gif_data(True))
        reset = request("reload_image", instance=terminal["instance"], base=terminal["revision"], card=0)
        assert reset["ok"] and reset["state"]["revision"] == terminal["revision"]
        wait_until(lambda: gif_matches("gif-replayed.bmp", gif_red), sleep=.05)
        assert request("pause")["ok"]
        frozen_gif = snap("gif-paused.bmp", output=True)
        time.sleep(.7)
        assert snap("gif-paused-still.bmp", output=True) == frozen_gif
        assert request("resume")["ok"]
        wait_until(lambda: gif_matches("gif-loop-blue.bmp", gif_blue), sleep=.05)
        wait_until(lambda: gif_matches("gif-loop-red.bmp", gif_red), sleep=.05)
        visible = state()
        gif_config["cards"][0]["visible"] = False
        hidden = request("update", instance=visible["instance"], base=visible["revision"], config=gif_config)
        assert hidden["ok"]
        wait_until(lambda: state()["frame_no"] > hidden["state"]["frame_no"])
        hidden_frame = state()["frame_no"]
        time.sleep(.85)
        assert state()["frame_no"] == hidden_frame
        # Separate the freeze from the sampling tick: at 1 FPS a short pause and
        # resume can both precede the next scheduled frame. The pause interval
        # must not advance the GIF when the window asks for fresh thumbnails.
        gif_file.write_bytes(gif_data(False, first_delay=90))
        gif_config["cards"][0]["visible"] = True
        gif_config["display"]["fps"] = 1
        present = state()
        slow = request("update", instance=present["instance"], base=present["revision"], config=gif_config)
        assert slow["ok"]
        wait_until(lambda: state()["frame_no"] > slow["state"]["frame_no"])
        started_at = time.monotonic()
        # Queue two normal control requests before awaiting either response.
        # The same IPC drain can observe both without a render in between.
        with connect() as pausing, connect() as resuming:
            send_command(pausing, "pause")
            send_command(resuming, "resume")
            in_batch_pause = response(pausing)
            in_batch_resume = response(resuming)
        assert in_batch_pause["ok"] and in_batch_pause["state"]["paused"]
        assert in_batch_resume["ok"] and not in_batch_resume["state"]["paused"]
        assert in_batch_pause["state"]["frame_no"] == in_batch_resume["state"]["frame_no"]
        paused = request("pause")
        assert paused["ok"] and paused["state"]["paused"]
        assert rgb(snap("gif-slow-paused.bmp"), 130, 110) == gif_red
        time.sleep(max(0, started_at + .62 - time.monotonic()))
        assert not request("resume")["state"]["paused"]
        time.sleep(max(0, started_at + 1.18 - time.monotonic()))
        assert rgb(snap("gif-resume-not-early.bmp"), 130, 110) == gif_red
        wait_until(lambda: gif_matches("gif-resume-on-time.bmp", gif_blue), sleep=.05)
        print("GIF calibrates shared pixels, holds its final frame and keeps good pixels on failed reload: PASS")

        # The existing demo fan is always above 2000 RPM. A seven-second frame
        # must advance at 2x, without adding frames before its actual deadline.
        fan_gif = d / "fan-rpm.gif"
        fan_gif.write_bytes(gif_data(False, first_delay=700))
        fan_config = json.loads(json.dumps(image_config))
        fan_config["display"].update(fps=5, dirty_check=True)
        fan_config["cards"][0]["image"].update(path=fan_gif.name, gif_speed_role="cpu")
        fan_config["cards"].append({
            "metric": "fan", "visible": False,
            "instrument": {"fan_id": "demo:fan-1", "fan_role": "cpu"},
        })
        before = state()
        bound = request("update", instance=before["instance"], base=before["revision"],
                        config=fan_config)
        assert bound["ok"]
        wait_until(lambda: state()["frame_no"] > bound["state"]["frame_no"])
        assert rgb(snap("fan-gif-initial.bmp"), 130, 110) == red
        first_fan_frame = state()["frame_no"]
        time.sleep(.35)
        assert state()["frame_no"] == first_fan_frame
        wait_until(lambda: state()["frame_no"] > first_fan_frame, sleep=.08, limit=5.5)
        assert rgb(snap("fan-gif-final.bmp"), 130, 110) == blue
        print("GIF uses the existing demo fan role at double speed without redrawing unchanged pixels: PASS")

        # A Page owns its framebuffer ID together with GIF and read-only media.
        rotation_config = json.loads(json.dumps(gif_config))
        rotation_config["display"]["fps"] = 5
        night_settings = colored_config["display"]["night_dimming"]
        rotation_config["display"]["night_dimming"] = night_settings
        rotation_config["cards"][0]["visible"] = False
        rotation_config["presets"] = [
            {"name": "GIF and media", "cards": [*gif_config["cards"], {
                "metric": "music", "placement": {"x": 350, "y": 60, "width": 240, "height": 100},
            }]},
            {"name": "Static", "cards": rotation_config["cards"]},
        ]
        rotation_config["page_rotation"] = {
            "enabled": True, "interval_secs": 5, "pages": ["GIF and media", "Static"],
        }
        gif_file.write_bytes(gif_data(False, first_delay=70))
        st = state()
        configured = request("update", instance=st["instance"], base=st["revision"],
                             config=rotation_config)
        assert configured["ok"] and configured["state"]["page_rotation"]["ready"]
        revision = configured["state"]["revision"]
        wait_until(lambda: state()["frame_no"] > configured["state"]["frame_no"])
        working_frame = request("frame")
        assert working_frame["ok"] and "frame_page" not in working_frame
        assert state()["reading"]["music"] is None
        wait_until(lambda: state()["persisted"])
        working_file = cfg.read_bytes()

        def page_frame(page):
            frame = request("frame")
            return frame if frame["ok"] and frame.get("frame_page") == page else None

        shown = wait_until(lambda: page_frame("GIF and media"), sleep=.05, limit=8)
        assert shown["frame_id"] != working_frame["frame_id"]
        dim_gif_blue = [(channel + 1) // 2 for channel in gif_blue]
        wait_until(lambda: gif_matches("rotation-gif-blue.bmp", dim_gif_blue), sleep=.05)
        projected = state()
        assert projected["revision"] == revision and projected["reading"]["music"]["title"]
        assert projected["config"]["cards"][0]["visible"] is False
        assert projected["config"]["display"]["night_dimming"] == night_settings
        assert cfg.read_bytes() == working_file
        assert request("pause")["ok"]
        assert request("output_frame")["frame_page"] == "GIF and media"
        assert request("resume")["ok"]
        held = request("hold_page_rotation", instance=st["instance"], base=revision, hold=True)
        assert held["ok"] and held["state"]["page_rotation"]["held"]
        restored = wait_until(lambda: page_frame(None))
        assert restored["frame_id"] not in (working_frame["frame_id"], shown["frame_id"])
        assert state()["reading"]["music"] is None and cfg.read_bytes() == working_file
        print("scheduled saved page supplies a dimmed GIF and read-only media with its own framebuffer ID: PASS")

        if win:
            # Static SVG uses the same local asset loader and composited framebuffer.
            svg_file = d / "outline.svg"

            def svg_data(color):
                return (
                    '<svg xmlns="http://www.w3.org/2000/svg" width="32" height="16">'
                    f'<path d="M0 0H16V16H0Z" fill="{color}"/></svg>'
                )

            svg_file.write_text(svg_data("#f51407"), encoding="utf-8")
            svg_config = json.loads(json.dumps(image_config))
            svg_config["background"].update(solid=[12, 18, 24], gradient=None, dim=0)
            svg_config["cards"][0]["image"]["path"] = svg_file.name
            current = state()
            svg = request("update", instance=current["instance"], base=current["revision"], config=svg_config)
            assert svg["ok"]
            wait_until(lambda: state()["frame_no"] > svg["state"]["frame_no"])
            picture = snap("svg-geometry.bmp")
            assert rgb(picture, 100, 110) == red
            assert rgb(picture, 160, 110) == [12, 18, 24]
            current = state()
            svg_file.write_text('<svg xmlns="http://www.w3.org/2000/svg" width="32" height="16">'
                                '<text>中文</text></svg>', encoding="utf-8")
            rejected = request("reload_image", instance=current["instance"], base=current["revision"], card=0)
            assert not rejected["ok"]
            assert rgb(snap("svg-kept.bmp"), 100, 110) == red
            svg_file.write_text(svg_data("#043aef"), encoding="utf-8")
            refreshed = request("reload_image", instance=current["instance"], base=current["revision"], card=0)
            assert refreshed["ok"] and refreshed["state"]["revision"] == current["revision"]
            wait_until(lambda: state()["frame_no"] > refreshed["state"]["frame_no"])
            assert rgb(snap("svg-refreshed.bmp"), 100, 110) == blue
            print("static SVG geometry, transparent fill and validated reload use the real mock frame: PASS")

        # A provider change invalidates previously published GPU data before
        # the new sampling cycle starts, even if that provider is simulated.
        original = state()
        alternate = json.loads(json.dumps(config))
        alternate["sensor"]["source"] = "basic"
        alternate["sensor"]["interval_ms"] = 1000
        switched = request("update",instance=original["instance"],base=original["revision"],config=alternate)
        assert switched["ok"] and switched["state"]["reading"]["gpu_pct"] is None
        assert "disk_read_bps" not in switched["state"]["reading"]
        assert "disk_write_bps" not in switched["state"]["reading"]
        wait_until(lambda: state()["reading"]["gpu_pct"] is not None)
        current = state()
        restored = request("update",instance=current["instance"],base=current["revision"],config=config)
        assert restored["ok"] and restored["state"]["reading"]["gpu_pct"] is None
        wait_until(lambda: state()["reading"]["gpu_pct"] is not None)
        print("provider change clears the previous adapter sample immediately: PASS")

        before=snap("shown.bmp")
        assert any(before)
        assert request("pause")["state"]["paused"]
        frozen=snap("frozen.bmp", output=True)
        st=state()
        flip=dict(st["config"])
        flip["display"]=dict(flip["display"], flip=not flip["display"]["flip"])
        assert request("update",instance=st["instance"],base=st["revision"],config=flip)["ok"]
        wait_until(lambda: state()["frame_no"]>st["frame_no"])
        assert frozen==snap("frozen-still.bmp", output=True)
        assert request("simulate_doctor",mode="descriptor")["state"]["doctor"]["descriptor_anomaly"]
        assert not request("simulate_doctor",mode="normal")["state"]["doctor"]["descriptor_anomaly"]
        bstatus=request("black")
        assert bstatus["ok"]
        wait_until(lambda: state()["frame_no"]>bstatus["state"]["frame_no"])
        cleared = request("state")
        assert cleared["state"]["black"]
        assert cleared["frame_timing"]["render"]["frame_no"] < cleared["state"]["frame_no"]
        black=snap("black.bmp")
        assert not any(black)
        rstatus=request("resume")
        assert rstatus["ok"]
        wait_until(lambda: state()["frame_no"]>rstatus["state"]["frame_no"])
        after=snap("restored.bmp")
        assert any(after) and before!=black
        src="CLI from separate studio process" if not a.daemon_only else "read-only mapping"
        print(f"shared framebuffer ({src}), pause, black, resume: PASS")

        # Check the public status command as well as the underlying IPC.
        ctl_status = json.loads(subprocess.run(
            [daemon, "ctl", *config_args, "status"], capture_output=True, check=True, timeout=5,
        ).stdout)
        render = ctl_status["frame_timing"]["render"]
        assert 0 < render["frame_no"] <= ctl_status["state"]["frame_no"]
        assert isinstance(render["elapsed_us"], int) and render["elapsed_us"] >= 0
        assert "encode" not in ctl_status["frame_timing"], "mock output does not run the USB encoder"
        print("status reports real renderer timing, no mock USB timing: PASS")

        # Exercise the same short evidence command documented for the operator.
        status_file = d / "acceptance-status.json"
        acceptance = Path(__file__).with_name("windows_acceptance.py").resolve()
        subprocess.run([sys.executable, "-B", acceptance, "sample", status_file,
                        "--daemon", daemon, *config_args, "--samples", "1"],
                       check=True, timeout=8)
        report = json.loads(status_file.read_text(encoding="utf-8"))
        assert report["source"] == "local_ctl_status"
        assert report["manual_acceptance"] == "not_evaluated"
        observation = report["samples"][0]["snapshot"]
        assert observation["output"]["mode"] == "mock"
        assert observation["frame_timing"]["render"]["frame_no"] >= render["frame_no"]
        assert observation["frame_timing"]["encode"] is None
        assert observation["display"]["canvas_flip_180"] == ctl_status["state"]["config"]["display"]["flip"]
        assert not {"instance", "config", "reading", "device", "diagnostic"}.intersection(observation)
        print("read-only acceptance snapshot from real mock daemon: PASS")

        if a.gui:
            out=(ev or d)/"studio-live.png"
            switch=json.loads(json.dumps(config))
            switch["display"]["flip"]=False
            switch["cards"]=[
                {"metric":"cpu","span":1,"accent":[68,158,222,255]},
                {"metric":"gpu","span":1,"accent":[52,199,89,255]},
                {"metric":"network","span":1,"accent":[175,82,222,255]},
            ]
            switch["background"].update(effect="aurora",effect_opacity=90,dim=15)
            st=state()
            assert request("update",instance=st["instance"],base=st["revision"],config=switch)["ok"]
            subprocess.run([studio,*config_args,"--smoke-screenshot",out],check=True,timeout=30)
            captures = (out, out.with_stem(out.stem+"-background"), out.with_stem(out.stem+"-themes"), out.with_stem(out.stem+"-device"))
            frames = [shot.read_bytes() for shot in captures]
            assert len(set(frames)) == 4, "each Studio page must render a different image"
            assert all(raw.startswith(b"\x89PNG\r\n\x1a\n") and len(raw)>3000 for raw in frames)
            raw = frames[0]
            assert proc.poll() is None
            with cfg.open("rb") as f:
                assert tomllib.load(f)["cards"][0]["accent"] == [90,200,250,255]
            print(f"native Studio edit -> IPC -> persisted revision -> rendered preview, four native views, window exit: PASS (PNG SHA256 {hashlib.sha256(raw).hexdigest()[:16]})")
        if ev and not a.daemon_only:
            (ev/"live-monitor.bmp").write_bytes((d/"restored.bmp").read_bytes())
        wait_until(lambda:not list(d.glob("preview-*.map")),limit=6)
        assert request("quit")["ok"]
        assert proc.wait(timeout=5)==0
        assert not list(d.glob("preview-*.map"))
        print("preview mapping reclaimed after inactivity; controlled daemon exit: PASS")
        if a.portable:
            with cfg.open("rb") as f:
                persisted = tomllib.load(f)
            proc = start()
            wait_ready(proc)
            restarted = state()
            assert restarted["mock"] and restarted["instance"] != base["instance"]
            assert restarted["config"]["cards"] == persisted["cards"]
            assert restarted["config"]["display"]["flip"] == persisted["display"]["flip"]
            assert restarted["config"]["background"]["gradient"] == persisted["background"]["gradient"]
            assert restarted["config"]["presets"][0]["visual"] == persisted["presets"][0]["visual"]
            wait_until(lambda: state()["frame_no"])
            assert any(snap("reopened.bmp"))
            assert request("quit")["ok"] and proc.wait(timeout=5) == 0
            print("portable profile beside executables, settings and framebuffer restored after restart: PASS")
    finally:
        if proc.poll() is None:
            proc.terminate()
            try: proc.wait(timeout=4)
            except subprocess.TimeoutExpired: proc.kill();proc.wait()
        trace_file.close()
