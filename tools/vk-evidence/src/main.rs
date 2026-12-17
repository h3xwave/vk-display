//! Developer and operator checks. No device commands or installed services here.
#![deny(unsafe_op_in_unsafe_fn)]

mod check_wire;
mod compare;
mod control;
mod counters;
mod measure_preview;
mod mock_e2e;
mod observation;
mod sample_soak;
mod status_snapshot;
mod support;
mod windows_acceptance;

use std::process::ExitCode;

const USAGE: &str = "vk-evidence <command> [options]
  check-wire          Verify offline BMP and wire fixtures
  mock-e2e            Drive a private demo daemon and optional Studio
  measure-preview     Measure a mock build, or compare two existing reports
  sample-soak         Observe existing process counters
  windows-acceptance  Record or review acceptance evidence
Use vk-evidence <command> --help for command-specific options.";

fn run(args: &[String]) -> Result<bool, String> {
    let Some((command, rest)) = args.split_first() else {
        return Err(USAGE.into());
    };
    match command.as_str() {
        "--help" | "-h" => println!("{USAGE}"),
        "check-wire" => check_wire::run(rest)?,
        "windows-acceptance" => return windows_acceptance::run(rest),
        "sample-soak" => return sample_soak::run(rest),
        "mock-e2e" => mock_e2e::run(rest).map_err(|e| format!("{e:#}"))?,
        "measure-preview" => measure_preview::run(rest).map_err(|e| format!("{e:#}"))?,
        _ => return Err(format!("Unknown command: {command}\n{USAGE}")),
    }
    Ok(true)
}

fn main() -> ExitCode {
    let args = std::env::args_os()
        .skip(1)
        .map(|arg| {
            arg.into_string()
                .map_err(|_| "Arguments must be valid Unicode".to_string())
        })
        .collect::<Result<Vec<_>, _>>();
    match args.and_then(|args| run(&args)) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            eprintln!("vk-evidence: {e}");
            ExitCode::from(2)
        }
    }
}
