//! Trace the checked NSIS instructions against synthetic outcomes; never
//! invoke NSIS, uninstall anything, or modify a Windows registration.
const SCRIPT: &str = include_str!("../../../packaging/windows/install_per_user.nsi");
const HELPER: &str = include_str!("../../../packaging/windows/owned_windows_files.nsh");

fn body(name: &str) -> String {
    let source = SCRIPT.replace("\r\n", "\n");
    source
        .split_once(&format!("Function {name}\n"))
        .unwrap()
        .1
        .split_once("\nFunctionEnd")
        .unwrap()
        .0
        .into()
}
fn before(src: &str, a: &str, b: &str) {
    assert!(
        src.find(a).unwrap() < src.find(b).unwrap(),
        "{a} must come before {b}"
    );
}
fn commands(text: &str) -> Vec<&str> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with(';'))
        .map(|line| line.split_once(" ;").map_or(line, |s| s.0).trim())
        .collect()
}

fn finalize(preflight: &str, registry: bool, after: &str) -> (Vec<&'static str>, &'static str) {
    let text = body("un.FinalizeRegistration");
    let lines = commands(&text);
    let mut issue = "";
    let (mut action, mut path, mut expected) = ("", "", "");
    let mut result = Vec::new();
    let mut next = 0;
    let label = |name: &str| {
        lines
            .iter()
            .position(|l| l.strip_suffix(':') == Some(name))
            .unwrap()
    };
    for _ in 0..128 {
        if next == lines.len() {
            return (result, issue);
        }
        let cmd = lines[next];
        next += 1;
        match cmd {
            "Call un.VerifyUninstaller" => {
                assert_eq!(action, "verify");
                result.push("verify-self");
                if !matches!(preflight, "matched" | "missing") {
                    issue = "mismatch"
                }
            }
            "Call un.RemoveRegistration" => {
                result.push("registration");
                if !registry {
                    issue = "retained"
                }
            }
            "StrCmp $Issue \"\" 0 done" => {
                if !issue.is_empty() {
                    next = label("done")
                }
            }
            "Call un.CheckOwnedFile" => {
                assert_eq!(
                    (action, path, expected),
                    (
                        "remove",
                        r"$INSTDIR\vk-display-uninstall.exe",
                        "$InstalledUninstallerSha"
                    )
                );
                result.push("remove-self")
            }
            "RMDir \"$INSTDIR\"" => result.push("empty-dir"),
            "Goto done" => next = label("done"),
            "empty_dir:" | "done:" => {}
            _ if cmd.starts_with("StrCpy $OwnedAction ") => action = cmd.split('"').nth(1).unwrap(),
            _ if cmd.starts_with("StrCpy $OwnedPath ") => path = cmd.split('"').nth(1).unwrap(),
            _ if cmd.starts_with("StrCpy $OwnedExpected ") => {
                expected = cmd.split('"').nth(1).unwrap()
            }
            _ if cmd.starts_with("StrCmp $OwnedResult ") => {
                let (value, branch) = cmd
                    .strip_prefix("StrCmp $OwnedResult ")
                    .unwrap()
                    .split_once(' ')
                    .unwrap();
                if value.trim_matches('"') == after {
                    next = label(branch)
                }
            }
            _ if cmd.starts_with("StrCpy $Issue \"The registration was removed,") => {
                issue = "after"
            }
            _ => panic!("unexpected finalization command: {cmd}"),
        }
    }
    panic!("registration test exceeded the instruction bound")
}
#[test]
fn failed_verification_or_registration_removal_preserves_self() {
    assert_eq!(
        finalize("blocked", true, "matched"),
        (vec!["verify-self"], "mismatch")
    );
    assert_eq!(
        finalize("matched", false, "matched"),
        (vec!["verify-self", "registration"], "retained")
    );
}
#[test]
fn remove_registration_before_self_and_empty_directory() {
    for value in ["matched", "missing"] {
        assert_eq!(
            finalize("matched", true, value),
            (
                vec!["verify-self", "registration", "remove-self", "empty-dir"],
                ""
            )
        );
    }
    let unreg = body("un.RemoveRegistration");
    before(&unreg, "RegDeleteKeyExW", "RegOpenKeyExW");
    assert!(unreg.contains("StrCmp $0 \"2\" 0 done"));
    assert!(!SCRIPT.contains("DeleteRegKey "));
}
#[test]
fn remaining_unverified_executable_cannot_report_success() {
    assert_eq!(
        finalize("matched", true, "blocked"),
        (vec!["verify-self", "registration", "remove-self"], "after")
    );
}
#[test]
fn confirmation_and_fixed_member_list_precede_cleanup() {
    let script = SCRIPT.replace("\r\n", "\n");
    let (pre, post) = script
        .split_once("Section \"Uninstall\"\n")
        .unwrap()
        .1
        .split_once("confirmed:\n")
        .unwrap();
    assert!(!pre.contains("StrCpy $OwnedAction \"remove\""));
    assert!(pre.contains("IDOK confirmed\n  Abort"));
    before(
        pre,
        "StrCpy $OwnedAction \"verify\"",
        "Call un.ProcessOwnedFiles",
    );
    before(
        post,
        "Call un.CheckOwnedInstall",
        "StrCpy $OwnedAction \"remove\"",
    );
    before(
        post,
        "StrCpy $OwnedAction \"remove\"",
        "Call un.ProcessOwnedFiles",
    );
    before(
        post,
        "Call un.ProcessOwnedFiles",
        "Call un.FinalizeRegistration",
    );
    let members = body("un.ProcessOwnedFiles");
    let names: Vec<_> = members
        .lines()
        .filter(|l| l.contains("ProcessOwnedFile"))
        .map(|l| l.split('"').nth(1).unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "vk-daemon.exe",
            "vk-studio.exe",
            "LICENSE",
            "SOURCE-AND-NOTICES.zip",
            "INSTALLATION.txt"
        ]
    );
    assert!(
        body("un.CheckOwnedInstall").contains("StrCpy $CheckedPath \"$INSTDIR\\portable.flag\"")
    );
    assert!(!script.contains("\n  Delete "));
    assert!(!script.contains("\n  RMDir /r "));
}
#[test]
fn same_handle_verification_precedes_disposition_and_absence_check() {
    let script = HELPER.replace("\r\n", "\n");
    before(&script, "GetFinalPathNameByHandleW", "ReadFile");
    let comparison = "StrCmp $OwnedActual $OwnedExpected 0 cleanup";
    before(&script, "BCryptFinishHash", comparison);
    before(&script, comparison, "SetFileInformationByHandle(p r0");
    assert!(
        script.find("SetFileInformationByHandle(p r0").unwrap()
            < script.rfind("GetFileAttributesW").unwrap()
    );
    assert_eq!(script.matches("kernel32::CreateFileW").count(), 1);
    assert!(script.contains("System::Alloc 65536"));
    assert!(!script.contains("MapViewOfFile"));
    let cleanup = script.split_once("\ncleanup:").unwrap().1;
    before(cleanup, "BCryptDestroyHash", "BCryptCloseAlgorithmProvider");
    for cmd in [
        "System::Free $1",
        "System::Free $5",
        "kernel32::CloseHandle(p r0)",
    ] {
        assert!(cleanup.contains(cmd))
    }
}

#[derive(Default, Debug)]
enum Failure {
    #[default]
    None,
    Read(usize, i64, i64),
    Update(usize),
    Changed,
    Finish,
}
fn reg(token: &str) -> usize {
    token.strip_prefix('$').unwrap().parse().unwrap()
}
fn value(registers: &[i64; 10], token: &str) -> i64 {
    if token.starts_with('$') {
        registers[reg(token)]
    } else {
        token.trim_matches('"').parse().unwrap()
    }
}

/// Interpret the actual loop's branch targets. Simulated APIs return only
/// counts and status: no file access, hashing API or Windows execution.
fn trace(size: i64, failure: Failure) -> (bool, Vec<i64>, Vec<i64>) {
    let script = HELPER.replace("\r\n", "\n");
    let body = script
        .split_once("  StrCpy $3 $6\n")
        .unwrap()
        .1
        .split_once("  System::Call 'crypt32")
        .unwrap()
        .0;
    let lines = commands(body);
    let mut regs = [0; 10];
    regs[3] = size;
    regs[6] = size;
    let (mut requests, mut hashed) = (Vec::new(), Vec::new());
    let (mut next, mut supplied) = (0, 0);
    let jump = |branch: &str, pos: usize| {
        if branch == "0" {
            pos
        } else {
            lines
                .iter()
                .position(|l| l.strip_suffix(':') == Some(branch))
                .unwrap_or(usize::MAX)
        }
    };
    for _ in 0..256 {
        if next >= lines.len() {
            return (next == lines.len(), requests, hashed);
        }
        let line = lines[next];
        next += 1;
        if line.ends_with(':') {
            continue;
        }
        let words: Vec<_> = line.split_whitespace().collect();
        match words.as_slice() {
            ["StrCpy", to, from] => regs[reg(to)] = value(&regs, from),
            ["StrCmp", a, b, equal, rest @ ..] => {
                next = jump(
                    if value(&regs, a) == value(&regs, b) {
                        equal
                    } else {
                        rest.first().unwrap_or(&"0")
                    },
                    next,
                )
            }
            ["IntCmp", a, b, equal, less, more] => {
                let (x, y) = (value(&regs, a), value(&regs, b));
                next = jump(
                    if x == y {
                        equal
                    } else if x < y {
                        less
                    } else {
                        more
                    },
                    next,
                );
            }
            ["IntOp", to, a, "-", b] => regs[reg(to)] = value(&regs, a) - value(&regs, b),
            ["System::Call", ..] => match line
                .strip_prefix("System::Call '")
                .unwrap()
                .strip_suffix('\'')
                .unwrap()
            {
                api @ ("kernel32::ReadFile(p r0, p r1, i r8, *i .r9, p 0) i.r7"
                | "kernel32::ReadFile(p r0, p r1, i 1, *i .r9, p 0) i.r7") => {
                    let amount = if api.contains("i r8,") { regs[8] } else { 1 };
                    assert!((1..=65536).contains(&amount));
                    requests.push(amount);
                    let (ok, count) = match failure {
                        Failure::Read(index, status, count) if index == requests.len() => {
                            (status, count)
                        }
                        _ => (1, amount.min((size - supplied).max(0))),
                    };
                    regs[7] = ok;
                    regs[9] = count;
                    supplied += count;
                }
                "bcrypt::BCryptHashData(p r2, p r1, i r9, i 0) i.r7" => {
                    hashed.push(regs[9]);
                    regs[7] = if matches!(failure,Failure::Update(n) if n==hashed.len()) {
                        -1
                    } else {
                        0
                    };
                }
                "kernel32::GetFileSize(p r0, *i .r9) i.r8" => {
                    regs[9] = 0;
                    regs[8] = if matches!(failure, Failure::Changed) {
                        size + 1
                    } else {
                        size
                    };
                }
                "bcrypt::BCryptFinishHash(p r2, p r5, i 32, i 0) i.r7" => {
                    regs[7] = if matches!(failure, Failure::Finish) {
                        -1
                    } else {
                        0
                    };
                }
                _ => panic!("unexpected API: {line}"),
            },
            _ => panic!("unexpected instruction: {line}"),
        }
    }
    panic!("hash loop exceeded the instruction bound")
}
#[test]
fn chunk_reads_require_checked_eof() {
    for chunks in [vec![1], vec![65536], vec![65536, 65536, 17]] {
        let mut requested = chunks.clone();
        requested.push(1);
        assert_eq!(
            trace(chunks.iter().sum(), Failure::None),
            (true, requested, chunks)
        );
    }
}
#[test]
fn read_hash_size_and_eof_errors_stop_before_match() {
    use Failure::*;
    for (outcome, requested, hashed) in [
        (Read(1, 0, 0), vec![65536], vec![]),
        (Read(2, 0, 0), vec![65536, 7], vec![65536]),
        (Read(2, 1, 0), vec![65536, 7], vec![65536]),
        (Read(2, 1, 4), vec![65536, 7], vec![65536]),
        (Read(3, 0, 0), vec![65536, 7, 1], vec![65536, 7]),
        (Read(3, 1, 1), vec![65536, 7, 1], vec![65536, 7]),
        (Update(2), vec![65536, 7], vec![65536, 7]),
        (Changed, vec![65536, 7, 1], vec![65536, 7]),
        (Finish, vec![65536, 7, 1], vec![65536, 7]),
    ] {
        assert_eq!(trace(65543, outcome), (false, requested, hashed));
    }
}
