//! Review two exact scheduler entries. No task is run, altered or removed.
use crate::{Result, upgrade_preflight::windows_path};
use anyhow::ensure;
use serde::Serialize;
use serde_json::Value;

const BOOT: &str = "VK Display Protected Boot";
const LOGIN: &str = "Selected per-user VK Display logon entry";
const FACTS: [&str; 5] = ["registration", "action", "principal", "trigger", "settings"];

#[derive(clap::Args)]
pub(crate) struct Args {
    /// Exact vk-daemon.exe path; not opened.
    #[arg(long, requires = "config")]
    daemon: Option<String>,
    /// Exact login-task config spelling; not opened.
    #[arg(long, requires = "daemon")]
    config: Option<String>,
}

#[derive(Debug, Serialize)]
struct Login {
    name: String,
    exe: String,
    arguments: [String; 2],
}

fn config_key(path: &str) -> Result<String> {
    // Keep the supported spelling set stable across the daemon and old builds.
    ensure!(
        path.chars()
            .all(|c| c.is_ascii() || matches!(c,'\u{3400}'..='\u{4dbf}'|'\u{4e00}'..='\u{9fff}')),
        "The exact login task name could not be derived for this config spelling."
    );
    let hash = path
        .to_lowercase()
        .bytes()
        .fold(0xcbf29ce484222325u64, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
        });
    Ok(format!("VKDisplay-{hash:016x}"))
}

fn login_request(exe: &str, config: &str) -> Result<Login> {
    let exe = windows_path(exe, "Expected daemon")?;
    let cfg = windows_path(config, "Exact config")?;
    ensure!(
        exe.rsplit('\\')
            .next()
            .is_some_and(|s| s.eq_ignore_ascii_case("vk-daemon.exe"))
            && cfg.len() > 3
            && cfg.chars().count() <= 1024,
        "Use the exact vk-daemon.exe and configuration file paths."
    );
    let prefix = format!("serve --config \"{cfg}\"");
    Ok(Login {
        name: config_key(&cfg)?,
        exe,
        arguments: [prefix.clone(), format!("{prefix} --usb")],
    })
}

#[cfg(any(windows, test))]
fn input(login: Option<&Login>) -> Vec<u8> {
    // The console code page need not be UTF-8. Emit ASCII JSON with escaped
    // UTF-16 pairs for all other characters, including any in the EXE path.
    let mut out = String::new();
    for ch in serde_json::json!({"login":login}).to_string().chars() {
        if ch.is_ascii() {
            out.push(ch);
        } else {
            for code in ch.encode_utf16(&mut [0; 2]) {
                use std::fmt::Write;
                write!(&mut out, "\\u{code:04x}").unwrap();
            }
        }
    }
    out.into_bytes()
}

fn query_windows(_login: Option<&Login>) -> Result<Value> {
    #[cfg(windows)]
    {
        use crate::system_powershell::{self, Probe};
        Ok(serde_json::from_slice(&system_powershell::run(
            Probe::Tasks(&input(_login)),
        )?)?)
    }
    #[cfg(not(windows))]
    Ok(Value::Null)
}

#[derive(Debug)]
struct Plan {
    label: String,
    state: &'static str,
    next: &'static str,
}

fn classify(label: &str, facts: &Value) -> Plan {
    let (state, next) = match facts["presence"].as_str() {
        Some("missing") => ("ABSENT", "No action for this exact root entry."),
        Some("found") if FACTS.iter().all(|k| facts[*k] == "match") => (
            "MATCH",
            "Separately review and authorize unregistering only this exact task. Do not change program files, configurations, or running processes based on this plan.",
        ),
        Some("found") if FACTS.iter().any(|k| facts[*k] == "different") => (
            "OTHER_DEFINITION",
            "The registered definition differs; leave it untouched.",
        ),
        _ => (
            "UNPROVEN",
            "No reliable exact ownership match; leave it untouched.",
        ),
    };
    Plan {
        label: label.into(),
        state,
        next,
    }
}

fn plans(args: &Args, query: impl FnOnce(Option<&Login>) -> Result<Value>) -> [Plan; 2] {
    let request = args
        .daemon
        .as_deref()
        .zip(args.config.as_deref())
        .and_then(|(d, c)| login_request(d, c).ok());
    let data = query(request.as_ref()).unwrap_or(Value::Null);
    let login = match request {
        Some(req) => classify(&req.name, &data["login"]),
        None => classify(LOGIN, &Value::Null),
    };
    [login, classify(BOOT, &data["boot"])]
}

pub(crate) fn run(args: Args) -> i32 {
    let reports = plans(&args, query_windows);
    for report in &reports {
        println!("{}: {}. {}", report.state, report.label, report.next);
    }
    println!("PLAN ONLY: no task, file, setting or process was changed.");
    i32::from(
        reports
            .iter()
            .any(|p| matches!(p.state, "UNPROVEN" | "OTHER_DEFINITION")),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    const EXE: &str = r"C:\Users\Maya\AppData\Local\Programs\VK Display\vk-daemon.exe";
    const CFG: &str = r"C:\Users\Maya\AppData\Roaming\vk-display\config.toml";
    const SCRIPT: &str = include_str!("startup_task_plan.ps1");
    fn args() -> Args {
        Args {
            daemon: Some(EXE.into()),
            config: Some(CFG.into()),
        }
    }
    fn found() -> Value {
        let mut facts = json!({"presence":"found"});
        for key in FACTS {
            facts[key] = json!("match");
        }
        facts
    }
    #[test]
    fn task_name_matches_daemon_and_exact_quoted_modes() {
        let r = login_request(EXE, CFG).unwrap();
        assert_eq!(r.name, "VKDisplay-74b1100453155a2c");
        assert_eq!(r.exe, EXE);
        assert_eq!(
            r.arguments,
            [
                format!("serve --config \"{CFG}\""),
                format!("serve --config \"{CFG}\" --usb")
            ]
        );
        assert_eq!(
            config_key(r"C:\温度\设置\配置.toml").unwrap(),
            "VKDisplay-f827674ae84a39cb"
        );
        assert_eq!(config_key(&CFG.to_uppercase()).unwrap(), r.name);
    }
    #[test]
    fn only_exact_definitions_allow_separate_authorization() {
        let both = plans(&args(), |req| {
            assert_eq!(req.unwrap().name, "VKDisplay-74b1100453155a2c");
            Ok(json!({"login":found(),"boot":found()}))
        });
        assert_eq!(both[1].label, BOOT);
        for p in both {
            assert_eq!(p.state, "MATCH");
            assert!(p.next.contains("Separately review and authorize"));
            assert!(p.next.contains("running processes"));
        }
    }
    #[test]
    fn absent_uncertain_and_conflicting_are_distinct() {
        for (facts, want) in [
            (json!({"presence":"missing"}), "ABSENT"),
            (json!({"presence":"unknown"}), "UNPROVEN"),
            (json!({"presence":"found","action":"match"}), "UNPROVEN"),
            (Value::Null, "UNPROVEN"),
        ] {
            assert_eq!(classify(BOOT, &facts).state, want);
        }
        for key in FACTS {
            for (fact, want) in [("different", "OTHER_DEFINITION"), ("uncertain", "UNPROVEN")] {
                let mut data = found();
                data[key] = json!(fact);
                let p = classify(BOOT, &data);
                assert_eq!(p.state, want);
                assert!(!p.next.contains("authorize unregistering"));
            }
        }
    }
    #[test]
    fn invalid_login_spelling_does_not_hide_independent_boot_result() {
        for config in [
            None,
            Some(r"\\server\share\config.toml"),
            Some(r"C:\Français\config.toml"),
            Some(r"relative\config.toml"),
        ] {
            let a = Args {
                config: config.map(str::to_owned),
                ..args()
            };
            let [l, b] = plans(&a, |req| {
                assert!(req.is_none());
                Ok(json!({"login":found(),"boot":{"presence":"missing"}}))
            });
            assert_eq!((l.state, b.state), ("UNPROVEN", "ABSENT"));
        }
    }
    #[test]
    fn malformed_or_failed_queries_never_imply_absence_or_disclose_raw_data() {
        for reply in [
            Err(anyhow::anyhow!("private test data")),
            Ok(json!({"login":{"presence":"found","raw_definition":"private test data"}})),
            Ok(json!([])),
            Ok(Value::Null),
        ] {
            let ps = plans(&args(), |_| reply);
            assert!(ps.iter().all(|p| p.state == "UNPROVEN"));
            assert!(!format!("{ps:?}").contains("private test data"));
        }
    }
    #[test]
    fn native_script_has_exact_scope_and_no_task_writes() {
        for s in [
            "$service.Connect()",
            "$root.GetTask([string]$wanted.name)",
            r"'^[A-Za-z]:\\'",
            "name='VK Display Protected Boot'",
            "logon=5; level=1; trigger=8",
            "logon=3; level=0; trigger=9",
            "$user.User.Value",
        ] {
            assert!(SCRIPT.contains(s));
        }
        for s in [
            "$user.Name",
            "GetTasks(",
            ".Xml",
            "DeleteTask(",
            ".Run(",
            "RegisterTask(",
            "Stop-ScheduledTask",
            "Get-ScheduledTask",
            "schtasks",
            "ProcessId",
            EXE,
        ] {
            assert!(!SCRIPT.contains(s));
        }
        #[cfg(not(windows))]
        assert!(query_windows(None).unwrap().is_null());
    }
    #[test]
    fn native_actions_are_ordinal_and_user_data_is_only_in_stdin() {
        for s in [
            "$actualExe, [string]$wanted.exe, [StringComparison]::OrdinalIgnoreCase",
            "$act.WorkingDirectory, [string]$wanted.directory, [StringComparison]::OrdinalIgnoreCase",
            "$act.Arguments, [string]$arguments, [StringComparison]::Ordinal)",
        ] {
            assert!(SCRIPT.contains(s));
        }
        let login = login_request(r"C:\温度🌍\vk-daemon.exe", CFG).unwrap();
        let data = input(Some(&login));
        assert!(data.is_ascii());
        let request: Value = serde_json::from_slice(&data).unwrap();
        assert_eq!(request["login"]["name"], "VKDisplay-74b1100453155a2c");
        assert_eq!(request["login"]["exe"], login.exe);
        assert_eq!(input(None), br#"{"login":null}"#);
    }
}
