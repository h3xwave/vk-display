#![forbid(unsafe_code)]
use std::{fs::File, io::BufWriter, process::ExitCode};
use vk_core::{
    RGBA_BYTES,
    preview::{test_chart, write_bmp},
};
fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1);
    let Some(path) = args.next() else {
        println!(
            "vk-studio (Milestone 1 placeholder): supply a new filename to export the offline test chart BMP. Native editor and IPC are not implemented."
        );
        return ExitCode::SUCCESS;
    };
    if args.next().is_some() {
        eprintln!("usage: vk-studio [PREVIEW.bmp]");
        return ExitCode::FAILURE;
    }
    let mut pixels = vec![0; RGBA_BYTES];
    test_chart(&mut pixels).expect("fixed size buffer");
    use std::io::Write;
    let result = File::create_new(path)
        .map(BufWriter::new)
        .and_then(|mut w| {
            write_bmp(&mut w, &pixels)?;
            w.flush()
        });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
