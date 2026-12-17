//! Compare the contents of a trusted unsigned NSIS setup to its portable
//! build. The only program run is a caller-supplied, trusted 7-Zip.
use crate::{
    archive::{MAX_ARCHIVE, compare_materials},
    check_sidecar, file_digest,
    installer::{self, NOTICES, OWNED_PAYLOAD},
    pe,
};
use anyhow::{Context, Result, bail, ensure};
use std::{
    fs::{self, File},
    io::{self, Read, Seek},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const PLUGIN: &str = "$PLUGINSDIR/System.dll";
const GUEST_INPUT: &str = r"C:\VKDisplaySmokeInput";
const CHECKLIST: &str = r"VK Display — first-install smoke in a disposable Windows guest only.

1. Confirm you are looking at the Windows Sandbox guest, not the host desktop.
   This kit does not launch Setup. Do not open the EXE outside the guest.
2. In the guest, compare Setup's SHA-256 with the included sidecar before running it.
   Optional: in the guest only, place a harmless marker in a scratch portable
   folder and a sentinel at the guest %APPDATA%\vk-display\config.toml.
   Never copy settings from the real user profile.
3. Open Setup from C:\VKDisplaySmokeInput inside the guest. Refuse elevation.
   Try an already present or portable folder: Setup should refuse to reuse it.
   Then select a new folder under the guest's %LOCALAPPDATA%\Programs,
   such as VK Display Smoke, and finish.
4. Confirm both EXEs are in that folder and portable.flag is not. Check Programs
   and Features for the current-user entry and verify the two optional sentinels
   are unchanged. Studio and the daemon should not have been started by Setup.
   A second attempt without removing the installation should be refused.
5. Close the guest without copying guest changes back. This plan does not test
   app launch, USB, rollback, upgrade, uninstall or Authenticode.
";

#[derive(clap::Args)]
pub(crate) struct Args {
    #[arg(long)]
    setup: PathBuf,
    #[arg(long)]
    portable_zip: PathBuf,
    #[arg(long)]
    revision: String,
    /// Trusted local 7z or 7zz executable.
    #[arg(long, default_value = "7z")]
    seven_zip: PathBuf,
    /// Windows only: create a fresh manual Sandbox kit, never open it.
    #[arg(long)]
    sandbox_dir: Option<PathBuf>,
}

struct Checked {
    setup: PathBuf,
    digest: String,
    materials: usize,
    languages: usize,
}

fn check_listing(mut names: Vec<String>) -> Result<()> {
    let mut expected: Vec<_> = OWNED_PAYLOAD.iter().map(|x| x.1).chain([PLUGIN]).collect();
    names.sort();
    expected.sort();
    ensure!(
        names == expected,
        "unexpected, missing or duplicate files in setup payload"
    );
    Ok(())
}

fn listed_files(text: &str) -> Result<Vec<String>> {
    let mut lines = text.lines();
    let mut nsis = false;
    for line in lines.by_ref() {
        if line == "----------" {
            ensure!(nsis, "expected a 7-Zip listing of an NSIS setup");
            return Ok(lines
                .filter_map(|l| l.strip_prefix("Path = "))
                .map(|n| n.replace('\\', "/"))
                .collect());
        }
        nsis |= line == "Type = Nsis";
    }
    bail!("expected a 7-Zip listing of an NSIS setup")
}

fn seven_zip(program: &Path, mode: &str, setup: &Path, output: &Path) -> Result<String> {
    let mut cmd = Command::new(program);
    cmd.arg(mode).arg("-sccUTF-8");
    if mode == "l" {
        cmd.arg("-slt");
    }
    if mode == "x" {
        let mut path = std::ffi::OsString::from("-o");
        path.push(output);
        cmd.arg("-y").arg(path);
    }
    // Capture into a private temporary file rather than risk blocking the
    // timeout loop when a verbose child fills its stdout pipe.
    let mut log = tempfile::tempfile()?;
    let mut child = cmd
        .arg("--")
        .arg(setup)
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(Stdio::inherit())
        .spawn()
        .context("trusted 7-Zip not found")?;
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            ensure!(status.success(), "7-Zip {mode} failed: {status}");
            break;
        }
        if start.elapsed() >= Duration::from_secs(120) {
            let _ = child.kill();
            let _ = child.wait();
            bail!("7-Zip {mode} timed out");
        }
        std::thread::sleep(Duration::from_millis(40));
    }
    log.rewind()?;
    let mut text = String::new();
    log.take(4 * 1024 * 1024 + 1).read_to_string(&mut text)?;
    ensure!(text.len() <= 4 * 1024 * 1024, "7-Zip output exceeded limit");
    Ok(text)
}

fn kind(item: &Path) -> Result<fs::FileType> {
    let meta = item.symlink_metadata()?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(
            meta.file_attributes() & 0x400 == 0,
            "unexpected extracted reparse point"
        );
    }
    Ok(meta.file_type())
}

fn extracted(root: &Path) -> Result<Vec<String>> {
    let mut names = Vec::new();
    for item in fs::read_dir(root)? {
        let item = item?;
        let ty = kind(&item.path())?;
        let name = item
            .file_name()
            .into_string()
            .map_err(|_| anyhow::anyhow!("invalid setup member name"))?;
        if ty.is_file() {
            names.push(name)
        } else if name == "$PLUGINSDIR" && ty.is_dir() {
            for child in fs::read_dir(item.path())? {
                let child = child?;
                ensure!(
                    kind(&child.path())?.is_file(),
                    "unexpected NSIS plugin entry"
                );
                names.push(format!("{name}/{}", child.file_name().to_string_lossy()));
            }
        } else {
            bail!("unexpected extracted directory or non-regular file")
        }
    }
    Ok(names)
}

fn compare_setup(
    setup: &Path,
    version: &str,
    work: &Path,
    mut seven: impl FnMut(&str, &Path, &Path) -> Result<String>,
) -> Result<Checked> {
    let desired = format!("vk-display-v{version}-windows-x64-setup.exe");
    ensure!(
        setup.file_name().and_then(|n| n.to_str()) == Some(&desired)
            && (1..=MAX_ARCHIVE).contains(&setup.metadata()?.len()),
        "setup filename or size does not match the supported release"
    );
    let digest = file_digest(setup)?;
    check_sidecar(setup, &digest)?;
    let languages = pe::verify_user_manifest(setup)?;
    let extracted_dir = work.join("extracted");
    fs::create_dir(&extracted_dir)?;
    check_listing(listed_files(&seven("l", setup, &extracted_dir)?)?)?;
    seven("t", setup, &extracted_dir)?;
    seven("x", setup, &extracted_dir)?;
    check_listing(extracted(&extracted_dir)?)?;
    let approved = work.join("approved");
    for (_, name) in OWNED_PAYLOAD {
        if name != NOTICES {
            ensure!(
                file_digest(&extracted_dir.join(name))? == file_digest(&approved.join(name))?,
                "setup payload differs from portable build: {name}"
            );
        }
    }
    let materials = compare_materials(&extracted_dir.join(NOTICES), &approved.join(NOTICES))?;
    ensure!(
        file_digest(setup)? == digest,
        "setup changed during verification"
    );
    Ok(Checked {
        setup: setup.to_owned(),
        digest,
        materials,
        languages,
    })
}

fn sandbox_xml(input: &str) -> Result<String> {
    let path = input.replace('/', "\\");
    ensure!(
        path.len() > 3
            && path.as_bytes()[0].is_ascii_alphabetic()
            && path.as_bytes()[1..3] == *b":\\"
            && !path.split('\\').any(|p| p == "..")
            && !path.chars().any(char::is_control),
        "Sandbox input must be a dedicated absolute local Windows folder"
    );
    let host = path
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    Ok(format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<Configuration>
  <Networking>Disable</Networking>
  <ClipboardRedirection>Disable</ClipboardRedirection>
  <PrinterRedirection>Disable</PrinterRedirection>
  <AudioInput>Disable</AudioInput>
  <VideoInput>Disable</VideoInput>
  <vGPU>Disable</vGPU>
  <ProtectedClient>Enable</ProtectedClient>
  <MappedFolders>
    <MappedFolder>
      <HostFolder>{host}</HostFolder>
      <SandboxFolder>{GUEST_INPUT}</SandboxFolder>
      <ReadOnly>true</ReadOnly>
    </MappedFolder>
  </MappedFolders>
</Configuration>"#
    ))
}

fn write_kit(checked: &Checked, folder: &Path, xml: &str) -> Result<PathBuf> {
    fs::create_dir(folder)?;
    let input = folder.join("input");
    fs::create_dir(&input)?;
    let name = checked
        .setup
        .file_name()
        .and_then(|n| n.to_str())
        .context("invalid Setup name")?;
    let target = input.join(name);
    io::copy(
        &mut File::open(&checked.setup)?,
        &mut File::create_new(&target)?,
    )?;
    ensure!(
        file_digest(&target)? == checked.digest,
        "setup changed before copying; no Windows Sandbox configuration was written"
    );
    fs::write(
        input.join(format!("{name}.sha256")),
        format!("{}  {name}\n", checked.digest),
    )?;
    fs::write(input.join("CHECKLIST.txt"), CHECKLIST)?;
    let plan = folder.join("FreshInstallSmoke.wsb");
    fs::write(&plan, xml)?;
    Ok(plan)
}

pub(crate) fn run(args: Args) -> Result<()> {
    if args.sandbox_dir.is_some() && !cfg!(windows) {
        clap::Error::raw(
            clap::error::ErrorKind::ArgumentConflict,
            "--sandbox-dir is Windows-only; omit it for offline verification\n",
        )
        .exit();
    }
    let work = tempfile::Builder::new()
        .prefix("vk-installer-smoke-")
        .tempdir()?;
    let version = installer::stage_payload(
        &args.portable_zip,
        &args.revision,
        &work.path().join("approved"),
    )?;
    let checked = compare_setup(
        &std::path::absolute(&args.setup)?,
        &version,
        work.path(),
        |mode, setup, out| seven_zip(&args.seven_zip, mode, setup, out),
    )?;
    println!(
        "Offline setup smoke passed: RT_MANIFEST/#1 declares asInvoker and uiAccess=false ({} language resource(s)); SHA-256, application payload and {} notices/source records match.",
        checked.languages, checked.materials
    );
    if let Some(output) = args.sandbox_dir {
        let folder = std::path::absolute(output)?;
        let xml = sandbox_xml(
            folder
                .join("input")
                .to_str()
                .context("non-Unicode Sandbox path")?,
        )?;
        let plan = write_kit(&checked, &folder, &xml)?;
        println!(
            "Prepared {}. Open it manually in Windows Sandbox, not the Setup EXE on your host.",
            plan.display()
        );
    }
    println!(
        "Setup was not run; no Windows installation, upgrade or uninstall result is asserted."
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        archive::{self, Files},
        fixtures::*,
    };

    fn listing() -> String {
        let names = OWNED_PAYLOAD
            .iter()
            .map(|x| x.1)
            .chain([PLUGIN])
            .map(|n| format!("Path = {}\r\n", n.replace('/', "\\")))
            .collect::<String>();
        format!("Path = setup.exe\r\nType = Nsis\r\n----------\r\n{names}")
    }
    fn fixture(dir: &Path) -> Checked {
        let path = dir.join(SETUP);
        fs::write(&path, setup(&[xml().as_bytes()], false)).unwrap();
        let digest = file_digest(&path).unwrap();
        fs::write(
            dir.join(format!("{SETUP}.sha256")),
            format!("{digest}  {SETUP}\n"),
        )
        .unwrap();
        Checked {
            setup: path,
            digest,
            materials: 4,
            languages: 1,
        }
    }

    #[test]
    fn only_known_nsis_paths_are_allowed() {
        let source = listing();
        let names = listed_files(&source).unwrap();
        check_listing(names.clone()).unwrap();
        assert!(check_listing(names[1..].to_vec()).is_err());
        for n in ["vk-studio.exe", "config.toml", "portable.flag", "other.exe"] {
            let mut extra = names.clone();
            extra.push(n.into());
            assert!(check_listing(extra).is_err());
        }
        assert!(listed_files(&source.replace("Nsis", "Zip")).is_err());
    }
    #[test]
    fn invokes_only_7zip_and_checks_extracted_payload() {
        let d = tempfile::tempdir().unwrap();
        let test = fixture(d.path());
        let approved = d.path().join("approved");
        fs::create_dir(&approved).unwrap();
        for (_, name) in OWNED_PAYLOAD {
            if name != NOTICES {
                fs::write(approved.join(name), name).unwrap()
            }
        }
        archive::write_zip(
            &approved.join(NOTICES),
            &Files::from([("BUILD.txt".into(), b"build".to_vec())]),
        )
        .unwrap();
        let mut calls = Vec::new();
        let result = compare_setup(&test.setup, VERSION, d.path(), |mode, setup, out| {
            assert_eq!(setup, test.setup);
            calls.push(mode.to_string());
            match mode {
                "l" => return Ok(listing()),
                "t" => {}
                "x" => {
                    fs::create_dir(out.join("$PLUGINSDIR"))?;
                    fs::write(out.join(PLUGIN), "fixture")?;
                    for (_, name) in OWNED_PAYLOAD {
                        fs::copy(approved.join(name), out.join(name))?;
                    }
                    fs::write(out.join("vk-studio.exe"), "different bytes")?;
                }
                _ => panic!("unexpected 7-Zip mode"),
            }
            Ok(String::new())
        });
        assert!(
            result
                .err()
                .unwrap()
                .to_string()
                .contains("payload differs")
        );
        assert_eq!(calls, ["l", "t", "x"]);
    }
    #[test]
    fn sandbox_is_manual_and_maps_only_fresh_readonly_input() {
        let path = r"C:\Users\Maya\Fresh Smoke & Review\input";
        let xml = sandbox_xml(path).unwrap();
        let doc = roxmltree::Document::parse(&xml).unwrap();
        for (key, value) in [
            ("Networking", "Disable"),
            ("ClipboardRedirection", "Disable"),
            ("PrinterRedirection", "Disable"),
            ("AudioInput", "Disable"),
            ("VideoInput", "Disable"),
            ("vGPU", "Disable"),
            ("ProtectedClient", "Enable"),
            ("HostFolder", path),
            ("SandboxFolder", GUEST_INPUT),
            ("ReadOnly", "true"),
        ] {
            let values: Vec<_> = doc
                .descendants()
                .filter(|n| n.has_tag_name(key))
                .filter_map(|n| n.text())
                .collect();
            assert_eq!(values, [value]);
        }
        assert!(!xml.contains("LogonCommand"));
        for invalid in [
            r"\\host\share\input",
            r"relative\input",
            r"C:\",
            r"C:\a\..\b",
        ] {
            assert!(sandbox_xml(invalid).is_err());
        }
        let d = tempfile::tempdir().unwrap();
        let checked = fixture(d.path());
        let out = d.path().join("new-plan");
        let plan = write_kit(&checked, &out, &xml).unwrap();
        assert_eq!(fs::read_to_string(plan).unwrap(), xml);
        let input = out.join("input");
        assert_eq!(fs::read_dir(&input).unwrap().count(), 3);
        check_sidecar(&input.join(SETUP), &checked.digest).unwrap();
        assert!(input.join("CHECKLIST.txt").exists());
        assert!(write_kit(&checked, &out, &xml).is_err());
        fs::write(&checked.setup, "changed").unwrap();
        let changed = d.path().join("changed");
        assert!(write_kit(&checked, &changed, &xml).is_err());
        assert!(!changed.join("FreshInstallSmoke.wsb").exists());
    }
}
