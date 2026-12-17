//! Local, read-only alerts. Only periodic State requests can advance a timer;
//! acknowledgements may clear one, and painting never counts as a sample.
use super::*;
use vk_core::{
    monitor::{FanReading, HwinfoAlertSample, Reading},
    theme_file::{AlertRule, AlertSettings},
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Channel {
    Cpu,
    Gpu,
    Fan,
}
use Channel::*;

impl Channel {
    const ALL: [Self; 3] = [Cpu, Gpu, Fan];

    fn label(self) -> &'static str {
        match self {
            Cpu => "CPU 高温",
            Gpu => "GPU 高温",
            Fan => "风扇低转",
        }
    }

    fn unit(self) -> &'static str {
        if self == Fan { " RPM" } else { " °C" }
    }

    fn rule(self, s: &AlertSettings) -> AlertRule {
        match self {
            Cpu => s.cpu,
            Gpu => s.gpu,
            Fan => s.fan,
        }
    }

    fn value(self, r: &Reading, settings: &AlertSettings) -> Option<i32> {
        let temp = match self {
            Cpu => r.alert_raw_temperatures.map_or(r.cpu_temp, |raw| raw.cpu),
            Gpu => r.alert_raw_temperatures.map_or(r.gpu_temp, |raw| raw.gpu),
            Fan => {
                let id = settings.fan_id.as_deref()?;
                return fan_rpm(r, id).map(i32::from);
            }
        };
        temp.filter(|v| (-30..=150).contains(v)).map(i32::from)
    }

    fn probe(self, r: &Reading, settings: &AlertSettings) -> Option<Probe> {
        let stamp = r.hwinfo_alert?;
        match self {
            Cpu => stamp.cpu_temp_id.map(Probe::Temperature),
            Gpu => stamp.gpu_temp_id.map(Probe::Temperature),
            // HWiNFO IDs come only from its coherent snapshot. LHM uses a separate
            // namespace and never supplies an epoch.
            Fan => settings
                .fan_id
                .as_deref()
                .filter(|id| id.starts_with("hwinfo:"))
                .map(|id| Probe::Fan(id.into())),
        }
    }

    fn breached(self, r: &Reading, settings: &AlertSettings) -> bool {
        let rule = self.rule(settings);
        rule.enabled
            && self.value(r, settings).is_some_and(|value| {
                let threshold = i32::from(rule.threshold);
                if self == Fan {
                    value < threshold
                } else {
                    value >= threshold
                }
            })
    }
}

fn fan_rpm(r: &Reading, id: &str) -> Option<u16> {
    if id.starts_with("demo:") || id.trim().is_empty() {
        return None;
    }
    let fan = r.selected_fan(Some(id))?;
    u16::try_from(fan.rpm?).ok()
}

fn sample_age(s: &State) -> Result<Duration, &'static str> {
    if s.demo {
        return Err("样例演练不触发提醒，请切换到本机数据。");
    }
    if s.sample_stale {
        return Err("采样已过期，恢复后重新计时。");
    }
    let age = Duration::from_millis(s.sample_age_ms.ok_or("无法确认采样时间，等待新读数。")?);
    if age > interval(s) + STATUS_PERIOD {
        return Err("采样延迟，等待新读数。");
    }
    Ok(age)
}

fn interval(s: &State) -> Duration {
    Duration::from_millis(u64::from(s.config.sensor.interval_ms))
}

// The daemon poll has an integer age, not an event ID. Its monotonic window
// bounds when Studio observed the provider sample and detects transport gaps.
#[derive(Clone, Copy)]
struct Sample {
    earliest: Instant,
    latest: Instant,
    expires: Instant,
}

#[derive(PartialEq, Eq)]
enum Probe {
    Temperature((u64, u32)),
    Fan(String),
}

#[derive(Clone, Copy)]
struct Violation {
    started: Instant,
    seconds: u64,
}

/// A provider epoch has one fixed, monotonic deadline. Keep an expired epoch
/// until something newer arrives so a cached reply cannot make it fresh again.
struct Evidence {
    probe: Probe,
    epoch: u64,
    expires: Instant,
    violation: Option<Violation>,
}

impl Evidence {
    fn invalidate(&mut self, now: Instant) {
        self.expires = self.expires.min(now);
        self.violation = None;
    }

    fn accept(
        previous: &mut Option<Self>,
        probe: Probe,
        stamp: HwinfoAlertSample,
        sample: &Sample,
        now: Instant,
        max_gap: Duration,
        breached: bool,
    ) {
        let Some(age) = verified_provider_age(stamp, max_gap) else {
            return;
        };
        if previous
            .as_ref()
            .is_some_and(|p| stamp.epoch_secs <= p.epoch)
        {
            return;
        }

        // Use one second of rounding margin to place the sample no later than
        // the actual evidence in Studio's monotonic clock domain.
        let Some(observed) = sample.earliest.checked_sub(age + Duration::from_secs(1)) else {
            return;
        };
        let expires = sample.latest + max_gap - age.saturating_sub(Duration::from_secs(1));
        let violation = (breached && now < expires).then(|| {
            let started = previous
                .as_ref()
                .filter(|p| {
                    p.probe == probe
                        && now < p.expires
                        && Duration::from_secs(stamp.epoch_secs - p.epoch) <= max_gap
                })
                .and_then(|p| p.violation)
                .map_or(now, |v| v.started);
            Violation {
                started,
                seconds: observed.saturating_duration_since(started).as_secs(),
            }
        });
        *previous = Some(Self {
            probe,
            epoch: stamp.epoch_secs,
            expires,
            violation,
        });
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SourceState {
    Current,
    Expired,
    Waiting,
    Unverified,
}

// Producer cadence is independent of Studio's poll. Allow two seconds of
// slack for the producer to refresh and for its whole-second timestamp.
fn provider_gap(s: &State) -> Duration {
    interval(s) + Duration::from_secs(2)
}

fn verified_provider_age(stamp: HwinfoAlertSample, max_gap: Duration) -> Option<Duration> {
    let age = Duration::from_secs(stamp.age_secs.into());
    (stamp.epoch_secs != 0 && age < max_gap).then_some(age)
}

pub(super) struct Alerts {
    sample: Option<Sample>,
    evidence: [Option<Evidence>; 3],
    edit: AlertSettings,
    save_error: Option<String>,
    reveal: bool,
}

impl Alerts {
    pub(super) fn new(settings: &AlertSettings) -> Self {
        Self {
            sample: None,
            evidence: [const { None }; 3],
            edit: settings.clone(),
            save_error: None,
            reveal: false,
        }
    }

    pub(super) fn reset(&mut self) {
        self.drop_transport(Instant::now());
    }

    fn drop_transport(&mut self, now: Instant) {
        self.sample = None;
        for evidence in self.evidence.iter_mut().flatten() {
            evidence.invalidate(now);
        }
    }

    pub(super) fn expire(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        let Some(sample) = self.sample else { return };
        if now >= sample.expires {
            self.drop_transport(now);
            return;
        }
        for e in self.evidence.iter_mut().flatten() {
            if now >= e.expires {
                e.invalidate(now);
            } else {
                ctx.request_repaint_after(sample.expires.min(e.expires) - now);
            }
        }
    }

    pub(super) fn observe(
        &mut self,
        previous: Option<&State>,
        s: &State,
        settings: &AlertSettings,
        poll: Option<(Instant, Instant)>,
    ) {
        let now = poll.map_or_else(Instant::now, |(_, now)| now);
        if previous.is_some_and(|old| {
            old.instance != s.instance
                || !old.config.sensor.same_acquisition(&s.config.sensor)
                || old.mock != s.mock
        }) {
            self.sample = None;
            self.evidence = [const { None }; 3];
        }
        let Ok(age) = sample_age(s) else {
            self.drop_transport(now);
            return;
        };
        let stamp = s.reading.hwinfo_alert;
        let max_gap = provider_gap(s);
        let valid_source =
            stamp.is_some_and(|stamp| verified_provider_age(stamp, max_gap).is_some());
        let probes = Channel::ALL.map(|c| {
            c.probe(&s.reading, settings)
                .filter(|_| c.value(&s.reading, settings).is_some())
        });
        let breaches = Channel::ALL.map(|c| c.breached(&s.reading, settings));
        for (i, e) in self.evidence.iter_mut().enumerate() {
            if let Some(e) = e {
                if !valid_source
                    || now >= e.expires
                    || probes[i].as_ref() != Some(&e.probe)
                    || stamp.is_some_and(|stamp| stamp.epoch_secs < e.epoch)
                {
                    e.invalidate(now);
                }
                if !breaches[i] {
                    e.violation = None;
                }
            }
        }

        // Receipts may invalidate evidence, but cannot accept a source epoch.
        let Some((requested, _)) = poll else { return };
        let Some(earliest) = requested.checked_sub(age + Duration::from_millis(1)) else {
            return self.drop_transport(now);
        };
        if now < requested || now - requested > STATUS_PERIOD {
            return self.drop_transport(now);
        }
        let latest = now - age;
        if let Some(last) = &self.sample {
            if latest < last.earliest {
                return self.drop_transport(now);
            }
            if latest - last.earliest > interval(s) + STATUS_PERIOD || now >= last.expires {
                self.drop_transport(now);
            }
        }
        let sample = Sample {
            earliest,
            latest,
            expires: latest + interval(s) + 2 * STATUS_PERIOD,
        };
        if self.sample.is_none_or(|last| earliest > last.latest) {
            self.sample = Some(sample);
        }
        if let Some(stamp) = stamp {
            for (i, probe) in probes.into_iter().enumerate() {
                if let Some(probe) = probe {
                    Evidence::accept(
                        &mut self.evidence[i],
                        probe,
                        stamp,
                        &sample,
                        now,
                        max_gap,
                        breaches[i],
                    );
                }
            }
        }
    }

    fn source_state(
        &self,
        c: Channel,
        s: &State,
        settings: &AlertSettings,
        now: Instant,
    ) -> SourceState {
        let Some(stamp) = s.reading.hwinfo_alert else {
            return SourceState::Unverified;
        };
        let Some(probe) = c.probe(&s.reading, settings) else {
            return SourceState::Unverified;
        };
        if verified_provider_age(stamp, provider_gap(s)).is_none() {
            return SourceState::Expired;
        }
        if let Some(e) = &self.evidence[c as usize]
            && e.epoch == stamp.epoch_secs
            && e.probe == probe
        {
            return if self.sample.is_some_and(|s| now < s.expires) && now < e.expires {
                SourceState::Current
            } else {
                SourceState::Expired
            };
        }
        SourceState::Waiting
    }

    fn elapsed(&self, channel: Channel) -> Option<u64> {
        Some(self.evidence[channel as usize].as_ref()?.violation?.seconds)
    }

    fn active(&self, channel: Channel, settings: &AlertSettings) -> bool {
        self.elapsed(channel)
            .is_some_and(|seconds| seconds >= u64::from(channel.rule(settings).seconds))
    }

    fn reading<'a>(&self, state: Option<&'a State>) -> Result<&'a Reading, &'static str> {
        let s = state.ok_or("后台未连接，连接本机数据后开始监测。")?;
        sample_age(s)?;
        self.sample.as_ref().ok_or("等待新采样，暂不计时。")?;
        Ok(&s.reading)
    }
}

impl App {
    pub(super) fn alert_bar(&mut self, ctx: &egui::Context, paint: Paint) {
        let state = self.state.as_ref().filter(|_| self.online);
        let (Some(state), Ok(r)) = (state, self.alerts.reading(state)) else {
            return;
        };
        let now = Instant::now();
        let settings = &self.preferences.alerts;
        let active = |c| {
            self.alerts.active(c, settings)
                && self.alerts.source_state(c, state, settings, now) == SourceState::Current
        };
        let active = Channel::ALL.map(active);
        if !active.into_iter().any(|active| active) {
            return;
        }
        egui::TopBottomPanel::top("studio-alerts")
            .frame(paint.panel(paint.card, 6))
            .show(ctx, |u| {
                u.horizontal_wrapped(|u| {
                    if u.button("查看提醒").clicked() {
                        self.view = View::Device;
                        self.alerts.reveal = true;
                    }
                    for c in Channel::ALL {
                        if active[c as usize]
                            && let Some(value) = c.value(r, settings)
                        {
                            u.colored_label(
                                paint.error,
                                format!("{} {value}{}", c.label(), c.unit()),
                            );
                        }
                    }
                });
            });
    }

    // The device page uses the same per-channel HWiNFO proof as alerts,
    // without requiring an enabled alert or exposing the probe identity.
    pub(super) fn show_temperature_sources(&self, ui: &mut egui::Ui, state: &State) {
        if state.demo
            || state.sample_stale
            || !state.config.sensor.same_acquisition(&self.draft.sensor)
        {
            return;
        }
        let now = Instant::now();
        for (channel, name, value) in [
            (Cpu, "CPU 温度", state.reading.cpu_temp),
            (Gpu, "GPU 温度", state.reading.gpu_temp),
        ] {
            let status = if value.is_none() {
                "暂无读数"
            } else {
                match self
                    .alerts
                    .source_state(channel, state, &self.preferences.alerts, now)
                {
                    SourceState::Current => "HWiNFO · 已确认更新",
                    SourceState::Expired => "HWiNFO · 更新证据已过期",
                    SourceState::Waiting => "HWiNFO · 更新未确认",
                    SourceState::Unverified => "来源和新鲜度未确认",
                }
            };
            ui.small(format!("{name}：{status}"));
        }
    }

    pub(super) fn alert_controls(&mut self, ui: &mut egui::Ui, paint: Paint) {
        let state = self.state.as_ref().filter(|_| self.online);
        let reading = state.filter(|s| !s.demo).map(|s| &s.reading);
        let warning = self.alerts.reading(state).err();
        let settings = &self.preferences.alerts;
        let reveal = std::mem::take(&mut self.alerts.reveal);
        let now = Instant::now();
        let enabled = Channel::ALL
            .iter()
            .filter(|&&c| c.rule(settings).enabled)
            .count();
        let monitorable = state.filter(|s| !s.demo).map_or(0, |s| {
            Channel::ALL
                .iter()
                .filter(|&&c| {
                    c.rule(settings).enabled
                        && c.value(&s.reading, settings).is_some()
                        && self.alerts.source_state(c, s, settings, now) == SourceState::Current
                })
                .count()
        });
        let status = if enabled == 0 {
            "已关闭".into()
        } else {
            format!("已启用 {enabled} / 可监测 {monitorable}")
        };
        let mut title = RichText::new(format!("温度与风扇提醒  ·  {status}")).strong();
        if monitorable < enabled {
            title = title.color(paint.warning);
        }
        let mut save = false;
        let response = paint.group(12).show(ui, |u| {
            u.set_width(u.available_width());
            let header = egui::CollapsingHeader::new(title)
                .id_salt("local-alert-settings")
                .open(reveal.then_some(true))
                .show_unindented(u, |u| {
                    u.label(eyebrow("仅 Studio 编辑器内显示，不推送、不调速。目前只对可验证更新的 HWiNFO 读数提醒；其他来源仍显示读数。", paint));
                    if let Some(reason) = warning {
                        u.colored_label(paint.warning, reason);
                    }
                    for c in Channel::ALL {
                        u.separator();
                        if c == Fan {
                            fan_picker(u, reading, &mut self.alerts.edit);
                        }
                        let source = state.map_or(SourceState::Waiting, |s| {
                            self.alerts.source_state(c, s, &self.alerts.edit, now)
                        });
                        self.alerts.rule_ui(u, paint, c, reading, source, settings);
                    }
                    u.separator();
                    let dirty = self.alerts.edit != *settings;
                    u.horizontal_wrapped(|u| {
                        if u.add_enabled(dirty, egui::Button::new("保存提醒")).clicked() {
                            save = true;
                        }
                        if u.add_enabled(dirty, egui::Button::new("撤销修改")).clicked() {
                            self.alerts.edit = self.preferences.alerts.clone();
                            self.alerts.save_error = None;
                        }
                        if self.alerts.edit != self.preferences.alerts {
                            u.small("保存前仍按原设置监测。");
                        } else {
                            u.small("设置仅保存在本机。");
                        }
                    });
                    if dirty && let Some(error) = &self.alerts.save_error {
                        u.colored_label(paint.error, error);
                    }
                });
            if header.body_returned.is_none() && self.alerts.edit != *settings {
                u.small("有未保存的修改");
            }
        });
        if save {
            self.save_alerts();
            ui.ctx().request_repaint();
        }
        if reveal {
            response.response.scroll_to_me(Some(egui::Align::Min));
        }
        ui.add_space(14.);
    }

    fn save_alerts(&mut self) {
        let mut next = self.preferences.clone();
        next.alerts = self.alerts.edit.clone();
        if let Err(e) = next.save(&self.path) {
            self.alerts.save_error = Some(format!("提醒未保存，原设置仍生效：{e}"));
            return;
        }
        for c in Channel::ALL {
            let changed = c.rule(&next.alerts) != c.rule(&self.preferences.alerts)
                || c == Fan && next.alerts.fan_id != self.preferences.alerts.fan_id;
            if changed && let Some(e) = &mut self.alerts.evidence[c as usize] {
                e.violation = None;
            }
        }
        self.preferences = next;
        self.alerts.save_error = None;
    }
}

impl Alerts {
    fn rule_ui(
        &mut self,
        u: &mut egui::Ui,
        paint: Paint,
        c: Channel,
        reading: Option<&Reading>,
        source: SourceState,
        saved: &AlertSettings,
    ) {
        let value = reading.and_then(|r| c.value(r, &self.edit));
        let has_proof = reading.is_some_and(|r| c.probe(r, &self.edit).is_some());
        let rule = match c {
            Cpu => &mut self.edit.cpu,
            Gpu => &mut self.edit.gpu,
            Fan => &mut self.edit.fan,
        };
        u.horizontal_wrapped(|u| {
            let can_toggle = c != Fan || value.is_some() && has_proof || rule.enabled;
            u.add_enabled(
                can_toggle,
                egui::Checkbox::new(&mut rule.enabled, c.label()),
            );
            let range = if c == Fan {
                AlertSettings::RPM
            } else {
                AlertSettings::TEMPERATURE
            };
            u.label(if c == Fan { "低于" } else { "达到" });
            u.add(
                egui::DragValue::new(&mut rule.threshold)
                    .range(range)
                    .suffix(c.unit()),
            )
            .on_hover_text(if c == Fan {
                "1–65535 RPM，点击输入或拖动。0 RPM 属于低转速。"
            } else {
                "20–120 °C，点击输入或拖动。"
            });
            u.label("持续");
            u.add(
                egui::DragValue::new(&mut rule.seconds)
                    .range(AlertSettings::SECONDS)
                    .suffix(" 秒"),
            )
            .on_hover_text("1–600 秒，点击输入或拖动。到时后由下一次新采样确认。");
        });
        if let Some(value) = value {
            if source == SourceState::Expired {
                u.colored_label(
                    paint.warning,
                    format!("上次读数 {value}{}  ·  已过期", c.unit()),
                );
                return;
            }
            let (status, color) =
                if *rule != c.rule(saved) || (c == Fan && self.edit.fan_id != saved.fan_id) {
                    ("尚未保存".into(), paint.warning)
                } else if !rule.enabled {
                    ("未启用".into(), paint.secondary)
                } else if source == SourceState::Unverified {
                    ("无法验证来源更新，不提醒".into(), paint.warning)
                } else if source == SourceState::Waiting {
                    ("等待 HWiNFO 可验证的新读数".into(), paint.warning)
                } else if self.active(c, saved) {
                    ("已触发".into(), paint.error)
                } else if let Some(seconds) = self.elapsed(c) {
                    (
                        format!("已持续 {seconds} 秒，等待新采样确认"),
                        paint.warning,
                    )
                } else if reading.is_some_and(|r| c.breached(r, saved)) {
                    ("等待 HWiNFO 可验证的新读数".into(), paint.warning)
                } else {
                    ("未达到提醒条件".into(), paint.secondary)
                };
            let label = if source == SourceState::Current {
                "当前"
            } else {
                "读数"
            };
            u.colored_label(color, format!("{label} {value}{}  ·  {status}", c.unit()));
        } else if reading.is_some() {
            u.small(match c {
                Cpu => "没有 CPU 温度读数，暂不计时。",
                Gpu => "没有 GPU 温度读数，暂不计时。",
                Fan if self.edit.fan_id.is_some() => {
                    "所选风扇缺少唯一的转速读数，保留选择，不按 0 RPM 计。"
                }
                Fan => "请选择 HWiNFO 中有转速读数的风扇。没有可选项时请检查共享内存。",
            });
        }
    }
}

fn fan_picker(u: &mut egui::Ui, reading: Option<&Reading>, edit: &mut AlertSettings) {
    let name = |r: &Reading, f: &FanReading| {
        if f.label.is_empty() {
            return f.id.clone();
        }
        if r.fans
            .iter()
            .filter(|v| v.label == f.label)
            .nth(1)
            .is_some()
        {
            format!("{} · {}", f.label, f.id)
        } else {
            f.label.clone()
        }
    };
    let selected = edit.fan_id.as_deref().map_or_else(
        || "选择风扇（不自动切换）".into(),
        |id| {
            reading
                .and_then(|r| r.selected_fan(Some(id)).map(|f| name(r, f)))
                .unwrap_or_else(|| format!("已选：{id}"))
        },
    );
    egui::ComboBox::from_id_salt("alert-fan-channel")
        .width(u.available_width().min(510.))
        .truncate()
        .selected_text(&selected)
        .show_ui(u, |u| {
            if u.selectable_label(edit.fan_id.is_none(), "不选择风扇")
                .clicked()
            {
                edit.fan_id = None;
                edit.fan.enabled = false;
            }
            if let Some(r) = reading.filter(|r| r.hwinfo_alert.is_some()) {
                for fan in r.fans.iter().filter(|f| f.id.starts_with("hwinfo:")) {
                    if let Some(rpm) = fan_rpm(r, &fan.id) {
                        let label = format!("{} · {rpm} RPM", name(r, fan));
                        if u.add(
                            egui::Button::selectable(edit.fan_id.as_ref() == Some(&fan.id), label)
                                .wrap(),
                        )
                        .clicked()
                        {
                            edit.fan_id = Some(fan.id.clone());
                        }
                    }
                }
            }
        })
        .response
        .on_hover_text(selected);
}

#[cfg(test)]
mod tests;
