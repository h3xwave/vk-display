//! Run production executables against an isolated demo profile. Changes to
//! lock, sleep, sensors and output are *demo requests*, not host actions.
mod animation;
mod output;
mod pictures;

use crate::{
    control::{Control, update},
    support::{Running, Scratch, checked, file_sha256, timed_output, until},
};
use anyhow::{Context, Result, ensure};
use clap::Parser;
use serde_json::{Value, json};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

type Rgb = [u8; 3];
const GRADIENT: [Rgb; 2] = [[23, 61, 137], [192, 119, 47]];
const RED: Rgb = [245, 20, 7];
const BLUE: Rgb = [4, 58, 239];

#[derive(Parser)]
#[command(
    name = "vk-evidence mock-e2e",
    about = "Run the isolated mock profile, never a physical panel."
)]
struct Args {
    /// Directory containing the compiled executables.
    #[arg(long)]
    bin: PathBuf,
    /// Export the final Studio preview and optional GUI screenshots.
    #[arg(long)]
    evidence: Option<PathBuf>,
    /// Run native Studio screenshot tests (requires a graphical desktop).
    #[arg(long, conflicts_with = "daemon_only")]
    gui: bool,
    #[arg(long)]
    daemon_only: bool,
    /// Verify only the isolated boot mode, without a control listener.
    #[arg(long)]
    boot_only: bool,
    /// Stage the binaries and check settings after a portable restart.
    #[arg(long)]
    portable: bool,
}

fn has_entry(path: &Path, matches: impl Fn(&str) -> bool) -> Result<bool> {
    if !path.try_exists()? {
        return Ok(false);
    }
    for entry in fs::read_dir(path)? {
        if matches(&entry?.file_name().to_string_lossy()) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn boot(daemon: &Path) -> Result<()> {
    let root = Scratch::new()?;
    let cfg = root.path().join("boot.toml");
    fs::write(
        &cfg,
        b"intentionally invalid; boot mode must not import settings",
    )?;
    let mut child = Running(
        Command::new(daemon)
            .args(["serve", "--boot-profile", "--no-tray", "--config"])
            .arg(&cfg)
            .current_dir(root.path())
            .env_remove("VK_DISPLAY_STUDIO_MANAGED_MOCK_INSTANCE")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?,
    );
    until(3.0, 30, || {
        child.check()?;
        Ok(has_entry(&root.path().join("logs"), |s| s.ends_with(".log"))?.then_some(()))
    })
    .context("isolated boot profile did not enter its run loop")?;
    ensure!(
        !has_entry(root.path(), |s| s.ends_with(".ipc-key"))?,
        "boot profile exposed a control endpoint"
    );
    let denied = timed_output(
        Command::new(daemon)
            .args(["ctl", "--config"])
            .arg(&cfg)
            .arg("status"),
        Duration::from_secs(4),
    )?;
    ensure!(!denied.status.success(), "boot profile accepted Studio IPC");
    child.check()?;
    println!("protected boot mode: no imported config, tray or Studio IPC: PASS");
    Ok(())
}

struct Profile {
    root: Scratch,
    daemon: PathBuf,
    studio: PathBuf,
    cfg: PathBuf,
    args: Args,
}

impl Profile {
    fn prepare(args: Args) -> Result<Self> {
        let root = Scratch::new()?;
        let cfg = root.path().join("config.toml");
        let executable = |name: &str, stage: bool| -> Result<PathBuf> {
            let file = format!("{name}{}", env::consts::EXE_SUFFIX);
            let source = args.bin.join(&file);
            if args.portable && stage {
                let dest = root.path().join(file);
                fs::copy(&source, &dest)?;
                Ok(dest)
            } else {
                Ok(source)
            }
        };
        let daemon = executable("vk-daemon", true)?;
        let studio = executable("vk-studio", !args.daemon_only)?;
        if args.portable {
            fs::File::create_new(root.path().join("portable.flag"))?;
        }
        Ok(Self {
            root,
            daemon,
            studio,
            cfg,
            args,
        })
    }

    fn config<'a>(&self, command: &'a mut Command) -> &'a mut Command {
        if !self.args.portable {
            command.arg("--config").arg(&self.cfg);
        }
        command
    }

    fn daemon_cli(&self, args: &[&str]) -> Result<Vec<u8>> {
        checked(
            self.config(Command::new(&self.daemon).arg("ctl"))
                .args(args),
            5,
        )
    }

    fn start(&self) -> Result<(Running, Control)> {
        let trace = self.root.path().join("daemon-stderr.log");
        let mut daemon = Running(
            self.config(Command::new(&self.daemon).args(["serve", "--demo", "--no-tray"]))
                .current_dir(self.root.path())
                .env_remove("VK_DISPLAY_STUDIO_MANAGED_MOCK_INSTANCE")
                .env("VK_DISPLAY_MOCK_TRACE", "1")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(fs::File::create(&trace)?)
                .spawn()?,
        );
        let ctl = Control::ready(&self.root, &mut daemon).with_context(|| {
            if fs::read_to_string(&trace).is_ok_and(|s| s.contains("Operation not permitted")) {
                "cannot start isolated mock IPC: Operation not permitted"
            } else {
                "mock daemon not ready"
            }
        })?;
        let status: Value = serde_json::from_slice(&self.daemon_cli(&["status"])?)?;
        ensure!(
            status["ok"] == true && status["state"]["mock"] == true,
            "expected a mock ctl status"
        );
        Ok((daemon, ctl))
    }

    fn saved(&self) -> Result<Value> {
        Ok(toml::from_str(&fs::read_to_string(&self.cfg)?)?)
    }

    fn mappings(&self) -> Result<bool> {
        has_entry(self.root.path(), |s| {
            s.starts_with("preview-") && s.ends_with(".map")
        })
    }
}

struct Picture(Vec<u8>);
impl Picture {
    fn bmp(bytes: &[u8]) -> Result<Self> {
        ensure!(
            bytes.len() == 54 + 960 * 360 * 3
                && &bytes[..2] == b"BM"
                && bytes[10..14] == 54u32.to_le_bytes()
                && bytes[18..22] == 960i32.to_le_bytes()
                && bytes[22..26] == 360i32.to_le_bytes()
                && bytes[28..30] == 24u16.to_le_bytes(),
            "invalid Studio BMP"
        );
        let mut rgb = Vec::with_capacity(960 * 360 * 3);
        for row in bytes[54..].rchunks_exact(960 * 3) {
            for bgr in row.as_chunks::<3>().0 {
                rgb.extend_from_slice(&[bgr[2], bgr[1], bgr[0]]);
            }
        }
        Ok(Self(rgb))
    }

    fn pixel(&self, x: usize, y: usize) -> Rgb {
        let i = (y * 960 + x) * 3;
        [self.0[i], self.0[i + 1], self.0[i + 2]]
    }

    fn black(&self) -> bool {
        self.0.iter().all(|&b| b == 0)
    }
}

struct Trial<'a> {
    p: &'a Profile,
    ctl: Control,
}

fn frame(state: &Value) -> Result<u64> {
    state["frame_no"].as_u64().context("missing frame number")
}

fn demo_disk_rates(reading: &Value) -> bool {
    // These counters are serialized as doubles, even for integral byte rates.
    reading["disk_read_bps"].as_f64() == Some(6_291_456.0)
        && reading["disk_write_bps"].as_f64() == Some(1_572_864.0)
}

fn radial() -> Value {
    json!({"kind":"radial","colors":GRADIENT,"center":[0,0],"radius":400})
}

impl Trial<'_> {
    fn state(&self) -> Result<Value> {
        self.ctl.state()
    }

    fn action(&self, op: &str) -> Result<Value> {
        Ok(self.ctl.accepted(json!({"op":op}))?["state"].take())
    }

    fn wait(&self, predicate: impl Fn(&Value) -> bool) -> Result<Value> {
        until(5.0, 25, || {
            let state = self.state()?;
            Ok(predicate(&state).then_some(state))
        })
    }

    fn advanced(&self, after: &Value) -> Result<Value> {
        let last = frame(after)?;
        self.wait(|s| s["frame_no"].as_u64().is_some_and(|n| n > last))
    }

    fn apply(&self, config: &Value) -> Result<Value> {
        let result = self.ctl.edit(&self.state()?, config)?;
        self.advanced(&result)?;
        Ok(result)
    }

    fn output(&self) -> Result<Picture> {
        Ok(Picture(self.ctl.framebuffer(true)?.rgb()?))
    }

    fn snap(&self) -> Result<Picture> {
        if self.p.args.daemon_only {
            return Ok(Picture(self.ctl.framebuffer(false)?.rgb()?));
        }
        // Studio creates a new file, never overwriting an earlier capture.
        let temp = tempfile::tempdir_in(self.p.root.path())?;
        let path = temp.path().join("snapshot.bmp");
        checked(
            self.p
                .config(&mut Command::new(&self.p.studio))
                .arg("--snapshot")
                .arg(&path),
            10,
        )?;
        Picture::bmp(&fs::read(path)?)
    }

    fn unchanged(&self, original: &Value, millis: u64) -> Result<()> {
        sleep(Duration::from_millis(millis));
        ensure!(
            frame(&self.state()?)? == frame(original)?,
            "unexpected additional frame"
        );
        Ok(())
    }

    fn finish(&self, daemon: &mut Running) -> Result<()> {
        self.ctl.accepted(json!({"op":"quit"}))?;
        ensure!(
            daemon
                .wait_until(Instant::now() + Duration::from_secs(5))?
                .success(),
            "mock daemon exit failed"
        );
        ensure!(!self.p.mappings()?, "stale preview mapping");
        Ok(())
    }

    fn sensors(&self) -> Result<Value> {
        let base = self.wait(|s| s["reading"]["gpu_pct"].is_number())?;
        let reading = &base["reading"];
        ensure!(reading["ram_total"].as_u64() == Some(32u64 << 30));
        ensure!(
            base["doctor"]["levels"]
                == json!({"usb":"pending","bulk":"pending","official":"pending","descriptor":"pending"})
        );
        let page = self.ctl.accepted(json!({"op":"sensor_page","offset":0}))?;
        let sensors = &page["sensors"];
        ensure!(
            sensors["total"].as_u64().is_some_and(|n| n >= 12)
                && sensors["offset"].as_u64() == Some(0)
        );
        let rows = sensors["rows"].as_array().context("no sensor rows")?;
        ensure!(rows.iter().all(|row| row["source"] == "演示"));
        ensure!(demo_disk_rates(reading), "incorrect demo disk rates");
        ensure!(
            reading["run_sensor_extrema"]
                == json!({
                    "cpu_temp":{"min":54,"max":54},"cpu_watts":{"min":47,"max":47},
                    "gpu_temp":{"min":58,"max":58},"gpu_watts":{"min":137,"max":137}
                })
        );
        ensure!(reading.get("cpu_origin").is_none() && reading.get("gpu_origin").is_none());
        let mut disk = json!({});
        for row in rows.iter().filter(|r| r["group"] == "物理磁盘合计") {
            disk[row["name"].as_str().context("missing disk row name")?] =
                json!([row["value"], row["unit"]]);
        }
        ensure!(disk == json!({"读取速率":["6291456","B/s"],"写入速率":["1572864","B/s"]}));
        ensure!(
            self.ctl
                .accepted(json!({"op":"sensor_page","offset":999999}))?["sensors"]["offset"]
                == 0
        );
        println!("service discovery, mock sensor snapshot and status: PASS");
        Ok(base)
    }

    fn hot_update(&self, base: &Value) -> Result<Value> {
        let mut config = base["config"].clone();
        config["sensor"]["interval_ms"] = json!(5000);
        config["cards"] = json!([
            {"metric":"music","span":2,"accent":[255,110,172,255]},
            {"metric":"memory","span":1,"accent":[114,228,169,255],"border":[31,81,171,255],
             "progress":[25,190,239,255],"highlight":[240,204,88,200]}
        ]);
        config["display"]["flip"] = true.into();
        let linear = json!({"kind":"linear","colors":GRADIENT,"start":[250,500],"end":[750,500]});
        config["background"]["gradient"] = linear.clone();
        config["background"]["dim"] = 0.into();
        config["background"]["effect"] = "off".into();
        let mut bg = config["background"].clone();
        bg["gradient"] = radial();
        bg["dim"] = 42.into();
        bg["effect"] = "stars".into();
        config["presets"][0]["visual"] = json!({"background":bg,"flip":true});
        let start = Instant::now();
        let accepted = self.ctl.edit(base, &config)?;
        ensure!(accepted["persisted"] == false);
        ensure!(self.ctl.request(update(base, &config))?["ok"] == false);
        let mut stale = update(&accepted, &config);
        stale["instance"] = "old_instance".into();
        ensure!(self.ctl.request(stale)?["ok"] == false);
        let mut invalid = update(&accepted, &config);
        invalid["config"]["cards"][0]["span"] = 99.into();
        ensure!(self.ctl.request(invalid)?["ok"] == false);
        self.advanced(base)?;
        println!(
            "config hot update, stale/invalid edit rejection: PASS (new frame within {:.1} ms in this sample)",
            start.elapsed().as_secs_f64() * 1000.0
        );
        self.wait(|s| s["persisted"] == true && self.p.cfg.is_file())?;
        let saved = self.p.saved()?;
        ensure!(saved["cards"] == config["cards"] && saved["display"]["flip"] == true);
        ensure!(saved["background"]["gradient"] == linear);
        ensure!(saved["presets"][0]["visual"] == config["presets"][0]["visual"]);
        ensure!(!has_entry(self.p.root.path(), |s| s.starts_with(".vk-")
            && s.ends_with(".tmp"))?);
        println!("debounced TOML save and atomic replace: PASS");
        Ok(config)
    }

    fn providers(&self, config: &Value) -> Result<()> {
        let mut alternate = config.clone();
        alternate["sensor"]["source"] = "basic".into();
        alternate["sensor"]["interval_ms"] = 1000.into();
        let switched = self.ctl.edit(&self.state()?, &alternate)?;
        let reading = &switched["reading"];
        ensure!(reading.get("gpu_pct") == Some(&Value::Null));
        ensure!(reading.get("disk_read_bps").is_none() && reading.get("disk_write_bps").is_none());
        let current = self.wait(|s| s["reading"]["gpu_pct"].is_number())?;
        let restored = self.ctl.edit(&current, config)?;
        ensure!(restored["reading"].get("gpu_pct") == Some(&Value::Null));
        self.wait(|s| s["reading"]["gpu_pct"].is_number())?;
        println!("provider change clears the previous adapter sample immediately: PASS");
        Ok(())
    }

    fn manual_output(&self) -> Result<()> {
        ensure!(!self.snap()?.black());
        ensure!(self.action("pause")?["paused"] == true);
        let frozen = self.output()?;
        let state = self.state()?;
        let mut flip = state["config"].clone();
        flip["display"]["flip"] =
            (!flip["display"]["flip"].as_bool().context("missing flip")?).into();
        self.ctl.edit(&state, &flip)?;
        self.advanced(&state)?;
        ensure!(self.output()?.0 == frozen.0);
        for (mode, expected) in [("descriptor", true), ("normal", false)] {
            let reply = self
                .ctl
                .accepted(json!({"op":"simulate_doctor","mode":mode}))?;
            ensure!(reply["state"]["doctor"]["descriptor_anomaly"] == expected);
        }
        self.advanced(&self.action("black")?)?;
        let cleared = self.ctl.accepted(json!({"op":"state"}))?;
        ensure!(cleared["state"]["black"] == true);
        ensure!(frame(&cleared["frame_timing"]["render"])? < frame(&cleared["state"])?);
        ensure!(self.snap()?.black());
        self.advanced(&self.action("resume")?)?;
        ensure!(!self.snap()?.black());
        let src = if self.p.args.daemon_only {
            "read-only mapping"
        } else {
            "CLI from separate studio process"
        };
        println!("shared framebuffer ({src}), pause, black, resume: PASS");
        if !self.p.args.daemon_only
            && let Some(dir) = &self.p.args.evidence
        {
            checked(
                self.p
                    .config(&mut Command::new(&self.p.studio))
                    .arg("--snapshot")
                    .arg(dir.join("live-monitor.bmp")),
                10,
            )?;
        }
        Ok(())
    }

    fn status(&self) -> Result<()> {
        let status: Value = serde_json::from_slice(&self.p.daemon_cli(&["status"])?)?;
        let render = &status["frame_timing"]["render"];
        ensure!(frame(render)? > 0 && frame(render)? <= frame(&status["state"])?);
        ensure!(render["elapsed_us"].is_u64() && status["frame_timing"].get("encode").is_none());
        println!("status reports real renderer timing, no mock USB timing: PASS");
        let file = self.p.root.path().join("acceptance-status.json");
        let mut cmd = Command::new(env::current_exe()?);
        cmd.args(["windows-acceptance", "sample"])
            .arg(&file)
            .arg("--daemon")
            .arg(&self.p.daemon);
        checked(self.p.config(&mut cmd).args(["--samples", "1"]), 8)?;
        let report: Value = serde_json::from_slice(&fs::read(file)?)?;
        ensure!(
            report["source"] == "local_ctl_status"
                && report["manual_acceptance"] == "not_evaluated"
        );
        let observation = &report["samples"][0]["snapshot"];
        ensure!(observation["output"]["mode"] == "mock");
        ensure!(frame(&observation["frame_timing"]["render"])? >= frame(render)?);
        ensure!(observation["frame_timing"].get("encode") == Some(&Value::Null));
        ensure!(
            observation["display"]["canvas_flip_180"]
                == status["state"]["config"]["display"]["flip"]
        );
        ensure!(
            ["instance", "config", "reading", "device", "diagnostic"]
                .iter()
                .all(|k| observation.get(*k).is_none())
        );
        println!("read-only acceptance snapshot from real mock daemon: PASS");
        Ok(())
    }

    fn gui(&self, config: &Value) -> Result<()> {
        let dir = self
            .p
            .args
            .evidence
            .as_deref()
            .unwrap_or_else(|| self.p.root.path());
        let mut switch = config.clone();
        switch["display"]["flip"] = false.into();
        switch["cards"] = json!([
            {"metric":"cpu","span":1,"accent":[68,158,222,255]},
            {"metric":"gpu","span":1,"accent":[52,199,89,255]},
            {"metric":"network","span":1,"accent":[175,82,222,255]}
        ]);
        switch["background"]["effect"] = "aurora".into();
        switch["background"]["effect_opacity"] = 90.into();
        switch["background"]["dim"] = 15.into();
        self.ctl.edit(&self.state()?, &switch)?;
        let output = dir.join("studio-live.png");
        checked(
            self.p
                .config(&mut Command::new(&self.p.studio))
                .arg("--smoke-screenshot")
                .arg(&output),
            30,
        )?;
        let mut hashes = std::collections::BTreeSet::new();
        for suffix in ["", "-background", "-themes", "-device"] {
            let file = dir.join(format!("studio-live{suffix}.png"));
            let png = fs::read(&file)?;
            ensure!(png.starts_with(b"\x89PNG\r\n\x1a\n") && png.len() > 3000);
            ensure!(
                hashes.insert(file_sha256(&file)?),
                "each Studio page must show a different image"
            );
        }
        ensure!(self.p.saved()?["cards"][0]["accent"] == json!([90, 200, 250, 255]));
        println!(
            "native Studio edit -> IPC -> persisted revision -> rendered preview, four native views, window exit: PASS (PNG SHA256 {})",
            &file_sha256(&output)?[..16]
        );
        Ok(())
    }

    fn restart(&self, base: &Value) -> Result<()> {
        let saved = self.p.saved()?;
        let (mut daemon, ctl) = self.p.start()?;
        let second = Trial { p: self.p, ctl };
        let state = second.state()?;
        ensure!(state["instance"] != base["instance"]);
        for path in [
            "/cards",
            "/display/flip",
            "/background/gradient",
            "/presets/0/visual",
        ] {
            ensure!(
                saved.pointer(path).is_some()
                    && state["config"].pointer(path) == saved.pointer(path),
                "portable restart lost {path}"
            );
        }
        second.wait(|s| s["frame_no"].as_u64().is_some_and(|n| n > 0))?;
        ensure!(!second.snap()?.black());
        second.finish(&mut daemon)?;
        println!(
            "portable profile beside executables, settings and framebuffer restored after restart: PASS"
        );
        Ok(())
    }
}

pub(crate) fn run(args: &[String]) -> Result<()> {
    let mut args =
        Args::parse_from(std::iter::once("mock-e2e").chain(args.iter().map(String::as_str)));
    args.bin = std::path::absolute(args.bin)?;
    if let Some(out) = args.evidence.as_mut() {
        *out = std::path::absolute(&*out)?;
        fs::create_dir_all(out)?;
    }
    boot(
        &args
            .bin
            .join(format!("vk-daemon{}", env::consts::EXE_SUFFIX)),
    )?;
    if args.boot_only {
        return Ok(());
    }
    let profile = Profile::prepare(args)?;
    let (mut daemon, ctl) = profile.start()?;
    let t = Trial { p: &profile, ctl };
    let base = t.sensors()?;
    let config = t.hot_update(&base)?;
    let night = t.output_checks(&config)?;
    let image = t.picture_checks(&config)?;
    t.animation_checks(&image, &night)?;
    t.providers(&config)?;
    t.manual_output()?;
    t.status()?;
    if profile.args.gui {
        t.gui(&config)?;
    }
    daemon.check()?;
    until(6.0, 25, || Ok((!profile.mappings()?).then_some(())))?;
    t.finish(&mut daemon)?;
    println!("preview mapping reclaimed after inactivity; controlled daemon exit: PASS");
    if profile.args.portable {
        t.restart(&base)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_demo_rates_as_serialized_floats() {
        let sample = json!({"disk_read_bps": 6_291_456.0_f64, "disk_write_bps": 1_572_864.0_f64});
        let mut reading: Value =
            serde_json::from_slice(&serde_json::to_vec(&sample).unwrap()).unwrap();
        assert!(reading["disk_read_bps"].is_f64());
        assert!(demo_disk_rates(&reading));
        reading["disk_read_bps"] = json!(6_291_456.5);
        assert!(!demo_disk_rates(&reading));
        reading["disk_read_bps"] = json!(6_291_456);
        reading["disk_write_bps"] = Value::Null;
        assert!(!demo_disk_rates(&reading));
    }

    #[test]
    fn studio_bmp_coordinates_match_top_down_rgb() {
        let mut file = vec![0u8; 54 + 960 * 360 * 3];
        file[..2].copy_from_slice(b"BM");
        for (offset, value) in [(10, 54u32), (18, 960), (22, 360)] {
            file[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
        file[28..30].copy_from_slice(&24u16.to_le_bytes());
        file[54..57].copy_from_slice(&[10, 20, 30]);
        let last = file.len() - 3;
        file[last..].copy_from_slice(&[40, 50, 60]);
        let image = Picture::bmp(&file).unwrap();
        assert_eq!(image.pixel(0, 359), [30, 20, 10]);
        assert_eq!(image.pixel(959, 0), [60, 50, 40]);
        assert_eq!(image.pixel(1, 1), [0, 0, 0]);
        assert!(!image.black());
        assert!(Picture::bmp(&file[..last]).is_err());
    }
}
