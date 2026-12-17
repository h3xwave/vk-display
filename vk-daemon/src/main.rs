#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]
#![deny(unsafe_op_in_unsafe_fn)]
mod event_log;
mod live_banner;
mod local_json;
mod local_number;
mod managed_exit;
mod output_color;
mod output_spectrum;
mod page_rotation;
#[cfg(any(windows, test))]
mod preset_menu;
mod render;
mod rolling_context;
mod sensor_extrema;
mod sensors;
mod service;
mod session_blank;
mod startup;
mod system_volume;
mod text_font;
mod thermal_history;
#[cfg(not(any(windows, target_os = "linux")))]
compile_error!("vk-display supports Windows and Linux simulation");
#[cfg(any(windows, test))]
mod adlx;
#[cfg(windows)]
mod desktop;
#[cfg(any(windows, test))]
mod disk_capacity;
#[cfg(any(windows, test))]
pub mod disk_io;
#[cfg(windows)]
mod foreground;
#[cfg(any(windows, test))]
mod lhm;
#[cfg(windows)]
mod media;
#[cfg(any(windows, test))]
mod media_permission;
#[cfg(any(windows, test))]
mod nvml;
mod sink;
use std::{env, error::Error, ffi::OsString, io, path::Path, process::ExitCode};
use vk_core::{
    FRAME_BYTES, Rotation,
    config::Config,
    usb_onboarding::{Blocker, Check},
};

#[cfg(windows)]
mod windows_usb;

fn main() -> ExitCode {
    #[cfg(windows)]
    if std::env::args_os().nth(1).as_deref() != Some(std::ffi::OsStr::new("serve")) {
        use windows_sys::Win32::{
            Foundation::INVALID_HANDLE_VALUE,
            System::Console::{
                ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_OUTPUT_HANDLE,
            },
        };
        let h = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) };
        if h.is_null() || h == INVALID_HANDLE_VALUE {
            unsafe {
                AttachConsole(ATTACH_PARENT_PROCESS);
            }
        }
    }
    if let Err(e) = run() {
        eprintln!("vk-daemon: {e}");
        if e.downcast_ref::<managed_exit::ObservedPanic>()
            .is_some_and(|panic| panic.reported())
        {
            ExitCode::from(vk_core::managed_exit::PANIC_CODE)
        } else {
            ExitCode::FAILURE
        }
    } else {
        ExitCode::SUCCESS
    }
}
fn emit_check(result: Check) -> Result<(), Box<dyn Error>> {
    use io::Write;
    let mut out = io::stdout().lock();
    serde_json::to_writer(&mut out, &result)?;
    writeln!(out)?;
    Ok(())
}

fn take_guided_usb(
    args: &mut impl Iterator<Item = OsString>,
) -> Result<service::GuidedUsb, Blocker> {
    fn take(args: &mut impl Iterator<Item = OsString>) -> Result<String, Blocker> {
        args.next()
            .and_then(|value| value.into_string().ok())
            .ok_or(Blocker::RecheckRequired)
    }
    let target = take(args)?.parse()?;
    let instance = take(args)?;
    let issued_ms = take(args)?.parse().map_err(|_| Blocker::RecheckRequired)?;
    if !vk_core::usb_onboarding::valid_instance(&instance) {
        return Err(Blocker::RecheckRequired);
    }
    Ok(service::GuidedUsb {
        target,
        instance,
        issued_ms,
    })
}

fn run() -> Result<(), Box<dyn Error>> {
    let mut args = env::args_os().skip(1);
    match args.next().as_deref().and_then(|x| x.to_str()) {
        Some("serve") => {
            let mut options = service::Options::default();
            while let Some(x) = args.next() {
                match x.to_str() {
                    Some("--config") => {
                        options.config = Some(args.next().ok_or("missing config path")?.into())
                    }
                    Some("--usb") => options.usb = true,
                    Some("--demo") => options.demo = true,
                    Some("--no-tray") => options.tray = false,
                    Some("--boot-profile") => options.boot_profile = true,
                    Some("--studio-usb-confirmed") if options.guided_usb.is_none() => {
                        options.guided_usb = Some(take_guided_usb(&mut args)?);
                    }
                    _ => return Err("unknown serve option".into()),
                }
            }
            let guided = options.guided_usb.is_some();
            if let Err(error) = managed_exit::run(options) {
                if guided {
                    // Studio reads only this bounded typed report, not setup/driver
                    // strings, paths, or a best-effort parse of human logs.
                    let reason = error
                        .downcast_ref::<io::Error>()
                        .and_then(io::Error::get_ref)
                        .and_then(|e| e.downcast_ref::<Blocker>())
                        .copied()
                        .unwrap_or(Blocker::RecheckRequired);
                    emit_check(Check::Blocked { reason })?;
                }
                return Err(error);
            }
        }
        Some("ctl") => {
            use vk_core::ipc::{Endpoint, Request};
            let mut config = vk_core::config::default_path()?;
            let mut cmd = args.next().ok_or("missing control operation")?;
            if cmd == "--config" {
                config = args.next().ok_or("missing config path")?.into();
                cmd = args.next().ok_or("missing control operation")?;
            }
            let request = match cmd.to_str() {
                Some("status") => Request::State,
                Some("banner") => {
                    let text = ctl_banner_text(&mut args)?;
                    let current = Endpoint::client(&config)?.send(Request::State)?;
                    let status = current
                        .state
                        .filter(|s| current.ok && s.banner_supported)
                        .ok_or("the connected daemon does not support local banners")?;
                    Request::ShowBanner {
                        instance: status.instance,
                        base: status.revision,
                        text,
                    }
                }
                Some("push-number") => {
                    let value = ctl_number(&mut args)?;
                    let (status, generation) = ctl_number_target(&config)?;
                    Request::PushNumber {
                        instance: status.instance,
                        base: status.revision,
                        generation,
                        value,
                    }
                }
                Some("push-pair") => {
                    let values = ctl_push_pair(&mut args, io::stdin())?;
                    let (status, generation) = ctl_number_target(&config)?;
                    match status.number_pair_input {
                        None => {
                            return Err(
                                "the connected daemon does not support local number pairs".into()
                            );
                        }
                        Some(false) => return Err("local pair input is disabled in Studio".into()),
                        Some(true) => {}
                    }
                    Request::PushNumberPair {
                        instance: status.instance,
                        base: status.revision,
                        generation,
                        values,
                    }
                }
                Some("probe") => Request::Probe,
                Some("pause") => Request::Pause,
                Some("resume") => Request::Resume,
                Some("black") => Request::Black,
                Some("reconnect") => Request::Reconnect,
                Some("save") => Request::Save,
                Some("quit") => Request::Quit,
                _ => return Err("unknown control operation".into()),
            };
            if args.next().is_some() {
                return Err("unexpected extra arguments".into());
            }
            let mut r = Endpoint::client(&config)?.send(request)?;
            println!("{}", format_ctl_reply(&mut r)?);
            if !r.ok {
                return Err("control request was rejected".into());
            }
        }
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
            render::export(Path::new(&bmp), Path::new(&binary), rotation)?;
            println!(
                "Offline: 960x360 BMP and {}-byte VK03 wire frame; no USB access.",
                FRAME_BYTES
            );
        }
        Some("usb-preflight") if args.next().is_none() => {
            #[cfg(windows)]
            let result = windows_usb::first_connection_check();
            #[cfg(not(windows))]
            let result = Check::Blocked {
                reason: Blocker::Unsupported,
            };
            emit_check(result)?;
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
            "vk-daemon\n  serve [--config PATH] [--demo|--usb] [--no-tray]\n  ctl [--config PATH] status|probe|pause|resume|black|reconnect|save|quit\n  ctl [--config PATH] banner TEXT\n  ctl [--config PATH] push-number VALUE\n  ctl [--config PATH] push-pair A B\n  ctl [--config PATH] push-pair --stdin\n  render PREVIEW.bmp FRAME.bin [90|270]\n  usb-preflight              Windows; read-only first-connection checks (JSON)\n  probe                      Windows; enumerate only\n  light-test SECONDS         Windows; explicit device write, 1..=30 seconds"
        ),
        _ => return Err("unknown invocation; use --help".into()),
    }
    Ok(())
}

fn format_ctl_reply(reply: &mut vk_core::ipc::Response) -> serde_json::Result<String> {
    if let Some(state) = &mut reply.state {
        state.doctor.connection_evidence = None;
        state.hwinfo_issue = None;
        state.lhm_issue = None;
        state.number_pair_input = None;
        redact_ctl_config(&mut state.config);
    }
    serde_json::to_string_pretty(reply)
}

// A CLI display projection only. Authorized Studio editing and the working
// profile retain the selected assets and their text bindings.
fn redact_ctl_config(config: &mut Config) {
    for background in std::iter::once(&mut config.background).chain(
        config
            .presets
            .iter_mut()
            .filter_map(|preset| preset.visual.as_mut().map(|visual| &mut visual.background)),
    ) {
        if vk_core::video_wallpaper::is_cache_ref(&background.path) {
            background.path.clear();
        }
    }
    for card in config.cards.iter_mut().chain(
        config
            .presets
            .iter_mut()
            .flat_map(|preset| &mut preset.cards),
    ) {
        if let Some(image) = &mut card.image {
            if image.video_clip() {
                image.path.clear();
            }
            if let Some(rule) = &mut image.temperature_swap {
                rule.alternate_path.clear();
            }
        }
        vk_core::monitor::template::strip_cli_number_binding(&mut card.text_template);
    }
}

#[cfg(test)]
mod cli_tests {
    use super::*;
    use vk_core::{
        config::{Card, FanRole, Metric, Preset},
        image_card::{ImageCard, ImageSlot, TemperatureSwap},
    };

    #[test]
    fn public_ctl_removes_local_hints_without_altering_the_authenticated_reply() {
        use vk_core::{
            ipc::{CheckLevel, ConnectionEvidence, Doctor, DoctorLevels, Response, State},
            monitor::{HwinfoIssue, LhmIssue, Reading},
        };
        let legacy = serde_json::json!({
            "instance": "sample-instance", "revision": 0, "persisted": true,
            "config": Config::default(), "reading": Reading::default(), "device": "sample",
            "frame_no": 0, "paused": false, "mock": true, "effective_fps": 0.0,
            "number_input": {"enabled": true, "generation": 7},
            "doctor": Doctor {
                levels: DoctorLevels {
                    usb: CheckLevel::Attention,
                    bulk: CheckLevel::Attention,
                    ..DoctorLevels::default()
                },
                ..Doctor::default()
            }
        });
        let mut model: State = serde_json::from_value(legacy).unwrap();
        assert_eq!(model.hwinfo_issue, None);
        assert_eq!(model.lhm_issue, None);
        let mut reply = Response::ok();
        reply.state = Some(model.clone());
        let public_baseline = serde_json::to_string_pretty(&reply).unwrap();

        model.doctor.connection_evidence = Some(ConnectionEvidence::NoMatchingDevice);
        model.hwinfo_issue = Some(HwinfoIssue::TimestampAhead);
        model.lhm_issue = Some(LhmIssue::NoUsableTemperature);
        model.number_pair_input = Some(true);
        reply.state = Some(model);
        let studio = serde_json::to_value(&reply).unwrap();
        assert_eq!(
            studio["state"]["doctor"]["connection_evidence"],
            "no_matching_device"
        );
        assert_eq!(studio["state"]["hwinfo_issue"], "timestamp_ahead");
        assert_eq!(studio["state"]["lhm_issue"], "no_usable_temperature");
        assert_eq!(studio["state"]["number_pair_input"], true);
        let mut future = studio.clone();
        future["state"]["hwinfo_issue"] = serde_json::json!("future_issue");
        future["state"]["lhm_issue"] = serde_json::json!("future_lhm_issue");
        let forward: Response = serde_json::from_value(future).unwrap();
        assert_eq!(
            forward.state.as_ref().unwrap().hwinfo_issue,
            Some(HwinfoIssue::Unknown)
        );
        assert_eq!(forward.state.unwrap().lhm_issue, Some(LhmIssue::Unknown));

        let public_json = format_ctl_reply(&mut reply).unwrap();
        assert_eq!(public_json, public_baseline);
        let public = serde_json::from_str::<serde_json::Value>(&public_json).unwrap();
        assert!(
            public["state"]["doctor"]
                .get("connection_evidence")
                .is_none()
        );
        assert!(public["state"].get("hwinfo_issue").is_none());
        assert!(public["state"].get("lhm_issue").is_none());
        assert!(public["state"].get("number_pair_input").is_none());
        assert_eq!(public["state"]["number_input"]["enabled"], true);
        assert_eq!(public["state"]["doctor"]["levels"]["usb"], "attention");
    }

    #[test]
    fn gif_rate_adds_only_a_role_to_cli_display_not_a_new_local_path() {
        let mut card = Card::metric(Metric::Image);
        card.image.as_mut().unwrap().path = "normal.gif".into();
        let mut cfg = Config {
            cards: vec![card],
            ..Default::default()
        };
        let mut expected = serde_json::to_value(&cfg).unwrap();
        cfg.cards[0].image.as_mut().unwrap().gif_speed_role = Some(FanRole::Cpu);
        redact_ctl_config(&mut cfg);
        expected["cards"][0]["image"]["gif_speed_role"] = "cpu".into();
        assert_eq!(serde_json::to_value(&cfg).unwrap(), expected);
    }

    #[test]
    fn ctl_local_number_binding_is_hidden_only_in_public_active_and_saved_templates() {
        let text = |line: &str| Card {
            text_template: line.into(),
            ..Card::metric(Metric::Text)
        };
        let mut working = Config {
            cards: vec![text(
                "本机 #{cli.value} · A #{cli.a} · B #{cli.b} · CPU #{cpu_pct}% · JSON #{ext.load}",
            )],
            ..Config::default()
        };
        let mut saved = Preset::capture("Saved".into(), &working);
        saved.cards[0] = text("保存 #{cli.value} / #{cli.a} / #{cli.b} / #{sum} / #{ext.load}");
        working.presets = vec![saved.clone()];
        let mut projected = working.clone();
        redact_ctl_config(&mut projected);

        let mut expected = serde_json::to_value(&working).unwrap();
        expected["cards"][0]["text_template"] =
            "本机 -- · A -- · B -- · CPU #{cpu_pct}% · JSON #{ext.load}".into();
        expected["presets"][0]["cards"][0]["text_template"] =
            "保存 -- / -- / -- / #{sum} / #{ext.load}".into();
        assert_eq!(serde_json::to_value(projected).unwrap(), expected);
        assert!(working.to_toml().unwrap().contains("#{cli.value}"));
        saved.apply(&mut working);
        assert_eq!(working.cards[0], saved.cards[0]);
    }

    #[test]
    fn ctl_projects_local_video_cache_out_of_active_and_saved_surfaces() {
        const CLIP: &str = "vk-clip-1a23456789abcdef0123456789abcdef.vkwall";
        let mut movie = Card::metric(Metric::Image);
        movie.image.as_mut().unwrap().path = CLIP.into();
        let mut still = Card::metric(Metric::Image);
        still.image.as_mut().unwrap().path = "ordinary.png".into();
        let mut working = Config {
            cards: vec![movie, still],
            ..Default::default()
        };
        working.background.path = CLIP.into();
        working.presets = vec![Preset::capture("Local clip".into(), &working)];
        let mut shown = working.clone();
        redact_ctl_config(&mut shown);
        assert!(!serde_json::to_string(&shown).unwrap().contains(CLIP));
        assert!(shown.background.path.is_empty());
        assert_eq!(shown.cards[1].image.as_ref().unwrap().path, "ordinary.png");
        assert_eq!(working.cards[0].image.as_ref().unwrap().path, CLIP);
        assert_eq!(working.background.path, CLIP);
    }

    #[test]
    fn ctl_display_omits_only_alternate_paths_from_working_layout_and_saved_presets() {
        let picture = |main: &str, alternate: &str| Card {
            image: Some(ImageCard {
                path: main.into(),
                temperature_swap: Some(TemperatureSwap {
                    alternate_path: alternate.into(),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..Card::metric(Metric::Image)
        };
        let mut working = Config {
            cards: vec![picture("ordinary.png", "private-working.png")],
            ..Default::default()
        };
        let mut preset = Preset::capture("Work scene".into(), &working);
        preset.cards[0] = picture("saved-main.png", "private-saved.png");
        working.presets = vec![preset.clone()];
        let local = working.to_toml().unwrap();

        let mut displayed = working.clone();
        redact_ctl_config(&mut displayed);
        let mut expected = serde_json::to_value(&working).unwrap();
        let object = |value: &mut serde_json::Value| {
            value.as_object_mut().unwrap().remove("alternate_path");
        };
        object(&mut expected["cards"][0]["image"]["temperature_swap"]);
        object(&mut expected["presets"][0]["cards"][0]["image"]["temperature_swap"]);
        let actual = serde_json::to_value(&displayed).unwrap();
        assert_eq!(
            actual, expected,
            "legacy fields and the threshold are unchanged"
        );
        assert_eq!(actual["cards"][0]["image"]["path"], "ordinary.png");
        assert_eq!(
            actual["presets"][0]["cards"][0]["image"]["path"],
            "saved-main.png"
        );
        assert_eq!(working.to_toml().unwrap(), local);
        assert!(local.contains("private-working.png") && local.contains("private-saved.png"));

        preset.apply(&mut working);
        assert_eq!(
            working.cards[0]
                .image
                .as_ref()
                .unwrap()
                .source(ImageSlot::Alternate),
            Some("private-saved.png"),
        );
    }
}

fn ctl_banner_text(
    args: &mut impl Iterator<Item = std::ffi::OsString>,
) -> Result<String, &'static str> {
    let text = args
        .next()
        .ok_or("usage: ctl banner TEXT")?
        .into_string()
        .map_err(|_| "banner text must be valid Unicode")?;
    if args.next().is_some() {
        return Err("pass the banner as one quoted text argument");
    }
    vk_core::live_banner::BannerText::new(text)
        .map(vk_core::live_banner::BannerText::into_string)
        .ok_or("banner must be 1–64 characters on one line")
}

#[cfg(test)]
#[test]
fn ctl_banner_is_one_bounded_argument_not_a_script_or_command_list() {
    use std::ffi::OsString;
    let parse = |args: &[&str]| ctl_banner_text(&mut args.iter().copied().map(OsString::from));
    assert_eq!(parse(&[" 构建完成 "]), Ok("构建完成".into()));
    assert_eq!(parse(&["literal && text"]), Ok("literal && text".into()));
    assert!(parse(&["build", "done"]).is_err());
    assert!(parse(&[]).is_err());
    assert!(parse(&["build\ndone"]).is_err());
}

fn ctl_number_target(config: &Path) -> Result<(vk_core::ipc::State, u64), Box<dyn Error>> {
    use vk_core::ipc::{Endpoint, Request};
    let current = Endpoint::client(config)?.send(Request::State)?;
    let status = current
        .state
        .filter(|_| current.ok)
        .ok_or("unable to verify the current daemon")?;
    let input = status
        .number_input
        .ok_or("the connected daemon does not support local numbers")?;
    if !input.enabled {
        return Err("local number input is disabled in Studio".into());
    }
    Ok((status, input.generation))
}

fn ctl_number(
    args: &mut impl Iterator<Item = std::ffi::OsString>,
) -> Result<vk_core::local_number::Value, &'static str> {
    let number = args
        .next()
        .and_then(|arg| arg.to_str()?.parse::<f64>().ok())
        .ok_or("usage: ctl push-number VALUE")?;
    if args.next().is_some() {
        return Err("pass exactly one number");
    }
    number.try_into()
}

const PAIR_STDIN_LIMIT: usize = 1024;

fn ctl_push_pair(
    args: &mut impl Iterator<Item = OsString>,
    stdin: impl io::Read,
) -> Result<vk_core::local_number::Pair, &'static str> {
    use io::Read;

    let mut args = args.peekable();
    if args.next_if(|arg| arg == "--stdin").is_none() {
        return ctl_number_pair(&mut args);
    }
    if args.next().is_some() {
        return Err("usage: ctl push-pair --stdin");
    }

    // Only this explicit mode consumes stdin; stop after one byte over the limit.
    let mut json = Vec::new();
    stdin
        .take(PAIR_STDIN_LIMIT as u64 + 1)
        .read_to_end(&mut json)
        .map_err(|_| "unable to read push-pair stdin")?;
    if json.len() > PAIR_STDIN_LIMIT {
        return Err("push-pair stdin JSON exceeds 1024 bytes");
    }

    // The same strict, bounded Pair as IPC; never echo serde's input-bearing errors.
    serde_json::from_slice(&json).map_err(|_| "expected one JSON object with numeric a and b")
}

fn ctl_number_pair(
    args: &mut impl Iterator<Item = std::ffi::OsString>,
) -> Result<vk_core::local_number::Pair, &'static str> {
    let read = |arg: Option<std::ffi::OsString>| {
        let number = arg
            .and_then(|arg| arg.to_str()?.parse::<f64>().ok())
            .ok_or("usage: ctl push-pair A B")?;
        vk_core::local_number::Value::try_from(number)
    };
    let a = read(args.next())?;
    let b = read(args.next())?;
    if args.next().is_some() {
        return Err("pass exactly two numbers");
    }
    Ok(vk_core::local_number::Pair { a, b })
}

#[cfg(test)]
#[test]
fn ctl_local_number_pair_accepts_exactly_two_bounded_numbers() {
    use std::ffi::OsString;
    let parse = |args: &[&str]| ctl_number_pair(&mut args.iter().copied().map(OsString::from));
    let pair = parse(&["0", "-3.14159"]).unwrap();
    assert_eq!(
        (pair.a.to_string(), pair.b.to_string()),
        ("0".into(), "-3.142".into())
    );
    for invalid in [
        &["0"][..],
        &["0", "3", "4"],
        &["0", "NaN"],
        &["1", "-1000000001"],
        &["{}", "1"],
    ] {
        assert!(parse(invalid).is_err(), "{invalid:?}");
    }
}

#[cfg(test)]
#[test]
fn ctl_local_number_pair_stdin_reuses_pair_rules_and_has_a_byte_limit() {
    let parse = |body: &[u8]| ctl_push_pair(&mut [OsString::from("--stdin")].into_iter(), body);
    let ordinary = br#"{"b":-3.14159,"a":0}"#;
    let pair = parse(ordinary).unwrap();
    assert_eq!(pair.a.to_string(), "0");
    assert_eq!(pair.b.to_string(), "-3.142");
    for bad in [
        &b""[..],
        br#"{"a":0}"#,
        br#"{"a":0,"b":1,"extra":2}"#,
        br#"{"a":0,"b":"private fixture"}"#,
        br#"{"a":0,"a":1,"b":2}"#,
        br#"{"a":0,"b":null}"#,
        br#"{"a":0,"b":1000000001}"#,
        br#"{"a":0,"b":1} {"a":2,"b":3}"#,
        b"[0, 1]",
    ] {
        assert_eq!(
            parse(bad),
            Err("expected one JSON object with numeric a and b")
        );
    }

    let mut padded = ordinary.to_vec();
    padded.resize(PAIR_STDIN_LIMIT, b' ');
    assert_eq!(parse(&padded), Ok(pair));
    padded.push(b' ');
    assert_eq!(
        parse(&padded),
        Err("push-pair stdin JSON exceeds 1024 bytes")
    );
}

#[cfg(test)]
#[test]
fn ctl_local_number_pair_reads_stdin_only_when_explicit_and_sanitizes_read_errors() {
    struct Broken;
    impl io::Read for Broken {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::other("private test input"))
        }
    }
    let parse =
        |args: &[&str]| ctl_push_pair(&mut args.iter().copied().map(OsString::from), Broken);
    assert_eq!(parse(&["0", "2"]).unwrap().b.to_string(), "2");
    assert_eq!(
        parse(&["--stdin", "2"]),
        Err("usage: ctl push-pair --stdin")
    );
    assert_eq!(parse(&["--stdin"]), Err("unable to read push-pair stdin"));
}

#[cfg(test)]
#[test]
fn ctl_local_number_accepts_one_number_only() {
    use std::ffi::OsString;
    let parse = |args: &[&str]| ctl_number(&mut args.iter().copied().map(OsString::from));
    assert_eq!(parse(&["0"]).unwrap().to_string(), "0");
    assert_eq!(parse(&["-24.125"]).unwrap().to_string(), "-24.125");
    assert!(parse(&["no reading"]).is_err());
    assert!(parse(&["3", "4"]).is_err());
    assert!(parse(&[]).is_err());
}
