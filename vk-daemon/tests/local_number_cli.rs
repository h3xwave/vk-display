//! Ordinary CLI process tests and Windows named-pipe software-output smoke.
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};
use vk_core::{
    RGBA_BYTES,
    config::{Card, Config, Effect, Metric, Preset, random_id},
    ipc::{Endpoint, FrameReader, Request, Response, State},
};

const DAEMON: &str = env!("CARGO_BIN_EXE_vk-daemon");

struct Mock {
    child: Child,
    root: PathBuf,
    instance: String,
}

impl Mock {
    fn launch(root: PathBuf, path: &Path) -> (Self, Endpoint, State) {
        let instance = random_id().unwrap();
        let child = Command::new(DAEMON)
            .args(["serve", "--demo", "--no-tray", "--config"])
            .arg(path)
            .env(vk_core::ipc::MANAGED_MOCK_INSTANCE_ENV, &instance)
            .env_remove(vk_core::managed_exit::OPT_IN_ENV)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mock = Self {
            child,
            root,
            instance,
        };
        let (ep, first) = wait(|| {
            let ep = Endpoint::client(path).ok()?;
            let first = ep.send(Request::State).ok()?.state?;
            Some((ep, first))
        });
        assert_eq!(first.instance, mock.instance);
        assert!(first.mock && first.demo);
        (mock, ep, first)
    }

    fn retire(mut self, ep: &Endpoint, saved: State) {
        assert!(saved.mock && saved.persisted);
        assert_eq!(saved.instance, self.instance);
        assert!(self.child.try_wait().unwrap().is_none());
        let reply = ep
            .send(Request::QuitMockAt {
                instance: saved.instance,
                revision: saved.revision,
            })
            .unwrap();
        assert!(reply.ok);
        assert!(wait(|| self.child.try_wait().unwrap()).success());
    }
}

impl Drop for Mock {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn wait<T>(mut probe: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(value) = probe() {
            return value;
        }
        assert!(
            Instant::now() < end,
            "software numeric output did not update"
        );
        thread::sleep(Duration::from_millis(30));
    }
}

fn pixels(ep: &Endpoint) -> Option<Vec<u8>> {
    let id = ep.send(Request::OutputFrame).ok()?.frame_id?;
    let reader = FrameReader::open(ep.root(), &id).ok()?;
    let mut dst = vec![0; RGBA_BYTES];
    reader.read(0, &mut dst).ok()??;
    Some(dst)
}

fn enable(ep: &Endpoint, current: State, enabled: bool) -> State {
    let control = ep
        .send(Request::SetNumberInput {
            instance: current.instance,
            base: current.revision,
            generation: current.number_input.unwrap().generation,
            enabled,
        })
        .unwrap();
    assert!(control.ok);
    let current = control.state.unwrap();
    assert_eq!(current.number_input.unwrap().enabled, enabled);
    current
}

fn push(path: &Path, value: &str) -> Output {
    Command::new(DAEMON)
        .args(["ctl", "--config"])
        .arg(path)
        .args(["push-number", value])
        .output()
        .unwrap()
}

fn push_pair_stdin(path: &Path, json: &[u8]) -> Output {
    let mut child = Command::new(DAEMON)
        .args(["ctl", "--config"])
        .arg(path)
        .args(["push-pair", "--stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Drop the write end after this single input so only this JSON reaches stdin.
    child.stdin.take().unwrap().write_all(json).unwrap();
    child.wait_with_output().unwrap()
}

#[test]
fn local_number_pair_stdin_cli_checks_one_json_before_trying_local_control() {
    let absent = std::env::temp_dir()
        .join(random_id().unwrap())
        .join("missing.toml");
    let rejected = push_pair_stdin(&absent, br#"{"a":0,"b":"private test fixture"}"#);
    assert!(!rejected.status.success() && rejected.stdout.is_empty());
    assert_eq!(
        String::from_utf8_lossy(&rejected.stderr).trim(),
        "vk-daemon: expected one JSON object with numeric a and b"
    );
    let over_limit = push_pair_stdin(&absent, &[b' '; 1025]);
    assert!(!over_limit.status.success() && over_limit.stdout.is_empty());
    assert_eq!(
        String::from_utf8_lossy(&over_limit.stderr).trim(),
        "vk-daemon: push-pair stdin JSON exceeds 1024 bytes"
    );

    let no_daemon = push_pair_stdin(&absent, br#"{"a":0,"b":892.375}"#);
    assert!(!no_daemon.status.success() && no_daemon.stdout.is_empty());
    let diagnostic = String::from_utf8_lossy(&no_daemon.stderr);
    assert!(!diagnostic.is_empty());
    assert!(!diagnostic.contains("expected one JSON object") && !diagnostic.contains("892.375"));
}

#[test]
#[cfg_attr(not(windows), ignore = "uses native Windows named-pipe simulation")]
fn config_identity_confirms_only_the_running_profile_without_changing_number_permission() {
    let root = std::env::temp_dir().join(random_id().unwrap());
    fs::create_dir(&root).unwrap();
    let path = root.join("fixture.toml");
    let other = root.join("fixture.backup");
    let sample = Config::default().to_toml().unwrap();
    fs::write(&path, &sample).unwrap();
    fs::write(&other, &sample).unwrap();

    let (_mock, ep, first) = Mock::launch(root, &path);
    assert!(!first.number_input.unwrap().enabled);
    assert!(ep.confirm_config_identity(&first.instance).unwrap());

    let other = Endpoint::client(&other).unwrap();
    // The legacy endpoint can address the same daemon, but it cannot attest
    // that the daemon started with the other slot.
    let legacy = other.send(Request::State).unwrap().state.unwrap();
    assert_eq!(legacy.instance, first.instance);
    assert!(!other.confirm_config_identity(&first.instance).unwrap());
    assert!(!ep.confirm_config_identity(&random_id().unwrap()).unwrap());

    let after = ep.send(Request::State).unwrap().state.unwrap();
    assert_eq!(after.instance, first.instance);
    assert_eq!(after.revision, first.revision);
    assert_eq!(after.number_input, first.number_input);
    assert_eq!(after.number_pair_input, first.number_pair_input);
    assert_eq!(fs::read_to_string(path).unwrap(), sample);
}

#[test]
#[cfg_attr(not(windows), ignore = "uses native Windows named-pipe simulation")]
fn local_number_cli_uses_real_output_and_does_not_return_the_value() {
    let root = std::env::temp_dir().join(random_id().unwrap());
    fs::create_dir(&root).unwrap();
    let path = root.join("local-input.toml");
    const ACTIVE: &str = "TEST #{cli.value} / #{sum} / #{ext.load}";
    const SAVED: &str = "SAVED #{cli.value} / #{cpu_pct} / #{ext.load}";
    const FIXTURE: &str = "42.125";
    let mut cfg = Config {
        cards: vec![Card {
            text_template: ACTIVE.into(),
            ..Card::metric(Metric::Text)
        }],
        ..Config::default()
    };
    let mut saved = Preset::capture("saved numbers".into(), &cfg);
    saved.cards[0].text_template = SAVED.into();
    cfg.presets = vec![saved];
    cfg.background.effect = Effect::Off;
    cfg.save(&path).unwrap();
    let (mock, ep, first) = Mock::launch(root, &path);
    let missing = wait(|| pixels(&ep));
    assert!(!first.number_input.unwrap().enabled);
    let denied = push(&path, "16.125");
    assert!(!denied.status.success());
    assert!(!String::from_utf8_lossy(&denied.stderr).contains("16.125"));
    let allowed = enable(&ep, first, true);
    let zero = push(&path, "0");
    assert!(zero.status.success());
    let ack: Response = serde_json::from_slice(&zero.stdout).unwrap();
    assert!(ack.ok && ack.state.is_none() && ack.error.is_none());
    let zero_pixels = wait(|| pixels(&ep).filter(|p| *p != missing));
    let fixture = push(&path, FIXTURE);
    assert!(fixture.status.success());
    wait(|| pixels(&ep).filter(|p| *p != missing && *p != zero_pixels));

    let public = Command::new(DAEMON)
        .args(["ctl", "--config"])
        .arg(&path)
        .arg("status")
        .output()
        .unwrap();
    assert!(public.status.success());
    let public = String::from_utf8(public.stdout).unwrap();
    assert!(!public.contains(FIXTURE) && !public.contains("#{cli.value}"));
    let public: serde_json::Value = serde_json::from_str(&public).unwrap();
    let view = &public["state"]["config"];
    assert_eq!(
        view["cards"][0]["text_template"],
        "TEST -- / #{sum} / #{ext.load}"
    );
    assert_eq!(
        view["presets"][0]["cards"][0]["text_template"],
        "SAVED -- / #{cpu_pct} / #{ext.load}"
    );
    let authorized = ep.send(Request::State).unwrap().state.unwrap();
    assert_eq!(authorized.config.cards[0].text_template, ACTIVE);
    assert_eq!(authorized.config.presets[0].cards[0].text_template, SAVED);
    assert!(authorized.reading.local_number.is_none());

    let revoked = enable(&ep, allowed, false);
    assert!(revoked.reading.local_number.is_none());
    assert_eq!(wait(|| pixels(&ep).filter(|p| *p == missing)), missing);
    assert!(!push(&path, "0").status.success());
    mock.retire(&ep, revoked);
}

#[test]
#[cfg_attr(not(windows), ignore = "uses native Windows named-pipe simulation")]
fn bound_single_number_uses_the_saved_slot_and_never_rebinds_on_windows() {
    use vk_core::local_number::Value;

    let root = std::env::temp_dir().join(random_id().unwrap());
    fs::create_dir(&root).unwrap();
    let path = root.join("bound.toml");
    let other = root.join("bound.backup");
    let mut cfg = Config {
        cards: vec![Card {
            text_template: "BOUND #{cli.value}".into(),
            ..Card::metric(Metric::Text)
        }],
        ..Config::default()
    };
    cfg.background.effect = Effect::Off;
    cfg.save(&path).unwrap();
    cfg.save(&other).unwrap();

    let (mock, ep, first) = Mock::launch(root, &path);
    let missing = wait(|| pixels(&ep));
    let allowed = enable(&ep, first, true);
    let consent = allowed.number_input.unwrap();
    let pinned = ep
        .pin_single_number(&allowed.instance, allowed.revision, consent)
        .unwrap();
    let zero = Value::try_from(0.).unwrap();
    let ack = ep.send(pinned.request(zero)).unwrap();
    assert!(ack.ok && ack.state.is_none() && ack.error.is_none());
    let bound_zero = wait(|| pixels(&ep).filter(|pixels| *pixels != missing));

    // Both files have the same transport key and address, but only one slot
    // was used to start the fixture. No ordinary write should be substituted.
    let other = Endpoint::client(&other).unwrap();
    let wrong = other
        .pin_single_number(&allowed.instance, allowed.revision, consent)
        .unwrap();
    let nonzero = Value::try_from(17.25).unwrap();
    let denied = other.send(wrong.request(nonzero)).unwrap();
    assert!(!denied.ok && denied.state.is_none());
    assert!(denied.error.unwrap().contains("工作配置"));
    assert_eq!(wait(|| pixels(&ep)), bound_zero);

    let revoked = enable(&ep, allowed, false);
    assert_eq!(
        wait(|| pixels(&ep).filter(|pixels| *pixels == missing)),
        missing
    );
    let renewed = enable(&ep, revoked, true);
    assert_ne!(renewed.number_input, Some(consent));
    let stale = ep.send(pinned.request(nonzero)).unwrap();
    assert!(!stale.ok && stale.state.is_none());
    assert!(stale.error.unwrap().contains("授权已变更"));
    let after = ep.send(Request::State).unwrap().state.unwrap();
    assert_eq!(after.number_input, renewed.number_input);
    assert_eq!(wait(|| pixels(&ep)), missing);

    // Compare the exact software zero image against an intentional legacy
    // CLI write, not just a different frame or a successful acknowledgement.
    assert!(push(&path, "0").status.success());
    assert_eq!(
        wait(|| pixels(&ep).filter(|pixels| *pixels != missing)),
        bound_zero
    );
    mock.retire(&ep, after);
}

#[test]
#[cfg_attr(not(windows), ignore = "uses native Windows named-pipe simulation")]
fn local_number_pair_cli_uses_real_output_without_exposing_pair_values() {
    let root = std::env::temp_dir().join(random_id().unwrap());
    fs::create_dir(&root).unwrap();
    let path = root.join("local-pair.toml");
    let mut cfg = Config {
        cards: vec![Card {
            text_template: "#{cli.a} / #{cli.b}".into(),
            ..Card::metric(Metric::Text)
        }],
        ..Config::default()
    };
    cfg.background.effect = Effect::Off;
    cfg.save(&path).unwrap();
    let (mock, ep, first) = Mock::launch(root, &path);
    let missing = wait(|| pixels(&ep));
    let push_pair = |a: &str, b: &str| {
        Command::new(DAEMON)
            .args(["ctl", "--config"])
            .arg(&path)
            .args(["push-pair", a, b])
            .output()
            .unwrap()
    };
    let set_pair = |before: State, enabled| {
        let response = ep
            .send(Request::SetNumberPairInput {
                instance: before.instance,
                base: before.revision,
                generation: before.number_input.unwrap().generation,
                enabled,
            })
            .unwrap();
        assert!(response.ok);
        let state = response.state.unwrap();
        assert_eq!(state.number_pair_input, Some(enabled));
        state
    };
    assert!(first.number_pair_input.is_none());
    let denied = |reason: &str| {
        for result in [
            push_pair("0", "48152.375"),
            push_pair_stdin(&path, br#"{"a":0,"b":48152.375}"#),
        ] {
            assert!(!result.status.success() && result.stdout.is_empty());
            let error = String::from_utf8_lossy(&result.stderr);
            assert!(error.contains(reason) && !error.contains("48152.375"));
        }
    };
    denied("local number input is disabled in Studio");
    let single_only = enable(&ep, first, true);
    assert_eq!(single_only.number_pair_input, Some(false));
    denied("local pair input is disabled in Studio");

    let pair_allowed = set_pair(single_only, true);
    let applied = push_pair("0", "48152.375");
    assert!(applied.status.success());
    let output = String::from_utf8(applied.stdout).unwrap();
    let ack: Response = serde_json::from_str(&output).unwrap();
    assert!(ack.ok && ack.state.is_none() && !output.contains("48152.375"));
    let visible = wait(|| pixels(&ep).filter(|p| *p != missing));

    assert!(!push_pair("1", "NaN").status.success());
    let incomplete = push_pair_stdin(&path, br#"{"a":79.625}"#);
    assert!(!incomplete.status.success() && incomplete.stdout.is_empty());
    assert!(!String::from_utf8_lossy(&incomplete.stderr).contains("79.625"));
    assert_eq!(wait(|| pixels(&ep)), visible);

    // The legacy spelling supplies an exact pixel reference for both fields.
    assert!(push_pair("-13.625", "0").status.success());
    let both = wait(|| pixels(&ep).filter(|p| *p != missing && *p != visible));
    assert!(push_pair("0", "48152.375").status.success());
    wait(|| pixels(&ep).filter(|p| *p == visible));
    let structured = push_pair_stdin(&path, br#"{"b":0,"a":-13.625}"#);
    assert!(structured.status.success());
    let output = String::from_utf8(structured.stdout).unwrap();
    let ack: Response = serde_json::from_str(&output).unwrap();
    assert!(ack.ok && ack.state.is_none() && !output.contains("-13.625"));
    assert_eq!(wait(|| pixels(&ep).filter(|p| *p != visible)), both);
    let private = ep.send(Request::State).unwrap().state.unwrap();
    assert!(private.reading.local_number_pair.is_none());
    assert_eq!(private.config.cards[0].text_template, "#{cli.a} / #{cli.b}");
    let status = Command::new(DAEMON)
        .args(["ctl", "--config"])
        .arg(&path)
        .arg("status")
        .output()
        .unwrap();
    assert!(status.status.success());
    let public = String::from_utf8(status.stdout).unwrap();
    assert!(
        !public.contains("48152.375")
            && !public.contains("-13.625")
            && !public.contains("number_pair_input")
    );
    let public: Response = serde_json::from_str(&public).unwrap();
    assert_eq!(
        public.state.unwrap().config.cards[0].text_template,
        "-- / --"
    );

    let revoked = set_pair(pair_allowed, false);
    assert!(revoked.number_input.unwrap().enabled);
    assert_eq!(wait(|| pixels(&ep).filter(|p| *p == missing)), missing);
    denied("local pair input is disabled in Studio");
    assert!(push(&path, "0").status.success());
    mock.retire(&ep, revoked);
}
