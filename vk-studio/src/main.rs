#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]
#![deny(unsafe_op_in_unsafe_fn)]
mod ui;
use std::{fs::File, io::BufWriter, process::ExitCode};
use std::{
    io::{self, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use vk_core::{
    RGBA_BYTES,
    preview::{test_chart, write_bmp},
};
use vk_core::{
    config::{Config, default_path},
    ipc::{Endpoint, FrameReader, Request, Response},
};
fn main() -> ExitCode {
    if let Err(e) = run() {
        eprintln!("vk-studio: {e}");
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut cfg = default_path()?;
    let mut args = std::env::args_os().skip(1);
    let mut snap = None;
    let mut smoke = None;
    let mut export = None;
    let mut apply = None;
    let mut monitor = false;
    while let Some(a) = args.next() {
        match a.to_str() {
            Some("--monitor") => monitor = true,
            Some("--config") => cfg = args.next().ok_or("missing configuration path")?.into(),
            Some("--snapshot") => {
                snap = Some(PathBuf::from(args.next().ok_or("missing output path")?))
            }
            Some("--smoke-screenshot") => {
                smoke = Some(PathBuf::from(args.next().ok_or("missing output path")?))
            }
            Some("--apply") => apply = Some(PathBuf::from(args.next().ok_or("missing TOML path")?)),
            Some("--export-chart") => {
                export = Some(PathBuf::from(args.next().ok_or("missing output path")?))
            }
            Some(val) if !val.starts_with('-') && export.is_none() => {
                export = Some(PathBuf::from(val))
            }
            _ => return Err("unexpected argument".into()),
        }
    }
    if [&snap, &smoke, &export, &apply]
        .into_iter()
        .filter(|p| p.is_some())
        .count()
        > 1
    {
        return Err("choose one mode".into());
    }
    if monitor && [&snap, &smoke, &export, &apply].iter().any(|v| v.is_some()) {
        return Err("choose one mode".into());
    }
    if let Some(out) = export {
        let mut pixels = vec![0; RGBA_BYTES];
        test_chart(&mut pixels)?;
        let mut f = BufWriter::new(File::create_new(out)?);
        write_bmp(&mut f, &pixels)?;
        f.flush()?;
        return Ok(());
    }
    if let Some(out) = snap {
        snapshot(&cfg, &out)?;
        return Ok(());
    }
    if let Some(p) = apply {
        if !p.is_file() {
            return Err("TOML input does not exist".into());
        }
        let ep = Endpoint::client(&cfg)?;
        let s = check(ep.send(Request::State)?)?
            .state
            .ok_or_else(|| io::Error::other("no state"))?;
        check(ep.send(Request::Update {
            instance: s.instance,
            base: s.revision,
            config: Box::new(Config::load(&p)?),
            manual_preset: false,
        })?)?;
        check(ep.send(Request::Save)?)?;
        return Ok(());
    }
    #[cfg(windows)]
    let _instance = match ui::win::single(monitor) {
        Some(h) => h,
        None => return Ok(()),
    };
    ui::launch(cfg, smoke, monitor)?;
    Ok(())
}
fn check(x: Response) -> io::Result<Response> {
    if x.ok {
        Ok(x)
    } else {
        Err(io::Error::other(
            x.error.unwrap_or_else(|| "IPC rejected".into()),
        ))
    }
}
fn snapshot(config: &Path, path: &Path) -> io::Result<()> {
    let ep = Endpoint::client(config)?;
    let id = check(ep.send(Request::Frame)?)?
        .frame_id
        .ok_or_else(|| io::Error::other("no frame ID"))?;
    let r = FrameReader::open(ep.root(), &id)?;
    let mut pixels = vec![0; RGBA_BYTES];
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if r.read(0, &mut pixels)?.is_some() {
            let mut f = BufWriter::new(File::create_new(path)?);
            write_bmp(&mut f, &pixels)?;
            f.flush()?;
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(40));
    }
    Err(io::Error::new(io::ErrorKind::TimedOut, "no rendered frame"))
}
