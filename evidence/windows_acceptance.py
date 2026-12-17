#!/usr/bin/env python3
"""Create/check a manual VK03M worksheet or sample read-only software status."""
import argparse
from datetime import date
import json
import ntpath
from pathlib import Path, PureWindowsPath
import re
import stat
import sys

import status_snapshot as ss


SCHEMA = "vk-display/windows-acceptance/1"
UNTESTED, PASSED, FAILED = "未测试", "已通过", "失败"
MANUAL = "真机实测"
ENVIRONMENT = ("date", "windows", "os_build", "driver", "daemon_version", "studio_version", "panel")
INSTRUCTIONS = [
    "一份表只记一套台架、一个构建和一次验收。换机、换版本或复测请另建文件。详见 REAL_MACHINE_GUIDE.md。",
    "只填 environment 和各项结果，不改用例、expect 或表头。date 用 YYYY-MM-DD，windows 为 Windows 10 x64 或 Windows 11 x64。",
    "按实测填写 Windows 内部版本、两个程序版本、MI_03 驱动与版本（libusb0 加空格及点分版本号）、面板型号与尺寸（MCVKC03 360x960）。",
    "status：未测试 / 已通过 / 失败。source：留空 / 只读预检 / 模拟 / 真机实测。模拟、预检和不具备条件的项目保留未测试。",
    "已通过和失败都要有真机实测、observation 实际现象及 evidence 脱敏证据编号（如 A-01）。不填姓名、路径、原始日志或曲目信息。",
    "observed_ms 填实测正数毫秒。未测试留 null；失败时若未响应，也可留 null。",
    "仅由本机验收者在获准后手动操作。冲突、身份或驱动异常、连续失败时停止，不制造冲突、不改驱动、不复位。",
]

# Keys are stable references into the worksheet. A result cannot rename its test.
CASES = {
    "identity": "只接一块已核实的 VK03M。唯一父设备、MI_00 HID、MI_03 libusb0、Bulk OUT 0x04；Flash 型号与尺寸一致，不能只看 VID/PID。",
    "cold_start": "冷启动后实体屏点亮，非对称图的四角、色块及文字正确；软件预览不作实体屏回读。",
    "orientation": "核对 90° 实屏方向；切换 180° 翻转后与 270° 方向参照相符，再恢复。离线编码不算实测。",
    "preview": "对照实体屏与 Studio 预览，核对裁切及预设；暂停保留最后输出，编辑不改暂停画面，恢复后同步。",
    "black": "清黑屏后实体屏持续为黑，恢复推流后出现当前画面。",
    "exit_black": "启用退出清黑后正常退出后台，核对实体黑屏；只关闭 Studio 不算退出后台。",
    "shutdown": "记录正常关机时是否清黑及是否阻滞关机；不把强杀、拔线或断电当作正常退出。",
    "owner": "仅记录已有二实例争用，不主动并开写屏。第二个后台不抢占 USB，原持有者退出后仍须明确请求安全重连才接管。",
    "hotplug": "拔插后停止旧传输、重新识别并恢复画面；无软件复位或持续重试故障。",
    "cooldown": "记录故障释放句柄到再次尝试的最短间隔，至少 2500 ms；不要用最终恢复耗时代替。",
    "wake": "记录睡眠唤醒到实体画面恢复的耗时，不超过 10000 ms。",
    "conflict": "仅记录已有官方程序冲突：停止传输，冲突消失后安全恢复。未遇到则留未测试，不主动并开。",
    "host": "核对本机 CPU、内存与 GPU 读数、数据源及目标显卡；多卡不串读，单项缺失显示 --。",
    "network": "上下行速率与相邻两次字节差及采样间隔相符，不是累计字节数。",
    "fan": "按同一风扇和来源核对 RPM、可用的 PWM % 与温度；真实 0 转与缺失不同，只读不调速。",
    "fan_missing": "多风扇不猜测；所选通道消失或过期时不换通道、不沿用旧值，缺失不冒充 0。",
    "psu": "核对系统功耗与同一电源的总输入功率 W，非输出功率、单路值或 CPU/GPU 之和。",
    "psu_missing": "无可核实总输入或多电源歧义时不拼接、不显示假 0，以 -- 表示缺失。",
    "studio_close": "反复开关 Studio 20 次，记录关闭至进程消失的最大耗时，不超过 3000 ms；另记工作集波动（目标 ≤2 MB）。",
    "tray_dpi": "100%、125%、150%、200% 分别检查托盘中文菜单、边缘、指针及命令和预设子菜单。",
    "tray_mixed": "混合 DPI 双屏下，副屏任务栏菜单位置正确，命令和预设子菜单可点。",
    "login_guard": "自行核对当前账户、配置和目标；取消确认不改登录任务，切换实例后旧确认失效。",
    "login": "仅经本人确认的 LIMITED 登录任务。无 UAC 或控制台闪烁，登录至实体屏显示不超过 15000 ms；非 SYSTEM 开机任务。",
    "login_restore": "手动复核关闭登录自启及状态回读，仅影响测试配置，验收后恢复原状态。",
    "media_previous": "本人在获准的当前本机播放器上手动点上一曲，核实仅目标会话响应一次。",
    "media_toggle": "本人手动点播放 / 暂停，核实暂停和继续均作用于当前会话。",
    "media_next": "本人手动点下一曲，核实仅目标会话响应一次。",
    "media_guard": "不支持的按键禁用，等待确认时不重复发出操作；无会话或切换会话不误控。",
    "media_data": "GSMTC 曲名、歌手或封面缺失时安全降级；无音乐卡片时不采集。",
    "animation": "背景速度和帧率可调，启用全屏暂停后在受测应用中观察暂停及恢复。",
}

# Inclusive millisecond bounds; a timeout may be logged as a failure without a number.
TIMINGS = {
    "cooldown": (2500, None),
    "wake": (0, 10000),
    "studio_close": (0, 3000),
    "login": (0, 15000),
}


def template(bench, build):
    cases = {}
    for key, expectation in CASES.items():
        row = dict(expect=expectation, status=UNTESTED, source="", observation="", evidence="")
        if key in TIMINGS:
            row["observed_ms"] = None
        cases[key] = row
    return dict(schema=SCHEMA, bench=bench, build=build, instructions=list(INSTRUCTIONS),
                environment=dict.fromkeys(ENVIRONMENT, ""), cases=cases)


def unique_fields(pairs):
    result = {}
    for name, value in pairs:
        if name in result:
            raise ValueError("duplicate JSON field or case ID")
        result[name] = value
    return result


def require_fields(obj, expected, where):
    if not isinstance(obj, dict):
        raise ValueError(f"{where}: expected a JSON object")
    missing = set(expected) - obj.keys()
    if missing:
        raise ValueError(f"{where}: missing {', '.join(sorted(missing))}")
    if obj.keys() - set(expected):
        raise ValueError(f"{where}: unexpected field or case ID")


def filled(text):
    return text.strip().casefold() not in ("", "--", "n/a", "unknown", "tbd", "未测试", "未确认", "未知")


def check_case(key, row):
    fields = ["expect", "status", "source", "observation", "evidence"]
    if key in TIMINGS:
        fields.append("observed_ms")
    require_fields(row, fields, key)
    if row["expect"] != CASES[key]:
        raise ValueError(f"{key}: restore the original expect text")
    status, source = row["status"], row["source"]
    if status not in (UNTESTED, PASSED, FAILED) or source not in ("", "模拟", "只读预检", MANUAL):
        raise ValueError(f"{key}: invalid status or source; see instructions")
    observation, evidence = row["observation"], row["evidence"]
    if not isinstance(observation, str) or not isinstance(evidence, str):
        raise ValueError(f"{key}: observation and evidence must be text")
    if evidence and not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9_-]*", evidence):
        raise ValueError(f"{key}: use a local evidence ID (e.g. A-01), not a path")
    if status != UNTESTED:
        if source != MANUAL:
            raise ValueError(f"{key}: pass/fail requires manual real-machine source")
        if not filled(observation) or not filled(evidence):
            raise ValueError(f"{key}: pass/fail requires observation and evidence")
    if key in TIMINGS:
        value = row["observed_ms"]
        if value is not None:
            if status == UNTESTED or type(value) not in (int, float) or not 0 < value < float("inf"):
                raise ValueError(f"{key}: observed_ms must be positive and finite, null if untested")
        if status == PASSED:
            lower, upper = TIMINGS[key]
            if value is None or value < lower or (upper is not None and value > upper):
                raise ValueError(f"{key}: observed_ms missing or outside the allowed pass range")
    return status


def inspect(record):
    require_fields(record, ("schema", "bench", "build", "instructions", "environment", "cases"), "record")
    if record["schema"] != SCHEMA or record["instructions"] != INSTRUCTIONS:
        raise ValueError("unrecognized schema or modified instructions")
    for name in ("bench", "build"):
        if not isinstance(record[name], str) or not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9._+-]*", record[name]):
            raise ValueError(f"{name}: use an anonymous ASCII ID, e.g. W11-A or 327d746")
    env = record["environment"]
    require_fields(env, ENVIRONMENT, "environment")
    for field, value in env.items():
        if not isinstance(value, str):
            raise ValueError(f"environment.{field}: expected text")
    if env["date"]:
        try:
            day = date.fromisoformat(env["date"])
        except ValueError:
            day = None
        if not day or day.isoformat() != env["date"]:
            raise ValueError("environment.date: use YYYY-MM-DD")
    gaps = {key for key, value in env.items() if not filled(value)}
    if env["windows"] not in ("Windows 10 x64", "Windows 11 x64"):
        gaps.add("windows")
    if env["panel"] != "MCVKC03 360x960":
        gaps.add("panel")
    if not re.fullmatch(r"libusb0 [0-9]+(?:\.[0-9]+)+", env["driver"]):
        gaps.add("driver")

    cases = record["cases"]
    require_fields(cases, CASES, "cases")
    results = {UNTESTED: [], PASSED: [], FAILED: []}
    for key, row in cases.items():
        results[check_case(key, row)].append(key)
    return sorted(gaps), results


def summarize(record):
    gaps, results = inspect(record)
    print("Manual records only. No hardware, evidence contents or release readiness verified.")
    print(f"{record['bench']} @ {record['build']}: {len(results[PASSED])}/{len(CASES)} recorded pass, "
          f"{len(results[FAILED])} failed, {len(results[UNTESTED])} untested.")
    for label, items in (("Missing or unsupported environment", gaps),
                         ("Failed", results[FAILED]), ("Untested", results[UNTESTED])):
        if items:
            print(f"{label}: {', '.join(items)}")
    if gaps or results[FAILED] or results[UNTESTED]:
        print("BLOCKED: incomplete, unsupported or failed worksheet.")
        return 1
    print("Complete worksheet: all cases reported passed by the operator.")
    return 0


# Add only the follow-up scenarios missing from the existing v1 worksheet.
# This anonymous companion is never filled from snapshot or soak data.
FOLLOWUP_SCHEMA = "vk-display/windows-acceptance-followup/1"
FOLLOWUP_WINDOWS = ("Windows 10 x64", "Windows 11 x64")
FOLLOWUP_SOURCES = ("", "模拟", "只读预检", MANUAL)
FOLLOWUP_LIMIT = 8 * 1024
SEVEN_DAYS_SECONDS = 7 * 24 * 60 * 60

FOLLOWUP_BOOLEANS = {
    "session_lock": (
        "opt_out_preserves_behavior", "physical_screen_blanks", "unlock_restores_output",
        "manual_pause_preserved", "manual_black_preserved",
    ),
    "seven_day_soak": (
        "same_device_build_and_process", "uninterrupted_observation",
        "no_unexpected_exit_or_hang", "working_set_stable",
        "handles_stable", "no_unresolved_write_error",
    ),
}
FOLLOWUP_COUNTS = ("elapsed_seconds", "write_errors", "sleep_wake_events", "hotplug_events")


def followup_template():
    record = dict(schema=FOLLOWUP_SCHEMA, windows=None, physical_vk03m=None)
    for name, booleans in FOLLOWUP_BOOLEANS.items():
        row = dict(status=UNTESTED, source="")
        row.update(dict.fromkeys(booleans))
        if name == "seven_day_soak":
            row.update(dict.fromkeys(FOLLOWUP_COUNTS))
        record[name] = row
    return record


def validate_followup(record):
    require_fields(record, followup_template(), "follow-up")
    if record["schema"] != FOLLOWUP_SCHEMA:
        raise ValueError("unrecognized follow-up schema")
    if record["windows"] not in (None, *FOLLOWUP_WINDOWS, "其他"):
        raise ValueError("windows: choose Windows 10 x64, Windows 11 x64, 其他, or null")
    if record["physical_vk03m"] is not None and type(record["physical_vk03m"]) is not bool:
        raise ValueError("physical_vk03m: use true, false, or null")
    for name, booleans in FOLLOWUP_BOOLEANS.items():
        row = record[name]
        counts = FOLLOWUP_COUNTS if name == "seven_day_soak" else ()
        require_fields(row, ("status", "source", *booleans, *counts), name)
        if row["status"] not in (UNTESTED, PASSED, FAILED) or row["source"] not in FOLLOWUP_SOURCES:
            raise ValueError(f"{name}: use a listed status and source")
        for key in booleans:
            if row[key] is not None and type(row[key]) is not bool:
                raise ValueError(f"{name}.{key}: use true, false, or null")
        for key in counts:
            value = row[key]
            if value is not None and (type(value) is not int or not 0 <= value <= 2**32 - 1):
                raise ValueError(f"{name}.{key}: use a nonnegative integer or null")


def followup_result(record, name):
    row = record[name]
    if row["status"] == UNTESTED:
        return UNTESTED, "no manual outcome claimed"
    if record["windows"] not in FOLLOWUP_WINDOWS or record["physical_vk03m"] is not True:
        return UNTESTED, "supported Windows and a physical VK03M must be confirmed"
    if row["source"] != MANUAL:
        return UNTESTED, "software, simulated, or absent evidence is not a physical observation"
    booleans = FOLLOWUP_BOOLEANS[name]
    # Broken continuity or a changed setup blocks a pass, but is not by itself
    # a product failure. Actual negative observations may be recorded earlier.
    observed_checks = booleans[2:] if name == "seven_day_soak" else booleans
    negatives = [key for key in observed_checks if row[key] is False]
    if row["status"] == FAILED:
        if negatives:
            return FAILED, "operator reported a negative observation: " + ", ".join(negatives)
        return UNTESTED, "a reported failure needs at least one negative physical observation"
    if name == "seven_day_soak":
        if row["elapsed_seconds"] is None or row["elapsed_seconds"] < SEVEN_DAYS_SECONDS:
            return UNTESTED, "continuous window must be at least 604800 seconds"
        if any(row[key] is None for key in FOLLOWUP_COUNTS):
            return UNTESTED, "all observation counts must be recorded, including real zeroes"
        if row["sleep_wake_events"] != 0:
            return UNTESTED, "sleep/wake interrupts the continuous window; record it separately"
    gaps = [key for key in booleans if row[key] is not True]
    if gaps:
        return UNTESTED, "confirmation missing or negative: " + ", ".join(gaps)
    return PASSED, "operator's physical observation declaration is complete"


def summarize_followup(record):
    validate_followup(record)
    print("Manual self-reports only. No hardware, physical screen or release decision verified.")
    # Keep console output portable even when a Windows pipe uses an ANSI
    # code page without Chinese. The worksheet itself stays UTF-8.
    label = {UNTESTED: "PENDING", PASSED: "REPORTED PASS", FAILED: "REPORTED FAILURE"}
    all_passed = True
    for name in FOLLOWUP_BOOLEANS:
        outcome, reason = followup_result(record, name)
        print(f"{name}: {label[outcome]}. {reason}.")
        all_passed &= outcome == PASSED
    return 0 if all_passed else 1


def read_followup(path):
    listing = path.lstat()
    # Reject final symlinks and Windows cloud/link reparse objects. The
    # operator chooses a trusted local directory; never search for evidence.
    if not stat.S_ISREG(listing.st_mode) or (
        getattr(listing, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT
    ):
        raise ValueError("check-followup requires an ordinary local .json file")
    with path.open("rb") as source:
        raw = source.read(FOLLOWUP_LIMIT + 1)
    if len(raw) > FOLLOWUP_LIMIT:
        raise ValueError("follow-up record exceeds 8 KiB")
    try:
        return json.loads(raw.decode("utf-8-sig"), object_pairs_hook=unique_fields)
    except UnicodeError:
        raise ValueError("follow-up record must be UTF-8") from None


def local_path(path):
    # Windows can interpret ordinary names as devices/streams or nonlocal shares.
    win = PureWindowsPath(path)
    reserved = ntpath.isreserved(win) if hasattr(ntpath, "isreserved") else win.is_reserved()
    return (not reserved and not win.drive.startswith("\\")
            and ":" not in str(win)[len(win.drive):])


def local_json(path):
    return path.suffix.lower() == ".json" and local_path(path)


def sample_status(args):
    if args.from_json is not None:
        if args.config is not None or args.samples is not None or args.interval is not None:
            raise ValueError("--from-json replays one reply; do not combine it with sampling options")
        if not local_json(args.from_json) or not args.from_json.is_file():
            raise ValueError("--from-json requires an existing local .json file")
        payload = args.from_json.read_bytes()

        def read(instances):
            return ss.summarize_reply(payload, instances)

        count, interval, source = 1, 0, "replayed_reply"
    else:
        count, interval, source = args.samples or 5, args.interval or 1, "local_ctl_status"
        daemon = args.daemon
        if (not local_path(daemon) or daemon.name.lower() not in ("vk-daemon", "vk-daemon.exe")
                or not daemon.is_file()):
            raise ValueError("--daemon requires the local vk-daemon executable from the test build")
        if args.config is not None and not local_path(args.config):
            raise ValueError("--config must be a local path")
        daemon = daemon.absolute()

        def read(instances):
            return ss.read_status(daemon, args.config, instances)

    with args.file.open("x", encoding="utf-8") as out:
        report = ss.capture(read, count, interval, source)
        json.dump(report, out, ensure_ascii=False, indent=2)
        out.write("\n")
    print(f"Software observations only: {report['successful_samples']}/{count} usable "
          f"status samples ({report['result']}). Manual hardware acceptance not evaluated.")
    return 0 if report["result"] == "complete" else 1


def main():
    parser = argparse.ArgumentParser(description=__doc__, epilog=(
        "No probing or device actions. Check exits: 0 all reported passed, 1 incomplete or failed. "
        "Follow-up exits: 0 both manual declarations complete, 1 pending or failed. "
        "Sample exits: 0 all replies usable, 1 partial or unavailable. Input/output errors: 2. "
        "See evidence/REAL_MACHINE_GUIDE.md."))
    commands = parser.add_subparsers(dest="command", required=True)
    init = commands.add_parser("init", help="create a new UTF-8 JSON worksheet (no overwrite)")
    init.add_argument("file", type=Path)
    init.add_argument("--bench", required=True, help="anonymous test bench ID, e.g. W11-A")
    init.add_argument("--build", required=True, help="candidate revision or build ID")
    check = commands.add_parser("check", help="read one hand-filled worksheet without modifying it")
    check.add_argument("file", type=Path)
    followup = commands.add_parser(
        "init-followup", help="create a new anonymous lock/soak worksheet (no overwrite)")
    followup.add_argument("file", type=Path)
    followup_check = commands.add_parser(
        "check-followup", help="validate only the manual lock/soak follow-up, offline")
    followup_check.add_argument("file", type=Path)
    sample = commands.add_parser("sample", help="write a new sanitized software status report")
    sample.add_argument("file", type=Path, help="new local report .json; no overwrite")
    source = sample.add_mutually_exclusive_group(required=True)
    source.add_argument("--daemon", type=Path, help="local test build's vk-daemon executable")
    source.add_argument("--from-json", type=Path, help="replay one saved ctl status reply offline")
    sample.add_argument("--config", type=Path, help="same config path as the running daemon")
    sample.add_argument("--samples", type=int, choices=range(1, ss.MAX_SAMPLES + 1), help="default: 5")
    sample.add_argument("--interval", type=int, choices=range(1, ss.MAX_INTERVAL + 1),
                        help="seconds between status reads; default: 1")
    args = parser.parse_args()
    path = args.file
    if not local_json(path):
        parser.error("choose a local .json file")
    try:
        if args.command == "sample":
            return sample_status(args)
        if args.command == "check-followup":
            return summarize_followup(read_followup(path))
        if args.command == "init-followup":
            with path.open("x", encoding="utf-8") as out:
                json.dump(followup_template(), out, ensure_ascii=False, indent=2)
                out.write("\n")
            print("Created two untested manual follow-up cases. No device or status was read.")
            return 0
        if args.command == "init":
            record = template(args.bench, args.build)
            inspect(record)
            with path.open("x", encoding="utf-8") as out:
                json.dump(record, out, ensure_ascii=False, indent=2)
                out.write("\n")
            print(f"Created {len(CASES)} untested cases. Edit the JSON manually, then run check.")
            return 0
        if not path.is_file():
            parser.error("check requires an existing regular .json file")
        with path.open(encoding="utf-8-sig") as src:
            return summarize(json.load(src, object_pairs_hook=unique_fields))
    except FileExistsError:
        parser.error("file already exists; use a new file for each run")
    except OSError as exc:
        parser.error(f"cannot access local file (OS error {exc.errno})")
    except (ValueError, RecursionError) as exc:
        parser.error(str(exc))


if __name__ == "__main__":
    sys.exit(main())
