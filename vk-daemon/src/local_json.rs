//! The device's opt-in local JSON source. File I/O never runs in the PDH worker.
use std::{
    fs::File,
    io::{self, Read},
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant, SystemTime},
};
use vk_core::{
    config::{Card, Config, Metric},
    local_file::AnchoredFile,
    local_json::{FRESH_SECONDS, MAX_BYTES, Settings, Values, selected_values},
    monitor::{Reading, template},
};

const MAX_SETTINGS: u64 = 4096;
const SETTINGS_SUFFIX: &str = ".vk-display-local-json";
const SETTINGS_FORMAT: &str = "vk-display-local-json/v1";

struct ProfileStore(AnchoredFile);

impl ProfileStore {
    fn new(profile: &Path) -> Option<Self> {
        let absolute = std::path::absolute(profile).ok()?;
        Some(Self(AnchoredFile::attach(&absolute).ok()?))
    }

    fn accepts(&self, file: &mut File, actual_owner: &str) -> Option<Settings> {
        decode_settings(file, |saved_owner| {
            saved_owner == actual_owner || self.0.resolves_profile_name(saved_owner, actual_owner)
        })
    }

    fn read(&self) -> Option<Settings> {
        let (sidecar, owner) = self.0.profile_companion(SETTINGS_SUFFIX).ok()?;
        self.accepts(&mut sidecar.read().ok()?, &owner)
    }

    fn write(&self, settings: &Settings) -> io::Result<()> {
        let (sidecar, owner) = self.0.profile_companion(SETTINGS_SUFFIX)?;
        // A strict, versioned tuple: format, full on-disk profile filename, and settings.
        let raw =
            serde_json::to_vec(&(SETTINGS_FORMAT, &owner, settings)).map_err(io::Error::other)?;
        sidecar.write_owned(&raw, |file| self.accepts(file, &owner).is_some())
    }

    fn clear(&self) -> io::Result<()> {
        let (sidecar, owner) = self.0.profile_companion(SETTINGS_SUFFIX)?;
        sidecar.clear_owned(|file| self.accepts(file, &owner).is_some())
    }
}

fn decode_settings(file: &mut File, owns: impl FnOnce(&str) -> bool) -> Option<Settings> {
    let mut raw = Vec::new();
    file.take(MAX_SETTINGS + 1).read_to_end(&mut raw).ok()?;
    if raw.len() as u64 > MAX_SETTINGS {
        return None;
    }
    let (format, profile, settings): (String, String, Settings) =
        serde_json::from_slice(&raw).ok()?;
    (format == SETTINGS_FORMAT && settings.valid() && owns(&profile)).then_some(settings)
}

pub(crate) fn output_cards(config: &Config, stopped: bool) -> &[Card] {
    if stopped { &[] } else { &config.cards }
}

#[derive(Default)]
struct Authorization(AtomicU64);

impl Authorization {
    fn current(&self) -> u64 {
        self.0.load(Ordering::Acquire)
    }

    fn revoke(&self) {
        self.0.fetch_add(1, Ordering::AcqRel);
    }

    // The atomic check is the worker's admission boundary, immediately before
    // touching the file. Revoked queued work never reaches `read`; if admission
    // wins first, the operation is in flight and its late result is discarded.
    fn read_if_current<T>(&self, expected: u64, read: impl FnOnce() -> Option<T>) -> Option<T> {
        self.0
            .compare_exchange(expected, expected, Ordering::AcqRel, Ordering::Acquire)
            .ok()?;
        read()
    }
}

#[derive(Default)]
pub(crate) struct Source {
    store: Option<ProfileStore>,
    settings: Option<Settings>,
    input: Option<Arc<AnchoredFile>>,
    active_keys: Vec<String>,
    authorization: Arc<Authorization>,
    expires: Option<Instant>,
    worker: Option<Worker>,
}

impl Source {
    #[cfg(test)]
    pub(crate) fn test_settings(keys: &[&str]) -> Self {
        Self {
            settings: Some(Settings {
                path: r"C:\Panel\synthetic.json".into(),
                keys: keys.iter().map(|key| (*key).into()).collect(),
            }),
            ..Self::default()
        }
    }

    #[cfg(test)]
    pub(crate) fn test_keys(&self) -> &[String] {
        &self.active_keys
    }

    pub(crate) fn load(profile: &Path, allowed: bool) -> Self {
        if !allowed || !cfg!(windows) {
            return Self::default();
        }
        let Some(store) = ProfileStore::new(profile) else {
            return Self::default();
        };
        let settings = store.read();
        let input = settings.as_ref().and_then(anchor_source);
        Self {
            store: Some(store),
            settings,
            input,
            ..Self::default()
        }
    }

    pub(crate) fn configured(&self) -> Option<bool> {
        self.store.as_ref().map(|_| self.settings.is_some())
    }

    pub(crate) fn configure(
        &mut self,
        setting: Option<Settings>,
        cards: &[Card],
        reading: &mut Reading,
    ) -> Result<(), &'static str> {
        let Some(store) = &self.store else {
            return Err("本地 JSON 仅在 Windows 普通本地配置中可用");
        };
        if let Some(s) = &setting {
            let input = anchor_source(s)
                .filter(|file| file.read().is_ok())
                .ok_or("只接受已存在的本机固定磁盘普通 .json 文件和有效的数值键")?;
            store.write(s).map_err(|error| {
                if error.kind() == io::ErrorKind::NotFound {
                    "请先保存本机工作配置，再启用本地 JSON"
                } else {
                    "无法保存本地 JSON 设置；不会覆盖不属于当前配置的文件"
                }
            })?;
            self.input = Some(input);
            self.settings = setting;
        } else {
            // Revoke queued reads before attempting any persisted sidecar I/O.
            // A failed clear still disables this running source immediately.
            self.authorization.revoke();
            self.settings = None;
            self.input = None;
            self.active_keys.clear();
            self.expires = None;
            reading.local_json.clear();
            if store.clear().is_err() {
                return Err("已停止读取，但无法保存关闭状态");
            }
            return Ok(());
        }
        self.active_keys = self.bindings(cards);
        self.invalidate(reading);
        Ok(())
    }

    fn bindings(&self, cards: &[Card]) -> Vec<String> {
        let Some(s) = self.settings.as_ref() else {
            return Vec::new();
        };
        s.keys
            .iter()
            .filter(|key| {
                cards
                    .iter()
                    .filter(|c| c.visible && c.metric == Metric::Text)
                    .any(|card| {
                        template::local_json_keys(&card.text_template)
                            .any(|name| name == key.as_str())
                    })
            })
            .cloned()
            .collect()
    }

    fn invalidate(&mut self, reading: &mut Reading) {
        self.authorization.revoke();
        self.expires = None;
        reading.local_json.clear();
    }

    pub(crate) fn bind_output(
        &mut self,
        output: &Config,
        stopped: bool,
        reading: &mut Reading,
    ) -> bool {
        self.bind(output_cards(output, stopped), reading)
    }

    fn bind(&mut self, cards: &[Card], reading: &mut Reading) -> bool {
        let keys = self.bindings(cards);
        if keys == self.active_keys {
            return false;
        }
        let changed = !reading.local_json.is_empty();
        self.active_keys = keys;
        self.invalidate(reading);
        changed
    }

    /// Called by the existing one-second health tick, not from the sensor worker.
    pub(crate) fn request(&mut self) {
        let Some(input) = self.input.as_ref().filter(|_| !self.active_keys.is_empty()) else {
            return;
        };
        if self.worker.is_none() {
            self.worker = Worker::start(Arc::clone(&self.authorization)).ok();
        }
        if let Some(worker) = &mut self.worker
            && !worker.busy
        {
            let job = (
                self.authorization.current(),
                Arc::clone(input),
                self.active_keys.clone(),
            );
            worker.busy = worker.jobs.try_send(job).is_ok();
        }
    }

    pub(crate) fn poll(&mut self, now: Instant, reading: &mut Reading) -> bool {
        let mut changed = false;
        if self.expires.is_some_and(|expires| now >= expires) {
            self.expires = None;
            changed = !reading.local_json.is_empty();
            reading.local_json.clear();
        }
        if let Some(worker) = &mut self.worker {
            match worker.results.try_recv() {
                Ok((generation, sample)) => {
                    worker.busy = false;
                    changed |= self.accept(generation, sample, now, reading);
                }
                Err(mpsc::TryRecvError::Disconnected) => self.worker = None,
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        changed
    }

    fn accept(
        &mut self,
        generation: u64,
        sample: Option<Sample>,
        now: Instant,
        reading: &mut Reading,
    ) -> bool {
        if generation != self.authorization.current() {
            return false;
        }
        let (expires, next) = sample.filter(|s| now < s.valid_until).map_or_else(
            || (None, Values::new()),
            |s| (Some(s.valid_until), s.values),
        );
        self.expires = expires;
        if reading.local_json == next {
            return false;
        }
        reading.local_json = next;
        true
    }
}

type Job = (u64, Arc<AnchoredFile>, Vec<String>);
type ResultSample = (u64, Option<Sample>);
struct Worker {
    jobs: mpsc::SyncSender<Job>,
    results: mpsc::Receiver<ResultSample>,
    busy: bool,
}
impl Worker {
    fn start(authorization: Arc<Authorization>) -> io::Result<Self> {
        let (jobs, rx) = mpsc::sync_channel::<Job>(1);
        let (tx, results) = mpsc::sync_channel(1);
        // Lazily started, blocked when idle, and never queues more than one read.
        thread::Builder::new()
            .name("vk-local-json".into())
            .spawn(move || {
                while let Ok((generation, file, keys)) = rx.recv() {
                    let result = authorization.read_if_current(generation, || {
                        file.read().ok().and_then(|file| read_sample(file, &keys))
                    });
                    drop(file);
                    if tx.send((generation, result)).is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self {
            jobs,
            results,
            busy: false,
        })
    }
}

struct Sample {
    valid_until: Instant,
    values: Values,
}

fn read_sample(file: File, keys: &[String]) -> Option<Sample> {
    let metadata = file.metadata().ok()?;
    if metadata.len() > MAX_BYTES as u64 {
        return None;
    }
    let modified = metadata.modified().ok()?;
    freshness(modified, SystemTime::now())?;
    let mut raw = Vec::new();
    file.take((MAX_BYTES + 1) as u64)
        .read_to_end(&mut raw)
        .ok()?;
    let values = selected_values(&raw, keys)?;
    let valid_until = Instant::now() + freshness(modified, SystemTime::now())?;
    Some(Sample {
        valid_until,
        values,
    })
}

fn freshness(modified: SystemTime, now: SystemTime) -> Option<Duration> {
    let remaining =
        Duration::from_secs(FRESH_SECONDS).checked_sub(now.duration_since(modified).ok()?)?;
    (!remaining.is_zero()).then_some(remaining)
}

fn anchor_source(settings: &Settings) -> Option<Arc<AnchoredFile>> {
    if !settings.valid() {
        return None;
    }
    AnchoredFile::attach(Path::new(&settings.path))
        .ok()
        .map(Arc::new)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn real_file_keeps_bound_zero_and_expires_by_mtime() {
        let root = std::env::temp_dir().join(vk_core::config::random_id().unwrap());
        fs::create_dir(&root).unwrap();
        let data = root.join("telemetry.json");
        fs::write(&data, br#"{"visible":0,"private":77}"#).unwrap();
        let keys = ["visible".to_owned()];
        let read = || read_sample(File::open(&data).unwrap(), &keys);
        let show = read().unwrap();
        assert_eq!(show.values, Values::from([("visible".into(), "0".into())]));
        assert!(show.valid_until > Instant::now());
        fs::write(&data, br#"{"visible": "bad"}"#).unwrap();
        assert!(read().is_none());
        fs::write(&data, br#"{"visible":42}"#).unwrap();
        let stamp = SystemTime::now();
        File::options()
            .write(true)
            .open(&data)
            .unwrap()
            .set_times(fs::FileTimes::new().set_modified(stamp - Duration::from_secs(16)))
            .unwrap();
        assert!(read().is_none());
        assert!(freshness(stamp + Duration::from_secs(1), stamp).is_none());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn only_visible_approved_keys_can_be_read_and_previous_jobs_cannot_restore_a_cleared_value() {
        let mut s = Source {
            settings: Some(Settings {
                path: r"C:\Panel\numbers.json".into(),
                keys: vec!["live".into(), "hidden".into()],
            }),
            ..Source::default()
        };
        let mut reading = Reading::default();
        let mut cards = [
            Card {
                text_template: "#{ext.live} #{ext.unapproved}".into(),
                ..Card::metric(Metric::Text)
            },
            Card {
                visible: false,
                text_template: "#{ext.hidden}".into(),
                ..Card::metric(Metric::Text)
            },
        ];
        s.bind(&cards, &mut reading);
        assert_eq!(s.active_keys, ["live"]);
        let epoch = s.authorization.current();
        let now = Instant::now();
        let sample = |until| {
            Some(Sample {
                valid_until: until,
                values: Values::from([("live".into(), "0".into())]),
            })
        };
        let soon = now + Duration::from_secs(1);
        assert!(s.accept(epoch, sample(soon), now, &mut reading));
        assert_eq!(reading.local_json["live"], "0");
        assert!(s.poll(soon, &mut reading));
        assert!(reading.local_json.is_empty());
        assert!(s.accept(epoch, sample(soon), now, &mut reading));
        cards[0].visible = false;
        s.bind(&cards, &mut reading);
        assert!(reading.local_json.is_empty());
        assert!(s.active_keys.is_empty());
        assert!(!s.accept(epoch, sample(soon), now, &mut reading));
        s.request();
        assert!(
            s.worker.is_none(),
            "not even a worker while there is no approved visible token"
        );
    }

    #[test]
    fn a_queued_job_never_enters_reading_after_its_binding_is_revoked() {
        let mut source = Source {
            settings: Some(Settings {
                path: r"C:\Panel\numbers.json".into(),
                keys: vec!["watts".into()],
            }),
            ..Source::default()
        };
        let cfg = Config {
            cards: vec![Card {
                text_template: "#{ext.watts}".into(),
                ..Card::metric(Metric::Text)
            }],
            ..Config::default()
        };
        let mut reading = Reading::default();
        source.bind_output(&cfg, false, &mut reading);
        let queued = source.authorization.current();
        let gate = Arc::clone(&source.authorization);
        let calls = AtomicU64::new(0);
        thread::scope(|scope| {
            let (jobs, pending) = mpsc::sync_channel::<u64>(1);
            let (allow, parked) = mpsc::sync_channel::<()>(0);
            let count = &calls;
            let worker = scope.spawn(move || {
                // The ordinary test sentinel stands for the first file operation.
                // Keep a legitimate pending job queued until after revocation.
                parked.recv().unwrap();
                gate.read_if_current(pending.recv().unwrap(), || {
                    count.fetch_add(1, Ordering::Relaxed);
                    Some(())
                })
            });
            jobs.send(queued).unwrap();
            source.bind_output(&cfg, true, &mut reading);
            allow.send(()).unwrap();
            assert_eq!(worker.join().unwrap(), None);
        });
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        source.bind_output(&cfg, false, &mut reading);
        assert_eq!(
            source
                .authorization
                .read_if_current(source.authorization.current(), || {
                    calls.fetch_add(1, Ordering::Relaxed);
                    Some(0)
                }),
            Some(0)
        );
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn session_blackout_revokes_queued_reads_and_rebinds_only_visible_output() {
        use crate::session_blank::SessionBlank;
        use vk_core::ipc::SessionLockState::{Locked, Unlocked};

        let mut source = Source {
            settings: Some(Settings {
                path: r"C:\Panel
umbers.json"
                    .into(),
                keys: vec!["watts".into()],
            }),
            ..Source::default()
        };
        let cfg = Config {
            cards: vec![Card {
                text_template: "#{ext.watts}".into(),
                ..Card::metric(Metric::Text)
            }],
            ..Config::default()
        };
        let mut reading = Reading::default();
        let mut session = SessionBlank::new(false);
        session.observed(Unlocked);
        assert!(!session.refresh(true));
        source.bind_output(&cfg, false, &mut reading);
        let queued = source.authorization.current();
        let now = Instant::now();
        let sample = || Sample {
            valid_until: now + Duration::from_secs(1),
            values: Values::from([("watts".into(), "65".into())]),
        };
        assert!(source.accept(queued, Some(sample()), now, &mut reading));

        // Coalescing lock and unlock in one drain must still invalidate the
        // queued job while it is waiting at the existing admission gate.
        session.observed(Locked);
        assert!(source.bind_output(&cfg, session.masks_output(true), &mut reading));
        assert!(reading.local_json.is_empty());
        session.observed(Unlocked);
        assert!(!session.refresh(true));
        let mut calls = 0;
        assert_eq!(
            source.authorization.read_if_current(queued, || {
                calls += 1;
                Some(())
            }),
            None
        );
        assert_eq!(calls, 0);
        assert!(!source.accept(queued, Some(sample()), now, &mut reading));
        assert!(reading.local_json.is_empty());

        for (paused, manual_black) in [(true, false), (false, true)] {
            let output_black = manual_black || session.status().blanked;
            source.bind_output(&cfg, paused || output_black, &mut reading);
            assert!(source.active_keys.is_empty());
        }
        source.bind_output(&cfg, false, &mut reading);
        assert_eq!(source.active_keys, ["watts"]);
        assert_ne!(source.authorization.current(), queued);
        assert_eq!(
            source
                .authorization
                .read_if_current(source.authorization.current(), || Some(())),
            Some(())
        );
    }

    #[test]
    fn rotating_output_rebinds_only_visible_keys_and_stops_when_paused() {
        use crate::page_rotation::Rotation;
        use vk_core::config::Preset;

        let text = |key| Card {
            text_template: format!("#{{ext.{key}}}"),
            ..Card::metric(Metric::Text)
        };
        let mut working = Config {
            cards: vec![text("work")],
            ..Config::default()
        };
        let data_page = Config {
            cards: vec![text("watts")],
            ..Config::default()
        };
        let mut plain_page = working.clone();
        plain_page.cards[0].visible = false;
        working.presets = vec![
            Preset::capture("Data".into(), &data_page),
            Preset::capture("Plain".into(), &plain_page),
        ];
        working.page_rotation.enabled = true;
        working.page_rotation.interval_secs = 5;
        working.page_rotation.pages = vec!["Data".into(), "Plain".into()];

        let mut source = Source {
            settings: Some(Settings {
                path: r"C:\Panel\numbers.json".into(),
                keys: vec!["work".into(), "watts".into()],
            }),
            ..Source::default()
        };
        let mut reading = Reading::default();
        let mut rotation = Rotation::default();
        rotation.configure(&working);
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let sample = |source: &Source| Sample {
            values: selected_values(br#"{"work":47,"watts":0}"#, &source.active_keys).unwrap(),
            valid_until: at(30),
        };

        assert!(!rotation.advance(&working, start, false));
        source.bind(output_cards(rotation.output(&working), false), &mut reading);
        assert_eq!(source.active_keys, ["work"]);
        let old_epoch = source.authorization.current();
        let old_work = sample(&source);
        assert!(source.accept(old_epoch, Some(sample(&source)), start, &mut reading));
        assert_eq!(reading.local_json["work"], "47");

        assert!(rotation.advance(&working, at(5), false));
        let output = rotation.output(&working);
        assert!(source.bind(output_cards(output, false), &mut reading));
        assert_eq!(source.active_keys, ["watts"]);
        assert!(!source.accept(old_epoch, Some(old_work), at(5), &mut reading));
        assert_eq!(
            template::expand(&output.cards[0].text_template, &reading),
            "--"
        );
        assert!(source.accept(
            source.authorization.current(),
            Some(sample(&source)),
            at(5),
            &mut reading
        ));
        assert_eq!(
            template::expand(&output.cards[0].text_template, &reading),
            "0"
        );

        assert!(source.bind(output_cards(output, true), &mut reading));
        assert!(source.active_keys.is_empty());
        source.request();
        assert!(source.worker.is_none());
        assert!(reading.local_json.is_empty());
        source.bind(output_cards(output, false), &mut reading);
        assert_eq!(source.active_keys, ["watts"]);
        assert!(rotation.advance(&working, at(10), false));
        source.bind(output_cards(rotation.output(&working), false), &mut reading);
        assert!(source.active_keys.is_empty());
        assert!(rotation.set_hold(true));
        source.bind(output_cards(rotation.output(&working), false), &mut reading);
        assert_eq!(source.active_keys, ["work"]);
        assert_eq!(working.cards[0].text_template, "#{ext.work}");
    }

    #[cfg(windows)]
    fn sidecar_path_for(profile: &Path) -> std::path::PathBuf {
        let name = profile.file_name().unwrap().to_str().unwrap();
        profile.with_file_name(format!("{name}{SETTINGS_SUFFIX}"))
    }

    #[test]
    fn settings_are_accepted_only_for_their_full_profile_owner() {
        let root = std::env::temp_dir().join(vk_core::config::random_id().unwrap());
        fs::create_dir(&root).unwrap();
        let sidecar = root.join("panel.toml.vk-display-local-json");
        let settings = Settings {
            path: r"C:\Panel\numbers.json".into(),
            keys: vec!["flow".into()],
        };
        let read =
            |owner| decode_settings(&mut File::open(&sidecar).unwrap(), |saved| saved == owner);
        fs::write(&sidecar, Config::default().to_toml().unwrap()).unwrap();
        assert!(read("panel.toml").is_none());
        fs::write(&sidecar, serde_json::to_vec(&settings).unwrap()).unwrap();
        assert!(
            read("panel.toml").is_none(),
            "do not read an old unowned candidate format"
        );
        fs::write(
            &sidecar,
            serde_json::to_vec(&(SETTINGS_FORMAT, "panel.custom", &settings)).unwrap(),
        )
        .unwrap();
        assert!(read("panel.toml").is_none());
        assert_eq!(read("panel.custom"), Some(settings));
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn windows_profile_case_alias_survives_atomic_save_accepts_update_and_clear() {
        let root = std::env::temp_dir().join(vk_core::config::random_id().unwrap());
        fs::create_dir(&root).unwrap();
        let actual = root.join("Panel.Config");
        let alias = root.join("pANEL.cONFIG");
        let data = root.join("numbers.json");
        fs::write(&data, br#"{"first":0,"second":72}"#).unwrap();
        let setting = |key: &str| Settings {
            path: data.to_str().unwrap().to_owned(),
            keys: vec![key.to_owned()],
        };
        let mut live = Source::load(&alias, true);
        let mut reading = Reading::default();
        assert_eq!(live.configured(), Some(false));
        assert!(
            live.configure(Some(setting("first")), &[], &mut reading)
                .is_err()
        );
        assert!(
            !sidecar_path_for(&actual).exists(),
            "only an existing saved profile owns settings"
        );

        let mut config = Config::default();
        config.save(&actual).unwrap();
        live.configure(Some(setting("first")), &[], &mut reading)
            .unwrap();
        assert!(sidecar_path_for(&actual).is_file());
        assert_eq!(Source::load(&actual, true).settings, Some(setting("first")));
        assert_eq!(Source::load(&alias, true).settings, Some(setting("first")));
        // The existing Config save path normally replaces the file itself.
        config.display.fps = 5;
        config.save(&alias).unwrap();
        assert_eq!(Config::load(&actual).unwrap().display.fps, 5);
        let saved = fs::read(&actual).unwrap();
        drop(live);

        let mut restarted = Source::load(&actual, true);
        assert_eq!(restarted.settings, Some(setting("first")));
        restarted
            .configure(Some(setting("second")), &[], &mut reading)
            .unwrap();
        let mut reopened = Source::load(&alias, true);
        assert_eq!(reopened.settings, Some(setting("second")));
        reopened.configure(None, &[], &mut reading).unwrap();
        assert_eq!(Source::load(&actual, true).configured(), Some(false));
        assert!(!sidecar_path_for(&actual).exists());
        assert_eq!(fs::read(&actual).unwrap(), saved);
        drop((restarted, reopened));
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn windows_owned_sidecars_are_isolated_for_two_working_profiles() {
        let root = std::env::temp_dir().join(vk_core::config::random_id().unwrap());
        fs::create_dir(&root).unwrap();
        let first = root.join("panel.toml");
        let second = root.join("panel.vk-local-json");
        let first_config = format!("# first profile\n{}", Config::default().to_toml().unwrap());
        let second_config = format!("# second profile\n{}", Config::default().to_toml().unwrap());
        fs::write(&first, &first_config).unwrap();
        fs::write(&second, &second_config).unwrap();
        let unchanged = || {
            assert_eq!(fs::read(&first).unwrap(), first_config.as_bytes());
            assert_eq!(fs::read(&second).unwrap(), second_config.as_bytes());
        };
        let input = root.join("numbers.json");
        fs::write(&input, br#"{"a":0,"longer_key":21,"b":42}"#).unwrap();
        let setting = |key: &str| Settings {
            path: input.to_str().unwrap().to_owned(),
            keys: vec![key.to_owned()],
        };
        let mut a = Source::load(&first, true);
        let mut b = Source::load(&second, true);
        let mut reading = Reading::default();
        assert_eq!(a.configured(), Some(false));
        assert_eq!(b.configured(), Some(false));
        a.configure(Some(setting("longer_key")), &[], &mut reading)
            .unwrap();
        assert_eq!(Source::load(&second, true).configured(), Some(false));
        b.configure(Some(setting("b")), &[], &mut reading).unwrap();
        assert!(sidecar_path_for(&first).is_file());
        assert!(sidecar_path_for(&second).is_file());
        unchanged();

        a.configure(Some(setting("a")), &[], &mut reading).unwrap();
        assert_eq!(Source::load(&first, true).settings, Some(setting("a")));
        assert_eq!(Source::load(&second, true).settings, Some(setting("b")));
        unchanged();
        a.configure(None, &[], &mut reading).unwrap();
        assert_eq!(Source::load(&first, true).configured(), Some(false));
        assert_eq!(Source::load(&second, true).settings, Some(setting("b")));
        unchanged();
        b.configure(None, &[], &mut reading).unwrap();
        assert_eq!(Source::load(&second, true).configured(), Some(false));
        unchanged();
        assert!(!sidecar_path_for(&first).exists());
        assert!(!sidecar_path_for(&second).exists());
        drop((a, b));
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn windows_unrecognized_existing_sidecar_is_never_changed_or_deleted() {
        let root = std::env::temp_dir().join(vk_core::config::random_id().unwrap());
        fs::create_dir(&root).unwrap();
        let profile = root.join("studio.custom");
        let config = Config::default().to_toml().unwrap();
        fs::write(&profile, &config).unwrap();
        // Someone already uses this ordinary path as another custom config.
        let reserved = sidecar_path_for(&profile);
        let bytes = format!("# another working config\n{config}");
        fs::write(&reserved, &bytes).unwrap();
        let data = root.join("numbers.json");
        fs::write(&data, br#"{"watts":0}"#).unwrap();
        let mut source = Source::load(&profile, true);
        assert_eq!(source.configured(), Some(false));
        let settings = Settings {
            path: data.to_str().unwrap().to_owned(),
            keys: vec!["watts".into()],
        };
        let mut reading = Reading::default();
        assert!(source.configure(Some(settings), &[], &mut reading).is_err());
        assert_eq!(fs::read(&reserved).unwrap(), bytes.as_bytes());
        assert_eq!(fs::read(&profile).unwrap(), config.as_bytes());
        assert!(source.configure(None, &[], &mut reading).is_err());
        assert_eq!(source.configured(), Some(false));
        assert_eq!(fs::read(&reserved).unwrap(), bytes.as_bytes());
        assert_eq!(fs::read(&profile).unwrap(), config.as_bytes());
        drop(source);
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn windows_opens_a_plain_approved_file_but_not_a_directory_or_unc() {
        let root = std::env::temp_dir().join(vk_core::config::random_id().unwrap());
        fs::create_dir(&root).unwrap();
        let ok = root.join("number.json");
        let directory = root.join("hidden.json");
        fs::write(&ok, b"{\"temp\":0}").unwrap();
        fs::create_dir(&directory).unwrap();
        assert!(AnchoredFile::attach(&ok).unwrap().read().is_ok());
        assert!(AnchoredFile::attach(&directory).unwrap().read().is_err());
        let profile = root.join("config.toml");
        Config::default().save(&profile).unwrap();
        let settings = Settings {
            path: ok.to_str().unwrap().to_owned(),
            keys: vec!["temp".into()],
        };
        let cards = [Card {
            text_template: "#{ext.temp}".into(),
            ..Card::metric(Metric::Text)
        }];
        let mut source = Source::load(&profile, true);
        let mut reading = Reading::default();
        assert_eq!(source.configured(), Some(false));
        source
            .configure(Some(settings), &cards, &mut reading)
            .unwrap();
        assert_eq!(Source::load(&profile, true).configured(), Some(true));
        let generation = source.authorization.current();
        let in_flight = read_sample(
            source.input.as_ref().unwrap().read().unwrap(),
            &source.active_keys,
        )
        .unwrap();
        let latest = read_sample(
            source.input.as_ref().unwrap().read().unwrap(),
            &source.active_keys,
        );
        assert!(source.accept(generation, latest, Instant::now(), &mut reading));
        assert_eq!(reading.local_json["temp"], "0");
        let staged = root.join("producer.tmp");
        fs::write(&staged, br#"{"temp":72}"#).unwrap();
        fs::rename(staged, &ok).unwrap();
        source.request();
        let (epoch, latest) = source
            .worker
            .as_mut()
            .unwrap()
            .results
            .recv_timeout(Duration::from_secs(2))
            .unwrap();
        assert!(source.accept(epoch, latest, Instant::now(), &mut reading));
        assert_eq!(reading.local_json["temp"], "72");
        source.configure(None, &cards, &mut reading).unwrap();
        assert!(reading.local_json.is_empty());
        assert!(!source.accept(generation, Some(in_flight), Instant::now(), &mut reading));
        assert_eq!(Source::load(&profile, true).configured(), Some(false));
        assert!(!sidecar_path_for(&profile).exists());
        assert!(
            ok.is_file(),
            "clearing only removes the settings, never the source"
        );
        drop(source);
        fs::remove_dir_all(root).unwrap();
    }
}
