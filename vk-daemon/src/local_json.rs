//! The device's opt-in local JSON source. File I/O never runs in the PDH worker.
use std::{
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
    sync::{Arc, mpsc},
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

pub(crate) fn output_cards(config: &Config, stopped: bool) -> &[Card] {
    if stopped { &[] } else { &config.cards }
}

#[derive(Default)]
pub(crate) struct Source {
    store: Option<AnchoredFile>,
    settings: Option<Settings>,
    input: Option<Arc<AnchoredFile>>,
    active_keys: Vec<String>,
    generation: u64,
    expires: Option<Instant>,
    worker: Option<Worker>,
}

impl Source {
    pub(crate) fn load(profile: &Path, allowed: bool) -> Self {
        if !allowed || !cfg!(windows) {
            return Self::default();
        }
        let Some(store) = settings_path(profile).and_then(|p| AnchoredFile::attach(&p).ok()) else {
            return Self::default();
        };
        let settings = read_settings(&store);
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
            let raw = serde_json::to_vec(s).map_err(|_| "无法保存本地 JSON 设置")?;
            store.replace(&raw).map_err(|_| "无法保存本地 JSON 设置")?;
            self.input = Some(input);
            self.settings = setting;
        } else {
            let cleared = store.clear().is_ok();
            // Stop reading even if persisting the off state is temporarily blocked.
            self.settings = None;
            self.input = None;
            self.active_keys.clear();
            self.invalidate(reading);
            if !cleared {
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
        self.generation = self.generation.wrapping_add(1);
        self.expires = None;
        reading.local_json.clear();
    }

    pub(crate) fn bind(&mut self, cards: &[Card], reading: &mut Reading) -> bool {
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
            self.worker = Worker::start().ok();
        }
        if let Some(worker) = &mut self.worker
            && !worker.busy
        {
            let job = (self.generation, Arc::clone(input), self.active_keys.clone());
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
        if generation != self.generation {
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
    fn start() -> io::Result<Self> {
        let (jobs, rx) = mpsc::sync_channel::<Job>(1);
        let (tx, results) = mpsc::sync_channel(1);
        // Lazily started, blocked when idle, and never queues more than one read.
        thread::Builder::new()
            .name("vk-local-json".into())
            .spawn(move || {
                while let Ok((generation, file, keys)) = rx.recv() {
                    let result = file.read().ok().and_then(|file| read_sample(file, &keys));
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

fn settings_path(profile: &Path) -> Option<PathBuf> {
    let absolute = if profile.is_absolute() {
        profile.to_owned()
    } else {
        std::env::current_dir().ok()?.join(profile)
    };
    // Not a .json input, so the settings file cannot be selected as the data file.
    Some(absolute.with_extension("vk-local-json"))
}

fn read_settings(store: &AnchoredFile) -> Option<Settings> {
    let mut raw = Vec::new();
    store
        .read()
        .ok()?
        .take(MAX_SETTINGS + 1)
        .read_to_end(&mut raw)
        .ok()?;
    if raw.len() as u64 > MAX_SETTINGS {
        return None;
    }
    let settings: Settings = serde_json::from_slice(&raw).ok()?;
    settings.valid().then_some(settings)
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
        let epoch = s.generation;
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
        let old_epoch = source.generation;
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
            source.generation,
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
        let generation = source.generation;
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
        assert!(!settings_path(&profile).unwrap().exists());
        assert!(
            ok.is_file(),
            "clearing only removes the settings, never the source"
        );
        drop(source);
        fs::remove_dir_all(root).unwrap();
    }
}
