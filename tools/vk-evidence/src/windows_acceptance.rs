//! Offline manual worksheets are independent of software-only status captures.
//! Only operator declarations count, and only against the original fixed cases.

use crate::{
    observation::{has_extension, local_path, new_file, parse, valid_date},
    status_snapshot,
};
use serde::de::{self, Deserialize, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Value, json};
use std::{
    fmt,
    fs::{self, File},
    io::{Read, Write},
    path::Path,
};

const SCHEMA: &str = "vk-display/windows-acceptance/1";
const FOLLOWUP: &str = "vk-display/windows-acceptance-followup/1";
const LIMIT: u64 = 8192;
const UNTESTED: &str = "未测试";
const PASSED: &str = "已通过";
const FAILED: &str = "失败";
const MANUAL: &str = "真机实测";
const ENV: &[&str] = &[
    "date",
    "windows",
    "os_build",
    "driver",
    "daemon_version",
    "studio_version",
    "panel",
];
const INSTRUCTIONS: &[&str] = &[
    "一份表只记一套台架、一个构建和一次验收。换机、换版本或复测请另建文件。详见 REAL_MACHINE_GUIDE.md。",
    "只填 environment 和各项结果，不改用例、expect 或表头。date 用 YYYY-MM-DD，windows 为 Windows 10 x64 或 Windows 11 x64。",
    "按实测填写 Windows 内部版本、两个程序版本、MI_03 驱动与版本（libusb0 加空格及点分版本号）、面板型号与尺寸（MCVKC03 360x960）。",
    "status：未测试 / 已通过 / 失败。source：留空 / 只读预检 / 模拟 / 真机实测。模拟、预检和不具备条件的项目保留未测试。",
    "已通过和失败都要有真机实测、observation 实际现象及 evidence 脱敏证据编号（如 A-01）。不填姓名、路径、原始日志或曲目信息。",
    "observed_ms 填实测正数毫秒。未测试留 null；失败时若未响应，也可留 null。",
    "仅由本机验收者在获准后手动操作。冲突、身份或驱动异常、连续失败时停止，不制造冲突、不改驱动、不复位。",
];
const CASES: &[(&str, &str)] = &[
    (
        "identity",
        "只接一块已核实的 VK03M。唯一父设备、MI_00 HID、MI_03 libusb0、Bulk OUT 0x04；Flash 型号与尺寸一致，不能只看 VID/PID。",
    ),
    (
        "cold_start",
        "冷启动后实体屏点亮，非对称图的四角、色块及文字正确；软件预览不作实体屏回读。",
    ),
    (
        "orientation",
        "核对 90° 实屏方向；切换 180° 翻转后与 270° 方向参照相符，再恢复。离线编码不算实测。",
    ),
    (
        "preview",
        "对照实体屏与 Studio 预览，核对裁切及预设；暂停保留最后输出，编辑不改暂停画面，恢复后同步。",
    ),
    ("black", "清黑屏后实体屏持续为黑，恢复推流后出现当前画面。"),
    (
        "exit_black",
        "启用退出清黑后正常退出后台，核对实体黑屏；只关闭 Studio 不算退出后台。",
    ),
    (
        "shutdown",
        "记录正常关机时是否清黑及是否阻滞关机；不把强杀、拔线或断电当作正常退出。",
    ),
    (
        "owner",
        "仅记录已有二实例争用，不主动并开写屏。第二个后台不抢占 USB，原持有者退出后仍须明确请求安全重连才接管。",
    ),
    (
        "hotplug",
        "拔插后停止旧传输、重新识别并恢复画面；无软件复位或持续重试故障。",
    ),
    (
        "cooldown",
        "记录故障释放句柄到再次尝试的最短间隔，至少 2500 ms；不要用最终恢复耗时代替。",
    ),
    (
        "wake",
        "记录睡眠唤醒到实体画面恢复的耗时，不超过 10000 ms。",
    ),
    (
        "conflict",
        "仅记录已有官方程序冲突：停止传输，冲突消失后安全恢复。未遇到则留未测试，不主动并开。",
    ),
    (
        "host",
        "核对本机 CPU、内存与 GPU 读数、数据源及目标显卡；多卡不串读，单项缺失显示 --。",
    ),
    (
        "network",
        "上下行速率与相邻两次字节差及采样间隔相符，不是累计字节数。",
    ),
    (
        "fan",
        "按同一风扇和来源核对 RPM、可用的 PWM % 与温度；真实 0 转与缺失不同，只读不调速。",
    ),
    (
        "fan_missing",
        "多风扇不猜测；所选通道消失或过期时不换通道、不沿用旧值，缺失不冒充 0。",
    ),
    (
        "psu",
        "核对系统功耗与同一电源的总输入功率 W，非输出功率、单路值或 CPU/GPU 之和。",
    ),
    (
        "psu_missing",
        "无可核实总输入或多电源歧义时不拼接、不显示假 0，以 -- 表示缺失。",
    ),
    (
        "studio_close",
        "反复开关 Studio 20 次，记录关闭至进程消失的最大耗时，不超过 3000 ms；另记工作集波动（目标 ≤2 MB）。",
    ),
    (
        "tray_dpi",
        "100%、125%、150%、200% 分别检查托盘中文菜单、边缘、指针及命令和预设子菜单。",
    ),
    (
        "tray_mixed",
        "混合 DPI 双屏下，副屏任务栏菜单位置正确，命令和预设子菜单可点。",
    ),
    (
        "login_guard",
        "自行核对当前账户、配置和目标；取消确认不改登录任务，切换实例后旧确认失效。",
    ),
    (
        "login",
        "仅经本人确认的 LIMITED 登录任务。无 UAC 或控制台闪烁，登录至实体屏显示不超过 15000 ms；非 SYSTEM 开机任务。",
    ),
    (
        "login_restore",
        "手动复核关闭登录自启及状态回读，仅影响测试配置，验收后恢复原状态。",
    ),
    (
        "media_previous",
        "本人在获准的当前本机播放器上手动点上一曲，核实仅目标会话响应一次。",
    ),
    (
        "media_toggle",
        "本人手动点播放 / 暂停，核实暂停和继续均作用于当前会话。",
    ),
    ("media_next", "本人手动点下一曲，核实仅目标会话响应一次。"),
    (
        "media_guard",
        "不支持的按键禁用，等待确认时不重复发出操作；无会话或切换会话不误控。",
    ),
    (
        "media_data",
        "GSMTC 曲名、歌手或封面缺失时安全降级；无音乐卡片时不采集。",
    ),
    (
        "animation",
        "背景速度和帧率可调，启用全屏暂停后在受测应用中观察暂停及恢复。",
    ),
];

type Check<T> = Result<T, String>;

fn timings(name: &str) -> Option<(f64, f64)> {
    Some(match name {
        "cooldown" => (2500., f64::MAX),
        "wake" => (0., 10000.),
        "studio_close" => (0., 3000.),
        "login" => (0., 15000.),
        _ => return None,
    })
}

fn template(bench: &str, build: &str) -> Value {
    let mut cases = Map::new();
    for &(name, expect) in CASES {
        let mut row = json!({"expect":expect, "status":UNTESTED, "source":"", "observation":"", "evidence":""});
        if timings(name).is_some() {
            row["observed_ms"] = Value::Null;
        }
        cases.insert(name.into(), row);
    }
    let env: Map<_, _> = ENV.iter().map(|&key| (key.to_owned(), json!(""))).collect();
    json!({"schema":SCHEMA, "bench":bench, "build":build, "instructions":INSTRUCTIONS,
        "environment":env, "cases":cases})
}

// serde_json::Value alone would discard earlier values for duplicate fields.
// Reject them recursively, before any reported outcome can be considered.
struct Record(Value);
impl<'de> Deserialize<'de> for Record {
    fn deserialize<D: de::Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        struct Unique;
        impl<'de> Visitor<'de> for Unique {
            type Value = Record;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a JSON value")
            }
            fn visit_unit<E>(self) -> Result<Record, E> {
                Ok(Record(Value::Null))
            }
            fn visit_bool<E>(self, v: bool) -> Result<Record, E> {
                Ok(Record(v.into()))
            }
            fn visit_i64<E>(self, v: i64) -> Result<Record, E> {
                Ok(Record(v.into()))
            }
            fn visit_u64<E>(self, v: u64) -> Result<Record, E> {
                Ok(Record(v.into()))
            }
            fn visit_f64<E>(self, v: f64) -> Result<Record, E> {
                Ok(Record(v.into()))
            }
            fn visit_str<E>(self, v: &str) -> Result<Record, E> {
                Ok(Record(v.into()))
            }
            fn visit_seq<S: SeqAccess<'de>>(self, mut seq: S) -> Result<Record, S::Error> {
                let mut result = Vec::new();
                while let Some(Record(v)) = seq.next_element()? {
                    result.push(v);
                }
                Ok(Record(Value::Array(result)))
            }
            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Record, M::Error> {
                let mut result = Map::new();
                while let Some((k, Record(v))) = map.next_entry::<String, Record>()? {
                    if result.insert(k, v).is_some() {
                        return Err(de::Error::custom("duplicate JSON field or case ID"));
                    }
                }
                Ok(Record(Value::Object(result)))
            }
        }
        input.deserialize_any(Unique)
    }
}

fn read_record(path: &Path, followup: bool) -> Check<Value> {
    let access = |_| "cannot read local worksheet";
    if followup {
        let metadata = fs::symlink_metadata(path).map_err(access)?;
        #[cfg(windows)]
        let reparse = {
            use std::os::windows::fs::MetadataExt;
            metadata.file_attributes() & 0x400 != 0 // FILE_ATTRIBUTE_REPARSE_POINT
        };
        #[cfg(not(windows))]
        let reparse = false;
        if reparse || !metadata.is_file() {
            return Err("check-followup requires an ordinary local .json file".into());
        }
    } else if !path.is_file() {
        return Err("check requires an existing regular .json file".into());
    }
    let mut bytes = Vec::new();
    let bound = if followup { LIMIT + 1 } else { u64::MAX };
    File::open(path)
        .map_err(access)?
        .take(bound)
        .read_to_end(&mut bytes)
        .map_err(access)?;
    if followup && bytes.len() as u64 > LIMIT {
        return Err("follow-up record exceeds 8 KiB".into());
    }
    let utf8 = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
    serde_json::from_slice::<Record>(utf8)
        .map(|record| record.0)
        .map_err(|e| {
            if e.to_string().starts_with("duplicate JSON") {
                "duplicate JSON field or case ID".into()
            } else {
                format!(
                    "invalid UTF-8 JSON at line {}, column {}",
                    e.line(),
                    e.column()
                )
            }
        })
}

fn require_fields(value: &Value, keys: &[&str], name: &str) -> Check<()> {
    let fields = value
        .as_object()
        .ok_or_else(|| format!("{name}: expected a JSON object"))?;
    for &key in keys {
        if !fields.contains_key(key) {
            return Err(format!("{name}: missing {key}"));
        }
    }
    if fields.len() != keys.len() {
        return Err(format!("{name}: unexpected field or case ID"));
    }
    Ok(())
}

fn filled(text: &str) -> bool {
    !matches!(
        text.trim().to_ascii_lowercase().as_str(),
        "" | "--" | "n/a" | "unknown" | "tbd" | "未测试" | "未确认" | "未知"
    )
}

fn valid_id(s: &str, extra: &[u8]) -> bool {
    s.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || extra.contains(&c))
}

fn valid_status(row: &Value, key: &str) -> Check<()> {
    if !matches!(row["status"].as_str(), Some(UNTESTED | PASSED | FAILED))
        || !matches!(
            row["source"].as_str(),
            Some("" | "模拟" | "只读预检" | MANUAL)
        )
    {
        return Err(format!("{key}: invalid status or source; see instructions"));
    }
    Ok(())
}

fn check_case(key: &str, expected: &str, row: &Value) -> Check<()> {
    let mut fields = vec!["expect", "status", "source", "observation", "evidence"];
    if timings(key).is_some() {
        fields.push("observed_ms");
    }
    require_fields(row, &fields, key)?;
    if row["expect"] != expected {
        return Err(format!("{key}: restore the original expect text"));
    }
    valid_status(row, key)?;
    let (Some(observation), Some(evidence)) =
        (row["observation"].as_str(), row["evidence"].as_str())
    else {
        return Err(format!("{key}: observation and evidence must be text"));
    };
    if !evidence.is_empty() && !valid_id(evidence, b"_-") {
        return Err(format!(
            "{key}: use a local evidence ID (e.g. A-01), not a path"
        ));
    }
    if row["status"] != UNTESTED {
        if row["source"] != MANUAL {
            return Err(format!(
                "{key}: pass/fail requires manual real-machine source"
            ));
        }
        if !filled(observation) || !filled(evidence) {
            return Err(format!(
                "{key}: pass/fail requires observation and evidence"
            ));
        }
    }
    if let Some((min, max)) = timings(key) {
        let raw = &row["observed_ms"];
        let ms = raw.as_f64().filter(|v| v.is_finite() && *v > 0.);
        if !raw.is_null() && (ms.is_none() || row["status"] == UNTESTED) {
            return Err(format!(
                "{key}: observed_ms must be positive and finite, null if untested"
            ));
        }
        if row["status"] == PASSED && !ms.is_some_and(|v| (min..=max).contains(&v)) {
            return Err(format!(
                "{key}: observed_ms missing or outside the allowed pass range"
            ));
        }
    }
    Ok(())
}

fn windows(value: &Value) -> bool {
    matches!(value.as_str(), Some("Windows 10 x64" | "Windows 11 x64"))
}

fn supported_env(key: &str, s: &str) -> bool {
    match key {
        "windows" => matches!(s, "Windows 10 x64" | "Windows 11 x64"),
        "panel" => s == "MCVKC03 360x960",
        "driver" => s.strip_prefix("libusb0 ").is_some_and(|v| {
            v.contains('.')
                && v.split('.')
                    .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
        }),
        _ => filled(s),
    }
}

#[derive(Default)]
struct Summary {
    gaps: Vec<&'static str>,
    failed: Vec<&'static str>,
    untested: Vec<&'static str>,
}

fn inspect(record: &Value) -> Check<Summary> {
    require_fields(
        record,
        &[
            "schema",
            "bench",
            "build",
            "instructions",
            "environment",
            "cases",
        ],
        "record",
    )?;
    if record["schema"] != SCHEMA || record["instructions"] != json!(INSTRUCTIONS) {
        return Err("unrecognized schema or modified instructions".into());
    }
    for name in ["bench", "build"] {
        if !record[name].as_str().is_some_and(|s| valid_id(s, b"._+-")) {
            return Err(format!(
                "{name}: use an anonymous ASCII ID, e.g. W11-A or 327d746"
            ));
        }
    }
    let env = &record["environment"];
    require_fields(env, ENV, "environment")?;
    let mut summary = Summary::default();
    for &key in ENV {
        let s = env[key]
            .as_str()
            .ok_or_else(|| format!("environment.{key}: expected text"))?;
        if key == "date" && !s.is_empty() && !valid_date(s) {
            return Err("environment.date: use YYYY-MM-DD".into());
        }
        if !supported_env(key, s) {
            summary.gaps.push(key);
        }
    }
    summary.gaps.sort_unstable();
    let cases = &record["cases"];
    let names: Vec<_> = CASES.iter().map(|c| c.0).collect();
    require_fields(cases, &names, "cases")?;
    for &(key, expected) in CASES {
        let row = &cases[key];
        check_case(key, expected, row)?;
        if row["status"] == UNTESTED {
            summary.untested.push(key)
        } else if row["status"] == FAILED {
            summary.failed.push(key)
        }
    }
    Ok(summary)
}

fn summarize(record: &Value) -> Check<bool> {
    let Summary {
        gaps,
        failed,
        untested,
    } = inspect(record)?;
    println!("Manual records only. No hardware, evidence contents or release readiness verified.");
    println!(
        "{} @ {}: {}/{} recorded pass, {} failed, {} untested.",
        record["bench"].as_str().unwrap_or_default(),
        record["build"].as_str().unwrap_or_default(),
        CASES.len() - failed.len() - untested.len(),
        CASES.len(),
        failed.len(),
        untested.len()
    );
    for (label, items) in [
        ("Missing or unsupported environment", &gaps),
        ("Failed", &failed),
        ("Untested", &untested),
    ] {
        if !items.is_empty() {
            println!("{label}: {}", items.join(", "));
        }
    }
    let complete = gaps.is_empty() && failed.is_empty() && untested.is_empty();
    if complete {
        println!("Complete worksheet: all cases reported passed by the operator.");
    } else {
        println!("BLOCKED: incomplete, unsupported or failed worksheet.");
    }
    Ok(complete)
}

const LOCK: &str = "session_lock";
const SOAK: &str = "seven_day_soak";
const COUNTS: &[&str] = &[
    "elapsed_seconds",
    "write_errors",
    "sleep_wake_events",
    "hotplug_events",
];
const CHECKS: &[(&str, &[&str])] = &[
    (
        LOCK,
        &[
            "opt_out_preserves_behavior",
            "physical_screen_blanks",
            "unlock_restores_output",
            "manual_pause_preserved",
            "manual_black_preserved",
        ],
    ),
    (
        SOAK,
        &[
            "same_device_build_and_process",
            "uninterrupted_observation",
            "no_unexpected_exit_or_hang",
            "working_set_stable",
            "handles_stable",
            "no_unresolved_write_error",
        ],
    ),
];

fn followup_template() -> Value {
    let mut form = json!({"schema":FOLLOWUP, "windows":null, "physical_vk03m":null});
    for &(name, checks) in CHECKS {
        let mut row = json!({"status":UNTESTED, "source":""});
        for &key in checks {
            row[key] = Value::Null;
        }
        if name == SOAK {
            for &key in COUNTS {
                row[key] = Value::Null;
            }
        }
        form[name] = row;
    }
    form
}

fn validate_followup(form: &Value) -> Check<()> {
    require_fields(
        form,
        &["schema", "windows", "physical_vk03m", LOCK, SOAK],
        "follow-up",
    )?;
    if form["schema"] != FOLLOWUP {
        return Err("unrecognized follow-up schema".into());
    }
    if !form["windows"].is_null() && !windows(&form["windows"]) && form["windows"] != "其他" {
        return Err("windows: choose Windows 10 x64, Windows 11 x64, 其他, or null".into());
    }
    if !form["physical_vk03m"].is_null() && !form["physical_vk03m"].is_boolean() {
        return Err("physical_vk03m: use true, false, or null".into());
    }
    for &(name, checks) in CHECKS {
        let row = &form[name];
        let counts = if name == SOAK { COUNTS } else { &[] };
        let mut keys = vec!["status", "source"];
        keys.extend_from_slice(checks);
        keys.extend_from_slice(counts);
        require_fields(row, &keys, name)?;
        valid_status(row, name)?;
        for &key in checks {
            if !row[key].is_null() && !row[key].is_boolean() {
                return Err(format!("{name}.{key}: use true, false, or null"));
            }
        }
        for &key in counts {
            if !row[key].is_null() && !row[key].as_u64().is_some_and(|n| n <= u32::MAX.into()) {
                return Err(format!("{name}.{key}: use a nonnegative integer or null"));
            }
        }
    }
    Ok(())
}

const PENDING: &str = "PENDING";
const PASS: &str = "REPORTED PASS";
const FAILURE: &str = "REPORTED FAILURE";

fn followup_result(form: &Value, name: &str, checks: &[&str]) -> (&'static str, String) {
    let row = &form[name];
    let pending = |reason: &str| (PENDING, reason.to_owned());
    if row["status"] == UNTESTED {
        return pending("no manual outcome claimed");
    }
    if !windows(&form["windows"]) || form["physical_vk03m"] != true {
        return pending("supported Windows and a physical VK03M must be confirmed");
    }
    if row["source"] != MANUAL {
        return pending("software, simulated, or absent evidence is not a physical observation");
    }
    if row["status"] == FAILED {
        // Interrupted continuity alone is not proof of a product failure.
        let observed = if name == SOAK { &checks[2..] } else { checks };
        let negative: Vec<_> = observed
            .iter()
            .copied()
            .filter(|&k| row[k] == false)
            .collect();
        if negative.is_empty() {
            return pending("a reported failure needs at least one negative physical observation");
        }
        return (
            FAILURE,
            format!(
                "operator reported a negative observation: {}",
                negative.join(", ")
            ),
        );
    }
    if name == SOAK {
        if row["elapsed_seconds"].as_u64().unwrap_or(0) < 604800 {
            return pending("continuous window must be at least 604800 seconds");
        }
        if COUNTS.iter().any(|&k| row[k].is_null()) {
            return pending("all observation counts must be recorded, including real zeroes");
        }
        if row["sleep_wake_events"] != 0 {
            return pending("sleep/wake interrupts the continuous window; record it separately");
        }
    }
    let missing: Vec<_> = checks.iter().copied().filter(|&k| row[k] != true).collect();
    if !missing.is_empty() {
        return (
            PENDING,
            format!("confirmation missing or negative: {}", missing.join(", ")),
        );
    }
    (
        PASS,
        "operator's physical observation declaration is complete".into(),
    )
}

fn summarize_followup(form: &Value) -> Check<bool> {
    validate_followup(form)?;
    println!(
        "Manual self-reports only. No hardware, physical screen or release decision verified."
    );
    let mut complete = true;
    for &(name, checks) in CHECKS {
        let (outcome, reason) = followup_result(form, name, checks);
        println!("{name}: {outcome}. {reason}.");
        complete &= outcome == PASS;
    }
    Ok(complete)
}

#[derive(clap::Parser)]
#[command(
    name = "vk-evidence windows-acceptance",
    no_binary_name = true,
    about = "Create/check a manual VK03M worksheet or sample read-only software status.",
    after_help = "No probing or device actions. Exit: 0 complete, 1 pending, failed or incomplete, 2 input/output error. See evidence/REAL_MACHINE_GUIDE.md."
)]
struct Cli {
    #[command(subcommand)]
    action: Action,
}

#[derive(clap::Subcommand)]
enum Action {
    /// Create a new manual worksheet; do not overwrite.
    Init {
        file: String,
        #[arg(long)]
        bench: String,
        #[arg(long)]
        build: String,
    },
    /// Read one hand-filled worksheet without modifying it.
    Check { file: String },
    /// Create a new anonymous lock/soak worksheet; do not overwrite.
    InitFollowup { file: String },
    /// Check only the manual lock/soak record, offline.
    CheckFollowup { file: String },
    /// Write a new sanitized report. Choose either --daemon or --from-json.
    Sample {
        file: String,
        #[command(flatten)]
        args: status_snapshot::Options,
    },
}

fn write_new(path: &Path, record: &Value) -> Check<()> {
    let mut output = new_file(path)?;
    writeln!(output, "{record:#}").map_err(|_| "cannot write local worksheet".into())
}

pub(crate) fn run(args: &[String]) -> Check<bool> {
    let Some(cli) = parse::<Cli>(args)? else {
        return Ok(true);
    };
    let file = match &cli.action {
        Action::Init { file, .. }
        | Action::Check { file }
        | Action::InitFollowup { file }
        | Action::CheckFollowup { file }
        | Action::Sample { file, .. } => file,
    };
    if !local_path(file) || !has_extension(file, "json") {
        return Err("choose a local .json file".into());
    }
    let path = Path::new(file);
    match &cli.action {
        Action::Init { bench, build, .. } => {
            let record = template(bench, build);
            inspect(&record)?;
            write_new(path, &record)?;
            println!(
                "Created {} untested cases. Edit the JSON manually, then run check.",
                CASES.len()
            );
            Ok(true)
        }
        Action::Check { .. } => summarize(&read_record(path, false)?),
        Action::InitFollowup { .. } => {
            write_new(path, &followup_template())?;
            println!("Created two untested manual follow-up cases. No device or status was read.");
            Ok(true)
        }
        Action::CheckFollowup { .. } => summarize_followup(&read_record(path, true)?),
        Action::Sample { args, .. } => status_snapshot::sample(args, path),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::support::Scratch;

    // Synthetic declarations exercise the schema, never real-machine evidence.
    fn fixture() -> Value {
        let mut form = template("W11-fixture", "test-only");
        form["environment"] = json!({
            "date":"2026-02-11","windows":"Windows 11 x64","os_build":"26100.1",
            "driver":"libusb0 1.2.6.0","panel":"MCVKC03 360x960",
            "daemon_version":"0.1.1-test","studio_version":"0.1.1-test"
        });
        for (i, &(key, _)) in CASES.iter().enumerate() {
            let row = &mut form["cases"][key];
            row["status"] = PASSED.into();
            row["source"] = MANUAL.into();
            row["observation"] = "仅测试表单格式的夹具".into();
            row["evidence"] = format!("FIXTURE-{i}").into();
        }
        for (key, ms) in [
            ("cooldown", 2500),
            ("wake", 10000),
            ("studio_close", 3000),
            ("login", 15000),
        ] {
            form["cases"][key]["observed_ms"] = ms.into();
        }
        form
    }

    #[test]
    fn cases_begin_independently_untested() {
        let form = template("W10-A", "test-only");
        let result = inspect(&form).unwrap();
        assert_eq!(result.gaps.len(), ENV.len());
        assert_eq!(result.untested.len(), 30);
        assert!(result.failed.is_empty());
        for case in [
            "identity",
            "orientation",
            "black",
            "exit_black",
            "shutdown",
            "owner",
            "hotplug",
            "cooldown",
            "wake",
            "conflict",
            "fan",
            "fan_missing",
            "psu",
            "psu_missing",
            "login_guard",
            "login",
            "login_restore",
            "media_previous",
            "media_toggle",
            "media_next",
            "media_guard",
            "tray_dpi",
            "tray_mixed",
        ] {
            assert!(result.untested.contains(&case));
        }
    }

    #[test]
    fn simulated_and_preflight_results_never_count() {
        let mut form = fixture();
        for source in ["", "只读预检", "模拟"] {
            form["cases"]["identity"]["source"] = source.into();
            for result in [PASSED, FAILED] {
                form["cases"]["identity"]["status"] = result.into();
                assert!(inspect(&form).err().unwrap().contains("source"));
            }
            form["cases"]["identity"]["status"] = UNTESTED.into();
            assert_eq!(inspect(&form).unwrap().untested, ["identity"]);
        }
    }

    #[test]
    fn both_outcomes_need_observation_and_anonymous_evidence() {
        for result in [PASSED, FAILED] {
            for (key, bad) in [
                ("observation", json!(" \t")),
                ("observation", Value::Null),
                ("observation", json!("未测试")),
                ("evidence", json!("")),
                ("evidence", json!("TBD")),
                ("evidence", json!("../private.json")),
                ("evidence", json!("https://example.invalid")),
                ("evidence", json!(r"C:\Users\somebody\local.txt")),
            ] {
                let mut form = fixture();
                form["cases"]["fan"]["status"] = result.into();
                form["cases"]["fan"][key] = bad;
                let reason = inspect(&form).err().unwrap();
                assert!(reason.contains("fan") && reason.contains(key), "{reason}");
            }
        }
    }

    #[test]
    fn unsupported_environment_stays_incomplete() {
        for (key, value) in [
            ("windows", "Windows 11 ARM64"),
            ("driver", "other 1.2"),
            ("driver", "libusb0"),
            ("driver", "libusb0 1."),
            ("panel", "VID_345F&PID_9132"),
            ("studio_version", " "),
            ("daemon_version", "unknown"),
            ("os_build", ""),
            ("date", ""),
        ] {
            let mut form = fixture();
            form["environment"][key] = value.into();
            assert_eq!(inspect(&form).unwrap().gaps, [key]);
        }
        let mut form = fixture();
        form["environment"]["windows"] = "Windows 10 x64".into();
        assert!(inspect(&form).unwrap().gaps.is_empty());
        form["environment"]["date"] = "2026-02-29".into();
        assert!(inspect(&form).is_err());
    }

    #[test]
    fn timing_limits_are_inclusive_and_failure_can_record_timeout() {
        assert!(summarize(&fixture()).unwrap());
        for (key, ms) in [
            ("cooldown", 2499),
            ("wake", 10001),
            ("studio_close", 3001),
            ("login", 15001),
        ] {
            let mut form = fixture();
            for bad in [
                json!(ms),
                json!(0),
                Value::Null,
                json!(true),
                json!("5"),
                json!(-1),
            ] {
                form["cases"][key]["observed_ms"] = bad;
                assert!(inspect(&form).err().unwrap().contains("observed_ms"));
            }
            form["cases"][key]["status"] = FAILED.into();
            form["cases"][key]["observed_ms"] = Value::Null;
            assert_eq!(inspect(&form).unwrap().failed, [key]);
            form["cases"][key]["status"] = UNTESTED.into();
            form["cases"][key]["observed_ms"] = 100.into();
            assert!(inspect(&form).err().unwrap().contains("untested"));
        }
    }

    #[test]
    fn reject_modified_structure_instructions_and_identifiers() {
        for (key, value) in [
            ("schema", json!("other")),
            ("bench", json!("")),
            ("build", json!("path/to/build")),
            ("cases", json!([])),
            ("instructions", json!([])),
        ] {
            let mut form = fixture();
            form[key] = value;
            assert!(inspect(&form).is_err());
        }
        let mut form = fixture();
        form["cases"]["extra"] = json!({});
        assert!(inspect(&form).is_err());
        let mut form = fixture();
        form["cases"].as_object_mut().unwrap().remove("login");
        assert!(inspect(&form).is_err());
        let mut form = fixture();
        form["cases"]["media_next"] = form["cases"]["media_previous"].clone();
        assert!(inspect(&form).is_err());
        let mut form = fixture();
        form["cases"]["fan"]["status"] = "OK".into();
        assert!(inspect(&form).is_err());
    }

    fn declared() -> Value {
        let mut form = followup_template();
        form["windows"] = "Windows 11 x64".into();
        form["physical_vk03m"] = true.into();
        for &(name, checks) in CHECKS {
            form[name]["status"] = PASSED.into();
            form[name]["source"] = MANUAL.into();
            for &key in checks {
                form[name][key] = true.into();
            }
        }
        for &key in COUNTS {
            form[SOAK][key] = 0.into();
        }
        form[SOAK]["elapsed_seconds"] = 604800.into();
        form
    }

    fn outcome(record: &Value, name: &str) -> &'static str {
        validate_followup(record).unwrap();
        let checks = CHECKS.iter().find(|r| r.0 == name).unwrap().1;
        followup_result(record, name, checks).0
    }

    #[test]
    fn followup_template_is_anonymous_and_pending() {
        let form = followup_template();
        assert_eq!(form.as_object().unwrap().len(), 5);
        assert!(form["windows"].is_null());
        assert!(form["physical_vk03m"].is_null());
        for name in [LOCK, SOAK] {
            assert_eq!(outcome(&form, name), PENDING);
            assert_eq!(form[name]["source"], "");
        }
    }

    #[test]
    fn followup_requires_real_hardware_and_manual_observation() {
        for name in [LOCK, SOAK] {
            for source in ["模拟", "只读预检", ""] {
                let mut form = declared();
                form[name]["source"] = source.into();
                assert_eq!(outcome(&form, name), PENDING);
            }
            for (key, value) in [
                ("physical_vk03m", json!(false)),
                ("physical_vk03m", Value::Null),
                ("windows", json!("其他")),
                ("windows", Value::Null),
            ] {
                let mut form = declared();
                form[key] = value;
                assert_eq!(outcome(&form, name), PENDING);
            }
        }
    }

    #[test]
    fn every_observation_must_be_confirmed() {
        assert!(summarize_followup(&declared()).unwrap());
        for &(name, checks) in CHECKS {
            for &key in checks {
                for absent in [Value::Null, json!(false)] {
                    let mut form = declared();
                    form[name][key] = absent;
                    assert_eq!(outcome(&form, name), PENDING);
                }
            }
        }
    }

    #[test]
    fn exact_seven_day_boundary_and_required_counts() {
        for (duration, expected) in [(604799, PENDING), (604800, PASS), (604801, PASS)] {
            let mut form = declared();
            form[SOAK]["elapsed_seconds"] = duration.into();
            assert_eq!(outcome(&form, SOAK), expected);
        }
        for &key in COUNTS {
            let mut form = declared();
            form[SOAK][key] = Value::Null;
            assert_eq!(outcome(&form, SOAK), PENDING);
        }
        let mut form = declared();
        form[SOAK]["sleep_wake_events"] = 1.into();
        assert_eq!(outcome(&form, SOAK), PENDING);
    }

    #[test]
    fn early_actual_failure_is_distinct_from_broken_continuity() {
        let mut form = declared();
        form[SOAK]["elapsed_seconds"] = 3600.into();
        form[SOAK]["status"] = FAILED.into();
        form[SOAK]["uninterrupted_observation"] = false.into();
        assert_eq!(outcome(&form, SOAK), PENDING);
        form[SOAK]["no_unexpected_exit_or_hang"] = false.into();
        assert_eq!(outcome(&form, SOAK), FAILURE);
        form[LOCK]["status"] = FAILED.into();
        form[LOCK]["manual_pause_preserved"] = false.into();
        assert_eq!(outcome(&form, LOCK), FAILURE);
        form[LOCK]["source"] = "模拟".into();
        assert_eq!(outcome(&form, LOCK), PENDING);
    }

    #[test]
    fn followup_blocks_personal_fields_and_invalid_types() {
        for (key, value) in [
            ("elapsed_seconds", json!(true)),
            ("elapsed_seconds", json!(604800.0)),
            ("hotplug_events", json!(-1)),
            ("write_errors", json!("0")),
            ("write_errors", json!(u32::MAX as u64 + 1)),
            ("handles_stable", json!(1)),
            ("notes", json!("not allowed")),
            ("source", json!("other")),
        ] {
            let mut form = declared();
            form[SOAK][key] = value;
            assert!(validate_followup(&form).is_err());
        }
        for key in [
            "name", "host", "serial", "path", "build", "evidence", "image", "log",
        ] {
            let mut form = declared();
            form[key] = "synthetic".into();
            assert!(validate_followup(&form).is_err());
        }
        let mut form = declared();
        form[LOCK]
            .as_object_mut()
            .unwrap()
            .remove("physical_screen_blanks");
        assert!(validate_followup(&form).is_err());
    }

    #[test]
    fn direct_checker_does_not_collect_other_reports() {
        let scratch = Scratch::new().unwrap();
        let path = scratch.path().join("synthetic.json");
        let data = format!("\u{feff}{}", declared());
        fs::write(&path, &data).unwrap();
        let read = read_record(&path, true).unwrap();
        assert!(summarize_followup(&read).unwrap());
        assert_eq!(fs::read_to_string(&path).unwrap(), data);
        assert_eq!(fs::read_dir(scratch.path()).unwrap().count(), 1);
    }

    #[test]
    fn reject_link_to_otherwise_valid_followup() {
        let scratch = Scratch::new().unwrap();
        let src = scratch.path().join("fixture.json");
        let link = scratch.path().join("link.json");
        write_new(&src, &declared()).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&src, &link).unwrap();
        #[cfg(windows)]
        if std::os::windows::fs::symlink_file(&src, &link).is_err() {
            return; // Windows symlink creation can require Developer Mode.
        }
        assert!(read_record(&link, true).is_err());
    }
}
