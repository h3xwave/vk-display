#![deny(unsafe_op_in_unsafe_fn)]
use std::{env, error::Error, fs::File, io::BufWriter, path::Path, process::ExitCode};
use vk_core::{
    FRAME_BYTES, RGBA_BYTES, Rotation, encode,
    preview::{test_chart, write_bmp},
};

#[cfg(windows)]
mod windows_usb;

fn main() -> ExitCode {
    if let Err(e) = run() {
        eprintln!("vk-daemon: {e}");
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}
fn run() -> Result<(), Box<dyn Error>> {
    let mut args = env::args_os().skip(1);
    match args.next().as_deref().and_then(|x| x.to_str()) {
        Some("render") => {
            let bmp = args.next().ok_or("missing output BMP")?;
            let binary = args.next().ok_or("missing output wire frame")?;
            if bmp == binary {
                return Err("output files must be distinct".into());
            }
            let rotation = match args.next().as_deref().and_then(|x| x.to_str()) {
                None | Some("90") => Rotation::Cw90,
                Some("270") => Rotation::Ccw90,
                _ => return Err("rotation must be 90 or 270".into()),
            };
            if args.next().is_some() {
                return Err("unexpected extra arguments".into());
            }
            let mut src = vec![0; RGBA_BYTES];
            test_chart(&mut src)?;
            let mut out = vec![0; FRAME_BYTES];
            encode(&src, &mut out, rotation)?;
            use std::io::Write;
            let mut writer = BufWriter::new(File::create_new(Path::new(&bmp))?);
            write_bmp(&mut writer, &src)?;
            writer.flush()?;
            let mut writer = File::create_new(Path::new(&binary))?;
            writer.write_all(&out)?;
            println!(
                "Offline: 960x360 BMP and {}-byte VK03 wire frame; no USB access.",
                out.len()
            );
        }
        Some("probe") if args.next().is_none() => {
            #[cfg(windows)]
            windows_usb::probe()?;
            #[cfg(not(windows))]
            return Err("USB probe is Windows-only; use render for offline validation".into());
        }
        Some("light-test") => {
            let secs = args.next().ok_or("usage: light-test SECONDS")?;
            let secs: u64 = secs.to_str().ok_or("invalid duration")?.parse()?;
            if !(1..=30).contains(&secs) || args.next().is_some() {
                return Err("duration must be 1..=30 seconds".into());
            }
            #[cfg(windows)]
            windows_usb::light_test(secs)?;
            #[cfg(not(windows))]
            return Err("actual USB test only supports Windows".into());
        }
        None | Some("--help") => println!(
            "vk-daemon (Milestone 1)\n  render PREVIEW.bmp FRAME.bin [90|270]\n  probe                      Windows; enumerate only\n  light-test SECONDS         Windows; explicit device write, 1..=30 seconds"
        ),
        _ => return Err("unknown invocation; use --help".into()),
    }
    Ok(())
}
