//! The only allowed native probes are these two fixed, read-only scripts.
//! User input travels as data, not as PowerShell source or executable paths.
#![cfg(any(windows, test))]
use crate::{
    Result,
    upgrade_preflight::{
        local::{Metadata, directory_identity, identity, join, parent, regular},
        windows_path,
    },
};
use anyhow::ensure;
use std::{
    path::Path,
    process::{Command, Stdio},
};

const AUTH: &str = include_str!("verify_authenticode.ps1");
const TASKS: &str = include_str!("startup_task_plan.ps1");
const SECURITY: &str = "Microsoft.PowerShell.Security";
const UTILITY: &str = "Microsoft.PowerShell.Utility";

pub(crate) enum Probe<'a> {
    Authenticode(&'a Path),
    Tasks(&'a [u8]),
}

fn literal(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

fn command(system: &str, fs: &impl Metadata, probe: &Probe<'_>) -> Result<Command> {
    use std::fmt::Write;
    let system = windows_path(system, "Windows system directory")?;
    ensure!(
        system
            .rsplit('\\')
            .next()
            .is_some_and(|s| s.eq_ignore_ascii_case("system32"))
            && !system.contains(';'),
        "unsupported Windows system directory"
    );
    let volume = fs.volume(&system[..2])?;
    let home = join(&system, r"WindowsPowerShell\v1.0");
    let exe = join(&home, "powershell.exe");
    let modules = join(&home, "Modules");
    let verify = |file: &str| -> Result<()> {
        let dir = parent(file);
        let (found, exists) = directory_identity(fs, dir, &volume)?;
        ensure!(
            exists && found == identity(dir, &volume) && regular(fs, file)?,
            "the built-in Windows executable or required module cannot be verified"
        );
        Ok(())
    };
    verify(&exe)?;
    let mut script = format!(
        "$ErrorActionPreference = 'Stop'\n$PSModuleAutoLoadingPreference = 'None'\n\
        if ($PSVersionTable.PSEdition -ne 'Desktop' -or $PSVersionTable.PSVersion.Major -ne 5 -or $PSVersionTable.PSVersion.Minor -ne 1 -or $PSHOME -ine {}) \
        {{ throw 'Unsupported Windows PowerShell installation' }}\n$env:PSModulePath = {}\n",
        literal(&home),
        literal(&modules)
    );
    let required: &[(&str, &[&str])] = match probe {
        Probe::Authenticode(_) => &[
            (SECURITY, &["Get-AuthenticodeSignature"]),
            (UTILITY, &["ConvertTo-Json"]),
        ],
        Probe::Tasks(_) => &[(
            UTILITY,
            &["ConvertFrom-Json", "ConvertTo-Json", "New-Object"],
        )],
    };
    for &(module, commands) in required {
        let base = join(&modules, module);
        let manifest = join(&base, &format!("{module}.psd1"));
        verify(&manifest)?;
        let base = literal(&base);
        writeln!(
            script,
            "$loaded = @(Microsoft.PowerShell.Core\\Import-Module -Name {} -PassThru -ErrorAction Stop)",
            literal(&manifest)
        )?;
        writeln!(
            script,
            "if ($loaded.Count -ne 1 -or $loaded[0].ModuleBase -ine {base}) {{ throw 'Could not verify the imported system module' }}"
        )?;
        for cmd in commands {
            writeln!(
                script,
                "$cmd = Microsoft.PowerShell.Core\\Get-Command -Name '{module}\\{cmd}' -CommandType Cmdlet -ErrorAction Stop"
            )?;
            writeln!(
                script,
                "if ($null -eq $cmd.Module -or $cmd.Module.ModuleBase -ine {base}) {{ throw 'Could not verify the system command provider' }}"
            )?;
        }
    }

    let mut cmd = Command::new(exe);
    cmd.current_dir(&system)
        .env_clear()
        .env("SystemRoot", parent(&system))
        .env("WINDIR", parent(&system))
        .env("PATH", &system)
        .env("PSModulePath", modules)
        .env("PSModuleAnalysisCachePath", "NUL")
        .env("PSDisableModuleAnalysisCacheCleanup", "1")
        .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    match probe {
        Probe::Authenticode(path) => {
            cmd.env("VK_SIGN_CHECK_PATH", path).stdin(Stdio::null());
            script.push_str(AUTH);
        }
        Probe::Tasks(bytes) => {
            ensure!(bytes.is_ascii(), "task request is not ASCII");
            cmd.stdin(Stdio::piped());
            script.push_str(TASKS);
        }
    }
    cmd.arg(script);
    Ok(cmd)
}

#[cfg(windows)]
pub(crate) fn run(probe: Probe<'_>) -> Result<Vec<u8>> {
    use crate::upgrade_preflight::local::Native;
    use std::{
        io::{Read, Write},
        thread,
        time::{Duration, Instant},
    };
    use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;

    ensure!(
        cfg!(target_pointer_width = "64"),
        "a native 64-bit Windows system shell is unavailable"
    );
    let mut buf = vec![0u16; 32768];
    // SAFETY: the writable UTF-16 buffer holds exactly the advertised capacity.
    let n = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
    ensure!(
        n > 0 && n < buf.len(),
        "could not identify the Windows system directory"
    );
    let mut child = command(&String::from_utf16(&buf[..n])?, &Native, &probe)?.spawn()?;
    let timeout = Duration::from_secs(if matches!(probe, Probe::Tasks(_)) {
        20
    } else {
        30
    });
    let start = Instant::now();
    // Drain the result while writing the request, keeping the deadline in the
    // supervising thread even if the command never starts reading stdin.
    thread::scope(|scope| {
        let out = child.stdout.take().expect("piped output");
        let reader = scope.spawn(move || -> std::io::Result<Vec<u8>> {
            let mut data = Vec::new();
            out.take(65537).read_to_end(&mut data)?;
            Ok(data)
        });
        let writer = if let Probe::Tasks(bytes) = probe {
            let mut input = child.stdin.take().expect("piped request");
            Some(scope.spawn(move || input.write_all(bytes)))
        } else {
            None
        };
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    ensure!(status.success(), "native verifier failed");
                    break;
                }
                Ok(None) if start.elapsed() < timeout => thread::sleep(Duration::from_millis(20)),
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    anyhow::bail!("native verifier timed out or became unavailable");
                }
            }
        }
        if let Some(writer) = writer {
            writer
                .join()
                .map_err(|_| anyhow::anyhow!("native request failed"))??;
        }
        let data = reader
            .join()
            .map_err(|_| anyhow::anyhow!("native response failed"))??;
        ensure!(
            data.len() <= 65536 && data.is_ascii(),
            "unsupported native output"
        );
        Ok(data)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::upgrade_preflight::local::{Kind, fixture::Fixture};
    const SYSTEM: &str = r"D:\Windows\System32";
    const HOME: &str = r"D:\Windows\System32\WindowsPowerShell\v1.0";
    fn fixture() -> Fixture {
        let mut fs = Fixture::local();
        fs.volumes.insert("d:".into(), "disk-d".into());
        fs.add(&join(HOME, "powershell.exe"), Kind::File);
        for m in [UTILITY, SECURITY] {
            fs.add(&join(HOME, &format!(r"Modules\{m}\{m}.psd1")), Kind::File);
        }
        fs
    }
    #[test]
    fn uses_only_verified_absolute_module_paths() {
        let fs = fixture();
        let cmd = command(SYSTEM, &fs, &Probe::Authenticode(Path::new("fixture.exe"))).unwrap();
        let script = cmd.get_args().last().unwrap().to_str().unwrap();
        assert!(
            script
                .find("$PSModuleAutoLoadingPreference = 'None'")
                .unwrap()
                < script.find("Import-Module").unwrap()
        );
        for m in [SECURITY, UTILITY] {
            let base = join(HOME, &format!(r"Modules\{m}"));
            assert!(script.contains(&format!(r"Import-Module -Name '{base}\{m}.psd1'")));
            assert!(script.contains(&format!("$cmd.Module.ModuleBase -ine '{base}'")));
        }
        assert!(script.contains(r"Microsoft.PowerShell.Security\Get-AuthenticodeSignature"));
        assert!(script.contains(r"Microsoft.PowerShell.Utility\ConvertTo-Json"));
        let task = command(SYSTEM, &fs, &Probe::Tasks(b"{}")).unwrap();
        let script = task.get_args().last().unwrap().to_str().unwrap();
        assert!(!script.contains(SECURITY));
        for cmd in ["ConvertFrom-Json", "ConvertTo-Json", "New-Object"] {
            assert!(script.contains(&format!("{UTILITY}\\{cmd}")));
        }
    }
    #[test]
    fn rejects_missing_wrong_or_indirect_system_files() {
        let mut fs = fixture();
        let p = Probe::Authenticode(Path::new("fixture.exe"));
        for dir in [
            r"\Windows\System32",
            r"\\machine\Windows\System32",
            r"D:\Windows\SysWOW64",
        ] {
            assert!(command(dir, &fs, &p).is_err());
        }
        let manifest = join(HOME, &format!(r"Modules\{SECURITY}\{SECURITY}.psd1"));
        fs.remove(&manifest);
        assert!(command(SYSTEM, &fs, &p).is_err());
        fs.add(&manifest, Kind::File);
        fs.add(&join(HOME, "Modules"), Kind::Indirect);
        assert!(command(SYSTEM, &fs, &p).is_err());
    }
    #[test]
    fn fixed_environment_and_literal_path_only() {
        let path = Path::new(r"D:\Private Checks\project.exe");
        let cmd = command(SYSTEM, &fixture(), &Probe::Authenticode(path)).unwrap();
        assert_eq!(
            cmd.get_program(),
            std::ffi::OsStr::new(&join(HOME, "powershell.exe"))
        );
        assert_eq!(cmd.get_current_dir(), Some(Path::new(SYSTEM)));
        let args: Vec<_> = cmd.get_args().map(|a| a.to_str().unwrap()).collect();
        assert_eq!(
            &args[..4],
            ["-NoLogo", "-NoProfile", "-NonInteractive", "-Command"]
        );
        assert!(args[4].ends_with(AUTH));
        assert!(!args[4].contains(path.to_str().unwrap()));
        let env: std::collections::BTreeMap<_, _> = cmd
            .get_envs()
            .map(|(k, v)| (k.to_str().unwrap(), v.unwrap().to_str().unwrap()))
            .collect();
        assert_eq!(env.len(), 7);
        assert_eq!(env["VK_SIGN_CHECK_PATH"], path.to_str().unwrap());
        assert_eq!(env["PATH"], SYSTEM);
        assert_eq!(env["PSModulePath"], join(HOME, "Modules"));
        assert_eq!(env["PSModuleAnalysisCachePath"], "NUL");
        assert_eq!(env["PSDisableModuleAnalysisCacheCleanup"], "1");
        assert!(!env.contains_key("PSExecutionPolicyPreference"));
    }
    #[test]
    fn missing_required_module_prevents_command_creation() {
        let mut fs = fixture();
        fs.remove(&join(HOME, &format!(r"Modules\{UTILITY}\{UTILITY}.psd1")));
        assert!(command(SYSTEM, &fs, &Probe::Tasks(b"{}")).is_err());
    }
}
