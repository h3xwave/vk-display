//! Single-pass substitution of numeric readings; never evaluates expressions.
use super::{FanReading, Reading, Renderer, Tile, bytes_to_gb, ratio};
use crate::config::{
    Card, FanRole, TemperatureInput, TemperaturePairOperation, TextSum, is_template_char,
};
use std::fmt::Display;

type Field = (&'static str, &'static str, fn(&Reading) -> Option<String>);

pub const CPU_GPU_WATTS_KEY: &str = "cpu_gpu_watts";
pub const CPU_GPU_MAX_TEMP_KEY: &str = "cpu_gpu_max_temp";
pub const CPU_GPU_MAX_LOAD_KEY: &str = "cpu_gpu_max_load";
pub const VRAM_FREE_KEY: &str = "vram_free_gib";
pub const SUM_KEY: &str = "sum";

fn number(value: Option<impl Display>) -> Option<String> {
    value.map(|n| n.to_string())
}

fn gib(value: Option<u64>) -> Option<String> {
    value.map(|n| format!("{:.1}", bytes_to_gb(n)))
}

fn rate(value: Option<f64>) -> Option<f64> {
    value.filter(|n| n.is_finite() && *n >= 0.)
}

fn kib_s(value: Option<f64>) -> Option<String> {
    rate(value).map(|n| format!("{:.1}", n / 1024.))
}

fn cpu_gpu_watts(r: &Reading) -> Option<u32> {
    Some(u32::from(r.cpu_watts?) + u32::from(r.gpu_watts?))
}

fn sum_value(sum: TextSum, r: &Reading) -> Option<String> {
    match sum {
        TextSum::CpuGpuPower => number(cpu_gpu_watts(r)),
        TextSum::NetworkTraffic => {
            // Add integer bytes/s before rounding to one decimal KiB/s. Keep
            // the same nearest, ties-to-even display as the individual rates.
            let scaled = (u128::from(r.up?) + u128::from(r.down?)) * 10;
            let (whole_tenths, remainder) = (scaled / 1024, scaled % 1024);
            let round_up = remainder > 512 || remainder == 512 && !whole_tenths.is_multiple_of(2);
            let tenths = whole_tenths + u128::from(round_up);
            Some(format!("{}.{}", tenths / 10, tenths % 10))
        }
        TextSum::DiskThroughput => kib_s(Some(rate(r.disk_read_bps)? + rate(r.disk_write_bps)?)),
        TextSum::Temperature(pair) => {
            // The same calibrated, display-rounded values as #{cpu_temp} and #{gpu_temp}.
            let (cpu, gpu) = (i32::from(r.cpu_temp?), i32::from(r.gpu_temp?));
            let (first, second) = match pair.first {
                TemperatureInput::Cpu => (cpu, gpu),
                TemperatureInput::Gpu => (gpu, cpu),
            };
            Some(
                match pair.operation {
                    TemperaturePairOperation::Difference => first - second,
                    TemperaturePairOperation::Lower => first.min(second),
                }
                .to_string(),
            )
        }
    }
}

// The inspector and the renderer share this allowlist. Values have no suffix:
// the user chooses where (and whether) to place each unit in the text.
const FIELDS: &[Field] = &[
    ("cpu_pct", "CPU 负载 (%)", |r| number(r.cpu_pct)),
    (CPU_GPU_MAX_LOAD_KEY, "CPU / GPU 较高负载 (%)", |r| {
        Some(r.cpu_pct?.max(r.gpu_pct?).to_string())
    }),
    ("cpu_temp", "CPU 温度 (°C)", |r| number(r.cpu_temp)),
    (CPU_GPU_MAX_TEMP_KEY, "CPU / GPU 最高温 (°C)", |r| {
        // Use the same current, calibrated display values as the individual
        // bindings. Neither historical extrema nor raw alerts are inputs.
        Some(r.cpu_temp?.max(r.gpu_temp?).to_string())
    }),
    ("cpu_watts", "CPU 功耗 (W)", |r| number(r.cpu_watts)),
    (CPU_GPU_WATTS_KEY, "CPU + GPU 功耗估算 (W)", |r| {
        number(cpu_gpu_watts(r))
    }),
    ("cpu_mhz", "CPU 频率 (MHz)", |r| number(r.cpu_mhz)),
    ("gpu_pct", "GPU 负载 (%)", |r| number(r.gpu_pct)),
    ("gpu_temp", "GPU 温度 (°C)", |r| number(r.gpu_temp)),
    ("gpu_watts", "GPU 功耗 (W)", |r| number(r.gpu_watts)),
    ("gpu_mhz", "GPU 频率 (MHz)", |r| number(r.gpu_mhz)),
    ("ram_pct", "内存占用 (%)", |r| {
        number(ratio(r.ram_used, r.ram_total))
    }),
    ("ram_used_gib", "已用内存 (GiB)", |r| gib(r.ram_used)),
    ("ram_total_gib", "总内存 (GiB)", |r| gib(r.ram_total)),
    ("vram_used_gib", "已用显存 (GiB)", |r| gib(r.vram_used)),
    ("vram_total_gib", "总显存 (GiB)", |r| gib(r.vram_total)),
    ("system_watts", "整机功耗 (W)", |r| {
        number(r.system_watts)
    }),
    ("up_kib_s", "上传 (KiB/s)", |r| {
        kib_s(r.up.map(|n| n as f64))
    }),
    ("down_kib_s", "下载 (KiB/s)", |r| {
        kib_s(r.down.map(|n| n as f64))
    }),
    ("disk_read_kib_s", "全机磁盘读 (KiB/s)", |r| {
        kib_s(r.disk_read_bps)
    }),
    ("disk_write_kib_s", "全机磁盘写 (KiB/s)", |r| {
        kib_s(r.disk_write_bps)
    }),
    ("fan_rpm", "唯一风扇 (RPM)", |r| {
        number(r.sole_fan()?.rpm)
    }),
    ("fan_pwm", "唯一风扇 PWM (%)", |r| {
        number(r.sole_fan()?.duty_percent())
    }),
    (crate::local_number::KEY, "本机推送数值", |r| {
        number(r.local_number)
    }),
    (
        crate::local_number::PAIR_A_KEY,
        "本机成对数值 A",
        |r| number(r.local_number_pair.map(|pair| pair.a)),
    ),
    (
        crate::local_number::PAIR_B_KEY,
        "本机成对数值 B",
        |r| number(r.local_number_pair.map(|pair| pair.b)),
    ),
    (VRAM_FREE_KEY, "GPU 未用显存 (GiB)", |r| {
        let total = r.vram_total.filter(|&total| total != 0)?;
        gib(total.checked_sub(r.vram_used?))
    }),
];

const ROLE_FIELDS: &[(&str, &str, FanRole, bool)] = &[
    ("cpu_fan_rpm", "CPU 风扇 (RPM)", FanRole::Cpu, false),
    ("cpu_fan_pwm", "CPU 风扇 PWM (%)", FanRole::Cpu, true),
    ("gpu_fan_rpm", "GPU 风扇 (RPM)", FanRole::Gpu, false),
    ("gpu_fan_pwm", "GPU 风扇 PWM (%)", FanRole::Gpu, true),
];

pub fn fields() -> impl Iterator<Item = (&'static str, &'static str)> {
    FIELDS.iter().map(|&(key, label, _)| (key, label))
}

pub fn role_fan_fields() -> impl Iterator<Item = (&'static str, &'static str)> {
    ROLE_FIELDS.iter().map(|&(key, label, _, _)| (key, label))
}

/// Only existing, explicitly assigned display channels; never serialized.
#[derive(Clone, Copy, Default)]
pub struct RoleFans<'a> {
    cpu: Option<&'a FanReading>,
    gpu: Option<&'a FanReading>,
}

impl<'a> RoleFans<'a> {
    pub fn from_page(cards: &[Card], reading: &'a Reading) -> Self {
        if reading.fans.is_empty() {
            return Self::default();
        }
        let cpu = reading.fan_for_role(cards, FanRole::Cpu);
        let gpu = reading.fan_for_role(cards, FanRole::Gpu);
        if cpu.zip(gpu).is_some_and(|(a, b)| a.id == b.id) {
            return Self::default();
        }
        Self { cpu, gpu }
    }

    fn value(self, key: &str) -> Option<String> {
        if self.cpu.is_none() && self.gpu.is_none() {
            return None;
        }
        let &(_, _, role, pwm) = ROLE_FIELDS.iter().find(|&&(id, ..)| id == key)?;
        let fan = match role {
            FanRole::Cpu => self.cpu,
            FanRole::Gpu => self.gpu,
        }?;
        if pwm {
            number(fan.duty_percent())
        } else {
            number(fan.rpm)
        }
    }
}

fn may_use_role_fans(text: &str) -> bool {
    text.contains("#{cpu_fan_") || text.contains("#{gpu_fan_")
}

pub fn is_role_fan_field(key: &str) -> bool {
    ROLE_FIELDS.iter().any(|&(id, ..)| key == id)
}

pub fn uses_role_fans(mut text: &str) -> bool {
    may_use_role_fans(text)
        && std::iter::from_fn(|| next_token(&mut text)).any(|(_, key)| is_role_fan_field(key))
}

fn next_token<'a>(text: &mut &'a str) -> Option<(&'a str, &'a str)> {
    let (literal, tail) = (*text).split_once("#{")?;
    let (key, rest) = tail.split_once('}')?;
    *text = rest;
    Some((literal, key))
}

pub fn local_json_keys(mut text: &str) -> impl Iterator<Item = &str> {
    std::iter::from_fn(move || next_token(&mut text).map(|(_, key)| key)).filter_map(|key| {
        key.strip_prefix("ext.")
            .filter(|name| crate::local_json::valid_key(name))
    })
}

pub fn uses_cli_number(mut text: &str) -> bool {
    std::iter::from_fn(|| next_token(&mut text))
        .any(|(_, key)| crate::local_number::is_binding(key))
}

/// Hide the CLI input binding in the public control-status projection only.
pub fn strip_cli_number_binding(template: &mut String) {
    if template.contains("#{cli.") {
        strip_bindings(template, crate::local_number::is_binding);
    }
}

/// Disable local bindings (not the layout) in either direction of theme sharing.
pub(crate) fn strip_local_bindings(template: &mut String) {
    if template.contains("#{ext.") || template.contains("#{cli.") {
        strip_bindings(template, |key| {
            key.starts_with("ext.") || crate::local_number::is_binding(key)
        });
    }
}

fn strip_bindings(template: &mut String, strip: impl Fn(&str) -> bool) {
    let mut text = template.as_str();
    let mut line = String::with_capacity(text.len());
    while let Some((literal, key)) = next_token(&mut text) {
        line.push_str(literal);
        if strip(key) {
            line.push_str("--");
        } else {
            line.push_str("#{");
            line.push_str(key);
            line.push('}');
        }
    }
    line.push_str(text);
    *template = line;
}

/// Unknown keys and unavailable readings use the same placeholder as other cards.
/// Leave an unfinished token visible while the user is still typing it.
pub fn expand(text: &str, reading: &Reading) -> String {
    expand_with_sum(text, reading, None, RoleFans::default())
}

pub fn expand_card(card: &Card, reading: &Reading) -> String {
    expand_card_with_fans(card, reading, RoleFans::default())
}

pub fn expand_card_with_fans(card: &Card, reading: &Reading, role_fans: RoleFans<'_>) -> String {
    expand_with_sum(&card.text_template, reading, card.text_sum, role_fans)
}

pub(super) fn expand_page_card(card: &Card, cards: &[Card], reading: &Reading) -> String {
    let fans = if may_use_role_fans(&card.text_template) {
        RoleFans::from_page(cards, reading)
    } else {
        RoleFans::default()
    };
    expand_card_with_fans(card, reading, fans)
}

fn expand_with_sum(
    mut text: &str,
    reading: &Reading,
    sum: Option<TextSum>,
    role_fans: RoleFans<'_>,
) -> String {
    let mut line = String::with_capacity(text.len());
    while let Some((literal, key)) = next_token(&mut text) {
        line.push_str(literal);
        if let Some(name) = key.strip_prefix("ext.") {
            line.push_str(reading.local_json.get(name).map_or("--", String::as_str));
        } else {
            let value = if key == SUM_KEY {
                sum.and_then(|choice| sum_value(choice, reading))
            } else {
                FIELDS
                    .iter()
                    .find(|(id, _, _)| *id == key)
                    .and_then(|(_, _, read)| read(reading))
                    .or_else(|| role_fans.value(key))
            };
            line.push_str(value.as_deref().unwrap_or("--"));
        }
    }
    line.push_str(text);
    // A preview can render an in-memory draft before Config::validate.
    line.retain(is_template_char);
    line
}

impl Renderer {
    pub(super) fn draw_template(
        &mut self,
        tile: Tile,
        card: &Card,
        cards: &[Card],
        reading: &Reading,
        ink: [u8; 4],
        theme: Option<crate::theme_package::ThemeFont>,
    ) {
        let line = expand_page_card(card, cards, reading);
        let layout = super::text_numbers::NumberLayout::for_line(
            &line,
            card.text_tabular_digits,
            card.text_tabular_units,
        );
        // Even during a rapid page change a completed load cannot paint
        // text from a different theme. A manual per-run choice still wins.
        let embedded = self
            .theme_font
            .as_mut()
            .filter(|(key, _)| Some(*key) == theme)
            .map(|(_, font)| font);
        if let Some(font) = self.text_font.as_mut().or(embedded) {
            if layout
                .as_ref()
                .is_some_and(|layout| font.draw_number(&mut self.frame, tile, &line, ink, layout))
                || font.draw(&mut self.frame, tile, &line, ink)
            {
                return;
            }
            // A selected face with missing glyphs retains the normal
            // whole-line system fallback regardless of the option.
        } else if let Some(layout) = &layout {
            use cosmic_text::{Attrs, Family, Weight};
            let normal = Attrs::new().family(Family::SansSerif);
            if super::text_numbers::draw(
                [
                    (&mut self.big, normal.clone().weight(Weight::BOLD)),
                    (&mut self.medium, normal.clone()),
                    (&mut self.small, normal),
                ],
                (&mut self.font, &mut self.swash),
                (&mut self.frame, tile, ink),
                &line,
                layout,
            ) {
                return;
            }
        }
        let width = tile.w - 20;
        let size = self.clock_text_size(&line, width, 2);
        let buffer = [&self.small, &self.medium, &self.big][usize::from(size)];
        let height = buffer.metrics().line_height as u32;
        let origin = (tile.x + 10, tile.y + (tile.h - height) / 2);
        self.draw_text(origin, size, &line, width, ink, true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        config::{Card, Config, Metric, Preset, TEXT_TEMPLATE_LIMIT},
        monitor::{FanReading, visible_reading_changed},
    };
    use std::path::Path;

    #[test]
    fn tabular_option_is_omitted_by_default_and_leaves_mixed_or_missing_text_unchanged() {
        let mut r = Renderer::new();
        let input = Reading {
            gpu_temp: Some(8),
            ..Default::default()
        };
        let missing = Reading::default();
        let root = Path::new(".");
        let mut c = Config {
            cards: vec![Card::metric(Metric::Text)],
            ..Default::default()
        };
        for (template, reading) in [("温度 #{gpu_temp}°C", &input), ("#{gpu_temp}", &missing)] {
            c.cards[0].text_template = template.into();
            c.cards[0].text_tabular_digits = false;
            let legacy = c.to_toml().unwrap();
            assert!(!legacy.contains("text_tabular_digits"));
            let baseline = r.render_live(&c, reading, root, 0, 0, None).to_vec();
            c.cards[0].text_tabular_digits = true;
            assert_eq!(r.render_live(&c, reading, root, 0, 0, None), baseline);
        }
        assert!(c.to_toml().unwrap().contains("text_tabular_digits = true"));
        let mut card = Card::metric(Metric::Cpu);
        card.text_tabular_digits = true;
        c.cards = vec![card];
        assert!(c.validate().is_err());
    }

    #[test]
    fn selected_face_missing_a_numeric_sign_falls_back_to_plain_system_pixels() {
        let mut renderer = Renderer::new();
        let mut c = Config {
            cards: vec![Card {
                text_template: "-111.1".into(),
                ..Card::metric(Metric::Text)
            }],
            ..Default::default()
        };
        let root = Path::new(".");
        let reading = Reading::default();
        let ordinary = renderer
            .render_live(&c, &reading, root, 0, 0, None)
            .to_vec();
        // This ordinary public face contains the ASCII digits for keycaps,
        // but has no hyphen or decimal point on its single-face text path.
        let mut selected = super::super::TextFont::from_bytes(
            epaint_default_fonts::NOTO_EMOJI_REGULAR.to_vec(),
            renderer.text_font_locale().to_owned(),
        )
        .unwrap();
        let tile = super::super::tiles(&c)[0];
        assert!(!selected.draw_number(
            &mut renderer.frame,
            tile,
            "-111.1",
            [255; 4],
            &super::super::text_numbers::NumberLayout::Whole
        ));
        assert!(!selected.draw(&mut renderer.frame, tile, "-111.1", [255; 4]));
        assert!(renderer.set_text_font(Some(selected)));
        for enabled in [true, false] {
            c.cards[0].text_tabular_digits = enabled;
            assert_eq!(
                renderer.render_live(&c, &reading, root, 0, 0, None),
                ordinary
            );
        }
    }

    #[test]
    fn tabular_option_roundtrips_in_config_and_theme() {
        let root = std::env::temp_dir().join(crate::config::random_id().unwrap());
        std::fs::create_dir(&root).unwrap();
        let mut c = Config {
            cards: vec![Card {
                text_template: "#{gpu_temp}".into(),
                ..Card::metric(Metric::Text)
            }],
            ..Default::default()
        };
        for enabled in [false, true] {
            c.cards[0].text_tabular_digits = enabled;
            assert_eq!(toml::from_str::<Config>(&c.to_toml().unwrap()).unwrap(), c);
            let source = Preset::capture("Numeric".into(), &c);
            let package = root.join(format!("{enabled}.vktheme"));
            crate::theme_package::export(&package, &root, source, &[], &[]).unwrap();
            let (decoded, assets) = crate::theme_package::import(&package)
                .unwrap()
                .prepare(&root)
                .unwrap();
            assert!(assets.is_none());
            assert_eq!(decoded.cards, c.cards);
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn unit_number_option_loads_old_config_and_roundtrips_only_when_enabled() {
        let mut config = Config {
            cards: vec![Card {
                text_template: "GPU #{gpu_temp}°C".into(),
                text_tabular_digits: true,
                ..Card::metric(Metric::Text)
            }],
            ..Default::default()
        };
        let legacy = config.to_toml().unwrap();
        assert!(!legacy.contains("text_tabular_units"));
        let decoded_legacy = toml::from_str::<Config>(&legacy).unwrap();
        assert!(decoded_legacy.cards[0].text_tabular_digits);
        assert!(!decoded_legacy.cards[0].text_tabular_units);
        config.cards[0].text_tabular_units = true;
        let enabled = config.to_toml().unwrap();
        assert!(enabled.contains("text_tabular_units = true"));
        assert_eq!(toml::from_str::<Config>(&enabled).unwrap(), config);
        let root = std::env::temp_dir().join(crate::config::random_id().unwrap());
        std::fs::create_dir(&root).unwrap();
        let path = root.join("WithUnits.vktheme");
        crate::theme_package::export(
            &path,
            &root,
            Preset::capture("With units".into(), &config),
            &[],
            &[],
        )
        .unwrap();
        let (preset, assets) = crate::theme_package::import(&path)
            .unwrap()
            .prepare(&root)
            .unwrap();
        assert!(assets.is_none());
        assert_eq!(preset.cards, config.cards);
        std::fs::remove_dir_all(root).unwrap();

        config.cards[0] = Card {
            text_tabular_units: true,
            ..Card::metric(Metric::Gpu)
        };
        assert!(config.validate().is_err());
    }

    #[test]
    fn literal_unicode_adjacent_repeated_and_incomplete_tokens_do_not_run_expressions() {
        let r = Reading {
            cpu_pct: Some(0),
            gpu_temp: Some(-5),
            ..Default::default()
        };
        assert_eq!(
            expand(
                "负载 #{cpu_pct}% #{gpu_temp}°C #{cpu_pct}#{cpu_pct} #1 #{cpu",
                &r
            ),
            "负载 0% -5°C 00 #1 #{cpu"
        );
        assert_eq!(
            expand(
                "#{cpu_pct+1} #{env:HOME} #{https://example.test} #{} #{missing} #{gpu_pct}",
                &r
            ),
            "-- -- -- -- -- --"
        );
        assert_eq!(expand("", &r), "");
    }

    #[test]
    fn local_binding_renders_real_pixels_but_does_not_enter_status() {
        let mut cfg = Config {
            cards: vec![Card {
                text_template: "读数 #{ext.zero} · #{ext.missing} · #{cpu_pct}%".into(),
                ..Card::metric(Metric::Text)
            }],
            ..Config::default()
        };
        let reading = Reading {
            local_json: crate::local_json::selected_values(
                br#"{"zero":0,"private":599287}"#,
                &["zero".into(), "missing".into()],
            )
            .unwrap(),
            cpu_pct: Some(25),
            ..Reading::default()
        };
        let none = Reading {
            local_json: Default::default(),
            ..reading.clone()
        };
        assert_eq!(
            expand(&cfg.cards[0].text_template, &reading),
            "读数 0 · -- · 25%"
        );
        assert_eq!(
            local_json_keys("#{ext.zero} #{ext.bad/key} #{ext.missing} #{ext.pending")
                .collect::<Vec<_>>(),
            ["zero", "missing"]
        );
        assert!(visible_reading_changed(&cfg, &none, &reading));
        let wire = serde_json::to_value(&reading).unwrap();
        assert!(wire.get("local_json").is_none());
        assert!(reading.for_status().local_json.is_empty());
        assert_eq!(wire, serde_json::to_value(reading.for_status()).unwrap());
        let mut renderer = Renderer::new();
        let root = Path::new(".");
        let selected = renderer.render(&cfg, &reading, root, 0).to_vec();
        assert_ne!(renderer.render(&cfg, &none, root, 0), selected);
        cfg.cards[0].text_template = "读数 0 · -- · 25%".into();
        assert_eq!(renderer.render(&cfg, &none, root, 0), selected);
        cfg.cards[0].text_template = "读数 #{ext.zero}".into();
        cfg.cards[0].visible = false;
        assert!(!visible_reading_changed(&cfg, &none, &reading));
    }

    #[test]
    fn local_number_renders_only_its_token_and_is_removed_from_status_and_shared_layout() {
        let text = "本机 #{cli.value} / #{cpu_pct}% / #{ext.load}";
        let mut cfg = Config {
            cards: vec![Card {
                text_template: text.into(),
                ..Card::metric(Metric::Text)
            }],
            ..Config::default()
        };
        let absent = Reading {
            cpu_pct: Some(20),
            ..Reading::default()
        };
        let zero = Reading {
            local_number: Some(crate::local_number::Value::try_from(0.).unwrap()),
            local_json: [("load".into(), "31".into())].into(),
            ..absent.clone()
        };
        assert!(uses_cli_number(text));
        assert!(!uses_cli_number("#{cli.value") && !uses_cli_number("#{cli.other}"));
        assert_eq!(expand(text, &absent), "本机 -- / 20% / --");
        assert_eq!(expand(text, &zero), "本机 0 / 20% / 31");
        assert!(zero.for_status().local_number.is_none());
        let serialized = serde_json::to_value(&zero).unwrap();
        assert_eq!(serialized, serde_json::to_value(zero.for_status()).unwrap());
        assert!(serialized.get("local_number").is_none());

        let mut renderer = Renderer::new();
        let root = Path::new(".");
        let live = renderer.render_live(&cfg, &zero, root, 0, 0, None).to_vec();
        assert_ne!(renderer.render(&cfg, &absent, root, 0), live);
        let mut literal = cfg.clone();
        literal.cards[0].text_template = "本机 0 / 20% / 31".into();
        assert_eq!(renderer.render(&literal, &absent, root, 0), live);

        let mut preset = Preset::capture("local number".into(), &cfg);
        let work_config = cfg.to_toml().unwrap();
        crate::theme_file::strip_local_bindings(&mut preset);
        assert_eq!(preset.cards[0].text_template, "本机 -- / #{cpu_pct}% / --");
        assert_eq!(cfg.to_toml().unwrap(), work_config);
        cfg.cards[0].visible = false;
        assert!(!visible_reading_changed(&cfg, &absent, &zero));
    }

    #[test]
    fn local_number_pair_is_visible_only_in_bound_live_pixels_and_not_shared() {
        use crate::local_number::{Pair, Value};

        let template = "A #{cli.a} · B #{cli.b} · #{cli.value} · #{cpu_pct}%";
        let cfg = Config {
            cards: vec![Card {
                text_template: template.into(),
                ..Card::metric(Metric::Text)
            }],
            ..Config::default()
        };
        let mut sample = Reading {
            cpu_pct: Some(10),
            local_number_pair: Some(Pair {
                a: Value::try_from(0.).unwrap(),
                b: Value::try_from(-4142.875).unwrap(),
            }),
            ..Reading::default()
        };
        assert_eq!(
            expand_card(&cfg.cards[0], &sample),
            "A 0 · B -4142.875 · -- · 10%"
        );
        let status = sample.for_status();
        assert!(status.local_number_pair.is_none());
        assert_eq!(
            expand_card(&cfg.cards[0], &status),
            "A -- · B -- · -- · 10%"
        );
        let wire = serde_json::to_string(&sample).unwrap();
        assert_eq!(wire, serde_json::to_string(&status).unwrap());
        assert!(!wire.contains("4142.875") && !wire.contains("local_number_pair"));
        assert!(!uses_cli_number("#{cli.other}") && uses_cli_number("#{cli.a}"));
        assert!(visible_reading_changed(&cfg, &status, &sample));
        sample.local_number_pair = None;
        assert!(!visible_reading_changed(&cfg, &status, &sample));

        let mut preset = Preset::capture("local pair".into(), &cfg);
        crate::theme_file::strip_local_bindings(&mut preset);
        assert_eq!(
            preset.cards[0].text_template,
            "A -- · B -- · -- · #{cpu_pct}%"
        );
        assert_eq!(cfg.cards[0].text_template, template);
    }

    #[test]
    fn units_are_fixed_and_ambiguous_or_invalid_samples_are_not_zero() {
        let mut r = Reading {
            ram_used: Some(3 << 29),
            ram_total: Some(2 << 30),
            down: Some(0),
            up: Some(1536),
            disk_read_bps: Some(2048.),
            disk_write_bps: Some(f64::NAN),
            fans: vec![FanReading {
                id: "fan1".into(),
                rpm: Some(1234),
                duty_pct: Some(0),
                ..Default::default()
            }],
            ..Default::default()
        };
        assert_eq!(
            expand(
                "#{ram_pct}% #{ram_used_gib}/#{ram_total_gib} #{up_kib_s}/#{down_kib_s} #{disk_read_kib_s}/#{disk_write_kib_s} #{fan_rpm}/#{fan_pwm}",
                &r
            ),
            "75% 1.5/2.0 1.5/0.0 2.0/-- 1234/0"
        );
        r.ram_total = Some(0);
        r.disk_read_bps = Some(-1.);
        r.fans.push(FanReading {
            id: "fan2".into(),
            ..Default::default()
        });
        assert_eq!(
            expand("#{ram_pct} #{disk_read_kib_s} #{fan_rpm} #{fan_pwm}", &r),
            "-- -- -- --"
        );
    }

    #[test]
    fn cpu_gpu_max_load_compares_current_samples_and_requires_both_channels() {
        for (cpu_pct, gpu_pct, expected) in [
            (Some(81), Some(24), "81"),
            (Some(13), Some(100), "100"),
            (Some(58), Some(58), "58"),
            (Some(0), Some(0), "0"),
            (None, Some(0), "--"),
            (Some(0), None, "--"),
            (None, None, "--"),
        ] {
            let reading = Reading {
                cpu_pct,
                gpu_pct,
                ..Reading::default()
            };
            assert_eq!(
                expand("负载 #{cpu_gpu_max_load}%", &reading),
                format!("负载 {expected}%")
            );
        }
        assert!(
            fields().any(
                |(key, label)| key == CPU_GPU_MAX_LOAD_KEY && label == "CPU / GPU 较高负载 (%)"
            )
        );
    }

    #[test]
    fn cpu_gpu_max_load_draws_the_current_max_and_ignores_unchanged_output() {
        let cfg = Config {
            cards: vec![Card {
                text_template: "负载 #{cpu_gpu_max_load}%".into(),
                ..Card::metric(Metric::Text)
            }],
            ..Config::default()
        };
        let reading = |cpu_pct, gpu_pct| Reading {
            cpu_pct,
            gpu_pct,
            ..Reading::default()
        };
        let first = reading(Some(63), Some(20));
        let same = reading(Some(41), Some(63));
        let increased = reading(Some(41), Some(79));
        let missing = reading(Some(41), None);
        assert!(!visible_reading_changed(&cfg, &first, &same));
        assert!(visible_reading_changed(&cfg, &same, &increased));
        assert!(visible_reading_changed(&cfg, &increased, &missing));

        let mut renderer = Renderer::new();
        let mut literal = cfg.clone();
        let root = Path::new(".");
        for (sample, output) in [(&first, "63"), (&increased, "79"), (&missing, "--")] {
            let actual = renderer.render(&cfg, sample, root, 0).to_vec();
            literal.cards[0].text_template = format!("负载 {output}%");
            assert_eq!(actual, renderer.render(&literal, sample, root, 0));
        }
    }

    #[test]
    fn cpu_gpu_max_temp_keeps_valid_celsius_values_and_requires_both_channels() {
        let text = "较高 #{cpu_gpu_max_temp} °C / #{max(cpu_temp,gpu_temp)}";
        for (cpu_temp, gpu_temp, expected) in [
            (Some(77), Some(61), "77"),
            (Some(33), Some(68), "68"),
            (Some(54), Some(54), "54"),
            (Some(-11), Some(-7), "-7"),
            (Some(0), Some(-9), "0"),
            (Some(0), Some(0), "0"),
            (None, Some(92), "--"),
            (Some(95), None, "--"),
            (None, None, "--"),
        ] {
            let current = Reading {
                cpu_temp,
                gpu_temp,
                // Raw warning values are intentionally not candidate readings.
                alert_raw_temperatures: Some(crate::monitor::AlertTemperatures {
                    cpu: Some(99),
                    gpu: Some(128),
                }),
                ..Reading::default()
            };
            assert_eq!(expand(text, &current), format!("较高 {expected} °C / --"));
        }
        assert!(fields().any(|(key, label)|
            key == CPU_GPU_MAX_TEMP_KEY && label == "CPU / GPU 最高温 (°C)"
        ));
    }

    #[test]
    fn cpu_gpu_max_temp_matches_literal_frames_and_tracks_only_its_visible_value() {
        let cfg = Config {
            cards: vec![Card {
                text_template: "最高温 #{cpu_gpu_max_temp} °C".into(),
                ..Card::metric(Metric::Text)
            }],
            ..Config::default()
        };
        let reading = |cpu_temp, gpu_temp| Reading {
            cpu_temp,
            gpu_temp,
            ..Reading::default()
        };
        let first = reading(Some(70), Some(51));
        let same = reading(Some(48), Some(70));
        let higher = reading(Some(48), Some(75));
        let missing = reading(None, Some(75));
        let zero = reading(Some(0), Some(-5));
        let negative = reading(Some(-7), Some(-3));
        assert!(!visible_reading_changed(&cfg, &first, &same));
        assert!(visible_reading_changed(&cfg, &same, &higher));
        assert!(visible_reading_changed(&cfg, &higher, &missing));
        assert!(visible_reading_changed(&cfg, &missing, &zero));

        let mut renderer = Renderer::new();
        let root = Path::new(".");
        let mut literal = cfg.clone();
        for (sample, output) in [
            (&first, "70"),
            (&same, "70"),
            (&higher, "75"),
            (&missing, "--"),
            (&zero, "0"),
            (&negative, "-3"),
        ] {
            let actual = renderer.render(&cfg, sample, root, 0).to_vec();
            literal.cards[0].text_template = format!("最高温 {output} °C");
            assert_eq!(
                actual,
                renderer.render(&literal, sample, root, 0),
                "{output}"
            );
        }
    }

    #[test]
    fn cpu_gpu_max_temp_round_trips_config_and_theme() {
        let root = std::env::temp_dir().join(crate::config::random_id().unwrap());
        std::fs::create_dir(&root).unwrap();
        let token = "较高 #{cpu_gpu_max_temp} °C";
        let card = Card {
            text_template: token.into(),
            ..Card::metric(Metric::Text)
        };
        let cfg = Config {
            cards: vec![card.clone()],
            ..Config::default()
        };
        let toml = cfg.to_toml().unwrap();
        assert!(!toml.contains("text_sum"));
        assert_eq!(toml.matches("cpu_gpu_max_temp").count(), 1);
        assert_eq!(toml::from_str::<Config>(&toml).unwrap(), cfg);

        let package = root.join("local-theme.vktheme");
        let preset = Preset::capture("较高显示温度".into(), &cfg);
        crate::theme_package::export(&package, &root, preset, &[], &[]).unwrap();
        let (packed, asset) = crate::theme_package::import(&package)
            .unwrap()
            .prepare(&root)
            .unwrap();
        assert!(asset.is_none());
        assert_eq!(packed.cards[0], card);
        assert_eq!(
            expand_card(&packed.cards[0], &Reading::default()),
            "较高 -- °C"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn cpu_gpu_power_requires_both_display_values_and_never_uses_system_power() {
        let reading = |cpu_watts, gpu_watts| Reading {
            cpu_watts,
            gpu_watts,
            system_watts: Some(298),
            ..Reading::default()
        };
        let line = "#{cpu_gpu_watts} W / #{system_watts} W / #{cpu_watts + gpu_watts}";
        for (cpu, gpu, expected) in [
            (Some(47), Some(137), "184 W / 298 W / --"),
            (None, Some(137), "-- W / 298 W / --"),
            (Some(47), None, "-- W / 298 W / --"),
            (Some(0), Some(0), "0 W / 298 W / --"),
            (Some(0), Some(137), "137 W / 298 W / --"),
            (Some(u16::MAX), Some(u16::MAX), "131070 W / 298 W / --"),
        ] {
            assert_eq!(expand(line, &reading(cpu, gpu)), expected);
        }
    }

    #[test]
    fn cpu_gpu_power_matches_literal_pixels_and_only_its_visible_value_dirties_frames() {
        let cfg = Config {
            cards: vec![Card {
                text_template: "CPU + GPU #{cpu_gpu_watts} W".into(),
                ..Card::metric(Metric::Text)
            }],
            ..Config::default()
        };
        let reading = |cpu_watts, gpu_watts| Reading {
            cpu_watts,
            gpu_watts,
            ..Reading::default()
        };
        let a = reading(Some(47), Some(137));
        let b = reading(Some(49), Some(135));
        let missing = reading(None, Some(137));
        let zero = reading(Some(0), Some(0));
        assert!(!visible_reading_changed(&cfg, &a, &b));
        assert!(visible_reading_changed(&cfg, &a, &missing));
        assert!(visible_reading_changed(&cfg, &missing, &zero));
        let mut renderer = Renderer::new();
        let root = Path::new(".");
        let first = renderer.render(&cfg, &a, root, 0).to_vec();
        assert_eq!(renderer.render(&cfg, &b, root, 0), first);
        let mut literal = cfg.clone();
        for (sample, shown) in [(&a, "184"), (&missing, "--"), (&zero, "0")] {
            let pixels = renderer.render(&cfg, sample, root, 0).to_vec();
            literal.cards[0].text_template = format!("CPU + GPU {shown} W");
            assert_eq!(
                renderer.render(&literal, &Reading::default(), root, 0),
                pixels
            );
            if shown != "184" {
                assert_ne!(pixels, first);
            }
        }
    }

    #[test]
    fn cpu_gpu_power_binding_roundtrips_without_a_new_config_or_theme_field() {
        let root = std::env::temp_dir().join(crate::config::random_id().unwrap());
        std::fs::create_dir(&root).unwrap();
        let text = "CPU + GPU #{cpu_gpu_watts} W";
        let cfg = Config {
            cards: vec![Card {
                text_template: text.into(),
                ..Card::metric(Metric::Text)
            }],
            ..Config::default()
        };
        assert_eq!(
            toml::from_str::<Config>(&cfg.to_toml().unwrap()).unwrap(),
            cfg
        );
        let preset = Preset::capture("估算功耗".into(), &cfg);
        let package = root.join("power.vktheme");
        crate::theme_package::export(&package, &root, preset, &[], &[]).unwrap();
        let (packaged, asset) = crate::theme_package::import(&package)
            .unwrap()
            .prepare(&root)
            .unwrap();
        assert!(asset.is_none());
        assert_eq!(packaged.cards[0].text_template, text);
        let r = Reading {
            cpu_watts: Some(60),
            gpu_watts: Some(84),
            ..Reading::default()
        };
        assert_eq!(
            expand(&packaged.cards[0].text_template, &r),
            "CPU + GPU 144 W"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn configured_sum_uses_only_the_chosen_complete_pair_and_rounds_once() {
        let mut card = Card {
            text_template: "#{sum} / #{cpu_gpu_watts} / #{system_watts}".into(),
            ..Card::metric(Metric::Text)
        };
        let mut r = Reading {
            cpu_watts: Some(u16::MAX),
            gpu_watts: Some(u16::MAX),
            system_watts: Some(298),
            up: Some(1 << 63),
            down: Some(1536),
            disk_read_bps: Some(200.),
            disk_write_bps: Some(200.),
            ..Reading::default()
        };
        assert_eq!(expand_card(&card, &r), "-- / 131070 / 298");
        assert_eq!(expand(&card.text_template, &r), expand_card(&card, &r));
        card.text_sum = Some(TextSum::CpuGpuPower);
        assert_eq!(expand_card(&card, &r), "131070 / 131070 / 298");
        r.cpu_watts = None;
        assert_eq!(expand_card(&card, &r), "-- / -- / 298");
        card.text_sum = Some(TextSum::NetworkTraffic);
        assert_eq!(expand_card(&card, &r), "9007199254740993.5 / -- / 298");
        r.up = Some(200);
        r.down = Some(200);
        assert_eq!(expand_card(&card, &r), "0.4 / -- / 298");
        r.up = Some(256);
        r.down = Some(0);
        assert_eq!(expand_card(&card, &r), "0.2 / -- / 298");
        r.up = Some(0);
        assert_eq!(expand_card(&card, &r), "0.0 / -- / 298");
        r.down = None;
        assert_eq!(expand_card(&card, &r), "-- / -- / 298");
        card.text_sum = Some(TextSum::DiskThroughput);
        assert_eq!(expand_card(&card, &r), "0.4 / -- / 298");
        r.disk_read_bps = Some(0.);
        r.disk_write_bps = Some(0.);
        assert_eq!(expand_card(&card, &r), "0.0 / -- / 298");
        for bad in [None, Some(-1.), Some(f64::NAN), Some(f64::INFINITY)] {
            r.disk_write_bps = bad;
            assert_eq!(expand_card(&card, &r), "-- / -- / 298");
        }
    }

    #[test]
    fn unused_vram_requires_a_valid_pair_and_subtracts_before_formatting() {
        let sample = |total, used| Reading {
            vram_total: total,
            vram_used: used,
            ..Reading::default()
        };
        let gib = 1_u64 << 30;
        for (total, used, expected) in [
            (Some(12 * gib), Some(4 * gib), "8.0"),
            (Some(12 * gib), Some(12 * gib), "0.0"),
            (Some(12 * gib), Some(0), "12.0"),
            (Some(u64::MAX), Some(u64::MAX - gib), "1.0"),
            (Some(u64::MAX), Some(u64::MAX - 1), "0.0"),
            (Some(u64::MAX), Some(u64::MAX - gib / 20), "0.0"),
            (Some(u64::MAX), Some(u64::MAX - gib / 20 - 1), "0.1"),
            (Some(gib), Some(gib + 1), "--"),
            (Some(0), Some(0), "--"),
            (None, Some(0), "--"),
            (Some(gib), None, "--"),
        ] {
            assert_eq!(expand("#{vram_free_gib}", &sample(total, used)), expected);
        }
        assert_eq!(
            expand(
                "#{vram_used_gib}/#{vram_total_gib}",
                &sample(Some(12 * gib), Some(4 * gib))
            ),
            "4.0/12.0"
        );
        assert_eq!(fields().last(), Some((VRAM_FREE_KEY, "GPU 未用显存 (GiB)")));
    }

    #[test]
    fn unused_vram_pixels_and_dirty_tracking_follow_existing_text_path() {
        let mut cfg = Config {
            cards: vec![Card {
                text_template: "未用 #{vram_free_gib} GiB".into(),
                ..Card::metric(Metric::Text)
            }],
            ..Config::default()
        };
        let sample = |used| Reading {
            vram_total: Some(8 << 30),
            vram_used: used,
            ..Reading::default()
        };
        let some = sample(Some(5 << 30));
        let same_text = sample(Some((5 << 30) + 1));
        let full = sample(Some(8 << 30));
        let missing = sample(None);
        assert!(!visible_reading_changed(&cfg, &some, &same_text));
        assert!(visible_reading_changed(&cfg, &some, &full));
        assert!(visible_reading_changed(&cfg, &full, &missing));
        let mut renderer = Renderer::new();
        let root = Path::new(".");
        let mut literal = cfg.clone();
        for (r, value) in [(&some, "3.0"), (&full, "0.0"), (&missing, "--")] {
            let actual = renderer.render(&cfg, r, root, 0).to_vec();
            literal.cards[0].text_template = format!("未用 {value} GiB");
            assert_eq!(actual, renderer.render(&literal, r, root, 0));
        }
        let serialized = cfg.to_toml().unwrap();
        let back: Config = toml::from_str(&serialized).unwrap();
        assert_eq!(back.cards[0].text_template, cfg.cards[0].text_template);
        let theme_dir = std::env::temp_dir().join(crate::config::random_id().unwrap());
        std::fs::create_dir(&theme_dir).unwrap();
        let package = theme_dir.join("text.vktheme");
        let preset = Preset::capture("显存".into(), &cfg);
        crate::theme_package::export(&package, &theme_dir, preset, &[], &[]).unwrap();
        let (packed, asset) = crate::theme_package::import(&package)
            .unwrap()
            .prepare(&theme_dir)
            .unwrap();
        assert!(asset.is_none());
        assert_eq!(packed.cards[0], cfg.cards[0]);
        assert_eq!(
            expand_card(&packed.cards[0], &Reading::default()),
            "未用 -- GiB"
        );
        std::fs::remove_dir_all(theme_dir).unwrap();
        cfg.cards[0].text_template = "无绑定".into();
        assert!(!visible_reading_changed(&cfg, &some, &missing));
    }

    #[test]
    fn configured_sum_uses_same_pixels_and_dirty_value_as_live_text() {
        let mut cfg = Config {
            cards: vec![Card {
                text_template: "合计 #{sum} KiB/s".into(),
                text_sum: Some(TextSum::NetworkTraffic),
                ..Card::metric(Metric::Text)
            }],
            ..Config::default()
        };
        let reading = |up, down| Reading {
            up,
            down,
            ..Reading::default()
        };
        let valid = reading(Some(1536), Some(512));
        let same = reading(Some(1537), Some(513));
        let missing = reading(Some(1536), None);
        let zero = reading(Some(0), Some(0));
        assert!(!visible_reading_changed(&cfg, &valid, &same));
        assert!(visible_reading_changed(&cfg, &valid, &missing));
        assert!(visible_reading_changed(&cfg, &missing, &zero));
        let mut renderer = Renderer::new();
        let root = Path::new(".");
        let mut literal = cfg.clone();
        for (sample, shown) in [
            (&valid, "2.0"),
            (&same, "2.0"),
            (&missing, "--"),
            (&zero, "0.0"),
        ] {
            let live = renderer
                .render_live(&cfg, sample, root, 0, 0, None)
                .to_vec();
            assert_eq!(renderer.render(&cfg, sample, root, 0), live);
            literal.cards[0].text_template = format!("合计 {shown} KiB/s");
            assert_eq!(
                renderer.render(&literal, &Reading::default(), root, 0),
                live
            );
        }
        // Old documents may already use an unknown literal token named sum.
        // Leaving the new option off must neither add fields nor bind that token.
        cfg.cards[0].text_sum = None;
        assert!(!visible_reading_changed(&cfg, &valid, &zero));
        let disabled = renderer.render(&cfg, &valid, root, 0).to_vec();
        assert_eq!(renderer.render(&cfg, &missing, root, 0), disabled);
        cfg.cards[0].text_sum = Some(TextSum::NetworkTraffic);
        cfg.cards[0].visible = false;
        assert!(!visible_reading_changed(&cfg, &valid, &zero));
        cfg.cards[0].visible = true;
        cfg.cards[0].text_template = "没有绑定的模板".into();
        assert!(!visible_reading_changed(&cfg, &valid, &zero));
    }

    #[test]
    fn temperature_pair_matches_display_pixels_and_invalidates_only_changed_output() {
        use crate::config::TemperaturePair;

        let mut cfg = Config {
            cards: vec![Card {
                text_template: "#{sum} °C".into(),
                text_sum: Some(TextSum::Temperature(TemperaturePair::default())),
                ..Card::metric(Metric::Text)
            }],
            ..Config::default()
        };
        let reading = |cpu_temp, gpu_temp| Reading {
            cpu_temp,
            gpu_temp,
            ..Reading::default()
        };
        let first = reading(Some(40), Some(61));
        let same = reading(Some(41), Some(62));
        let zero = reading(Some(0), Some(0));
        let missing = reading(Some(0), None);
        let missing_cpu = reading(None, Some(0));
        assert!(!visible_reading_changed(&cfg, &first, &same));
        assert!(visible_reading_changed(&cfg, &first, &zero));
        assert!(visible_reading_changed(&cfg, &zero, &missing));
        assert!(!visible_reading_changed(&cfg, &missing, &missing_cpu));
        let mut renderer = Renderer::new();
        let mut literal = cfg.clone();
        let root = Path::new(".");
        for (sample, shown) in [
            (&first, "-21"),
            (&same, "-21"),
            (&zero, "0"),
            (&missing, "--"),
            (&missing_cpu, "--"),
        ] {
            let pixels = renderer
                .render_live(&cfg, sample, root, 0, 0, None)
                .to_vec();
            literal.cards[0].text_template = format!("{shown} °C");
            assert_eq!(
                renderer.render(&literal, &Reading::default(), root, 0),
                pixels
            );
        }
        cfg.cards[0].text_sum = Some(TextSum::Temperature(TemperaturePair {
            first: TemperatureInput::Gpu,
            operation: TemperaturePairOperation::Difference,
        }));
        assert_eq!(expand_card(&cfg.cards[0], &first), "21 °C");
        assert_eq!(
            expand_card(&cfg.cards[0], &reading(Some(i16::MIN), Some(i16::MAX))),
            "65535 °C"
        );
        cfg.cards[0].text_sum = Some(TextSum::Temperature(TemperaturePair {
            first: TemperatureInput::Gpu,
            operation: TemperaturePairOperation::Lower,
        }));
        assert_eq!(expand_card(&cfg.cards[0], &first), "40 °C");
        assert_eq!(expand_card(&cfg.cards[0], &missing), "-- °C");
        assert_eq!(expand_card(&cfg.cards[0], &zero), "0 °C");
        assert_eq!(
            expand_card(&cfg.cards[0], &reading(Some(0), Some(3))),
            "0 °C"
        );
    }

    #[test]
    fn temperature_pair_roundtrips_and_old_sum_layout_bytes_do_not_change() {
        use crate::config::TemperaturePair;

        let root = std::env::temp_dir().join(crate::config::random_id().unwrap());
        std::fs::create_dir(&root).unwrap();
        let mut cfg = Config {
            cards: vec![Card {
                text_template: "#{sum} °C / #{ext.local}".into(),
                text_sum: Some(TextSum::NetworkTraffic),
                ..Card::metric(Metric::Text)
            }],
            ..Config::default()
        };
        let export = |name, cfg: &Config| {
            let path = root.join(name);
            let preset = Preset::capture("Combined".into(), cfg);
            crate::theme_package::export(&path, &root, preset, &[], &[]).unwrap();
            path
        };
        let old = cfg.to_toml().unwrap();
        assert!(old.contains("text_sum = \"network_traffic\""));
        assert_eq!(
            serde_json::to_string(&cfg.cards[0].text_sum.unwrap()).unwrap(),
            "\"network_traffic\""
        );
        let old_package = export("legacy.vktheme", &cfg);
        let choice = TextSum::Temperature(TemperaturePair {
            first: TemperatureInput::Gpu,
            operation: TemperaturePairOperation::Lower,
        });
        cfg.cards[0].text_sum = Some(choice);
        cfg.presets.push(Preset::capture("Thermal".into(), &cfg));
        assert_eq!(
            toml::from_str::<Config>(&cfg.to_toml().unwrap()).unwrap(),
            cfg
        );
        assert_eq!(
            serde_json::from_str::<Config>(&serde_json::to_string(&cfg).unwrap()).unwrap(),
            cfg
        );
        cfg.presets.pop();
        let selected = export("thermal.vktheme", &cfg);
        let (from_theme, assets) = crate::theme_package::import(&selected)
            .unwrap()
            .prepare(&root)
            .unwrap();
        assert!(assets.is_none());
        assert_eq!(from_theme.cards[0].text_sum, Some(choice));
        assert_eq!(from_theme.cards[0].text_template, "#{sum} °C / --");
        assert!(
            toml::from_str::<Config>(
                &cfg.to_toml()
                    .unwrap()
                    .replace("first = \"gpu\"", "first = \"ram_pct\"")
            )
            .is_err()
        );
        cfg.cards[0].text_sum = Some(TextSum::NetworkTraffic);
        assert_eq!(cfg.to_toml().unwrap(), old);
        assert_eq!(
            std::fs::read(old_package).unwrap(),
            std::fs::read(export("after.vktheme", &cfg)).unwrap()
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn configured_sum_roundtrips_in_work_config_and_portable_layout_without_private_values() {
        let root = std::env::temp_dir().join(crate::config::random_id().unwrap());
        std::fs::create_dir(&root).unwrap();
        let mut cfg = Config {
            cards: vec![Card {
                text_template: "网络 #{sum} / #{ext.local}".into(),
                ..Card::metric(Metric::Text)
            }],
            ..Config::default()
        };
        let old = cfg.to_toml().unwrap();
        assert!(!old.contains("text_sum"));
        assert_eq!(toml::from_str::<Config>(&old).unwrap(), cfg);
        cfg.cards[0].text_sum = Some(TextSum::NetworkTraffic);
        let preset = Preset::capture("With sum".into(), &cfg);
        cfg.presets.push(preset.clone());
        assert_eq!(
            toml::from_str::<Config>(&cfg.to_toml().unwrap()).unwrap(),
            cfg
        );
        let mut non_text = cfg.clone();
        non_text.cards[0].metric = Metric::Cpu;
        non_text.cards[0].text_template.clear();
        assert!(non_text.validate().is_err());
        cfg.presets.pop();
        let package = root.join("sum.vktheme");
        crate::theme_package::export(&package, &root, preset, &[], &[]).unwrap();
        let (from_theme, assets) = crate::theme_package::import(&package)
            .unwrap()
            .prepare(&root)
            .unwrap();
        assert!(assets.is_none());
        let r = Reading {
            up: Some(1024),
            down: Some(2048),
            local_json: [("local".into(), "480".into())].into(),
            ..Reading::default()
        };
        assert_eq!(from_theme.cards[0].text_sum, Some(TextSum::NetworkTraffic));
        assert_eq!(expand_card(&from_theme.cards[0], &r), "网络 3.0 / --");
        cfg.cards[0].text_sum = None;
        assert_eq!(cfg.to_toml().unwrap(), old);
        assert!(
            !serde_json::to_string(&cfg.cards[0])
                .unwrap()
                .contains("text_sum")
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn old_cards_omit_template_and_new_cards_roundtrip_with_a_single_line_limit() {
        let mut cfg = Config::default();
        let old = cfg.to_toml().unwrap();
        assert!(!old.contains("text_template"));
        assert_eq!(toml::from_str::<Config>(&old).unwrap(), cfg);
        cfg.cards = vec![Card::metric(Metric::Text)];
        cfg.presets.push(Preset::capture("组合".into(), &cfg));
        cfg.cards[0].text_template = "字".repeat(TEXT_TEMPLATE_LIMIT);
        assert_eq!(
            toml::from_str::<Config>(&cfg.to_toml().unwrap()).unwrap(),
            cfg
        );
        cfg.cards[0].text_template.push('字');
        assert!(cfg.validate().is_err());
        cfg.cards[0].text_template = "x\ny".into();
        assert!(cfg.validate().is_err());
        cfg.cards[0] = Card::metric(Metric::Cpu);
        cfg.presets.last_mut().unwrap().cards[0]
            .text_template
            .push('\t');
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn reject_multiline_templates_in_config_and_portable_presets_before_layout() {
        let mut cfg = Config {
            cards: vec![Card::metric(Metric::Text)],
            ..Default::default()
        };
        let reading = Reading::default();
        for ch in [
            '\n', '\r', '\t', '\0', '\u{b}', '\u{c}', '\u{85}', '\u{2028}', '\u{2029}',
        ] {
            cfg.cards[0].text_template = ch.to_string();
            assert!(cfg.validate().is_err());
            let preset = Preset::capture("Text".into(), &cfg);
            assert!(crate::theme_file::verify_portable(&preset).is_err());
            assert_eq!(expand(&cfg.cards[0].text_template, &reading), "");
        }
        let valid = "温度・かな・한글 e\u{301} #{cpu_temp}";
        cfg.cards[0].text_template = valid.into();
        assert!(cfg.validate().is_ok());
        assert_eq!(expand(valid, &reading), "温度・かな・한글 e\u{301} --");
    }

    #[test]
    fn png_card_stays_visible_and_unchanged_when_a_text_binding_updates() {
        use crate::{WIDTH, image_card::ImageCard, monitor::tiles};

        let root = std::env::temp_dir().join(crate::config::random_id().unwrap());
        std::fs::create_dir(&root).unwrap();
        let color = [20, 92, 151, 255];
        image::RgbaImage::from_pixel(2, 2, image::Rgba(color))
            .save(root.join("picture.png"))
            .unwrap();
        let cfg = Config {
            cards: vec![
                Card {
                    text_template: "CPU #{cpu_pct}% · #{missing}".into(),
                    ..Card::metric(Metric::Text)
                },
                Card {
                    image: Some(ImageCard {
                        path: "picture.png".into(),
                        ..Default::default()
                    }),
                    ..Card::metric(Metric::Image)
                },
            ],
            ..Default::default()
        };
        assert!(cfg.validate().is_ok());
        let a = Reading {
            cpu_pct: Some(0),
            ..Default::default()
        };
        let b = Reading {
            cpu_pct: Some(52),
            ..a.clone()
        };
        assert!(visible_reading_changed(&cfg, &a, &b));
        let mut renderer = Renderer::new();
        let first = renderer.render(&cfg, &a, &root, 0).to_vec();
        let second = renderer.render(&cfg, &b, &root, 0);
        let tiles = tiles(&cfg);
        let [text, picture] = tiles.as_slice() else {
            unreachable!();
        };
        let center =
            (picture.y + picture.h / 2) as usize * WIDTH + (picture.x + picture.w / 2) as usize;
        assert_eq!(first.as_chunks::<4>().0[center], color);
        assert_eq!(second.as_chunks::<4>().0[center], color);
        let mut changed = 0;
        for (i, (old, new)) in first
            .as_chunks::<4>()
            .0
            .iter()
            .zip(second.as_chunks::<4>().0)
            .enumerate()
        {
            if old != new {
                let (x, y) = ((i % WIDTH) as u32, (i / WIDTH) as u32);
                assert!((text.x..text.x + text.w).contains(&x));
                assert!((text.y..text.y + text.h).contains(&y));
                changed += 1;
            }
        }
        assert!(changed > 0);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn shared_layout_drops_local_disk_choice_even_without_artwork() {
        let root = std::env::temp_dir().join(crate::config::random_id().unwrap());
        std::fs::create_dir(&root).unwrap();
        let layout = br#"{"name":"Layout","cards":[{"metric":"disk","disk_letter":"D"}]}"#;
        let theme = root.join("plain.vktheme");
        std::fs::write(
            &theme,
            [
                b"VKTHEME2".as_slice(),
                &(layout.len() as u32).to_le_bytes(),
                layout,
                &[0; 5],
            ]
            .concat(),
        )
        .unwrap();
        let (restored, asset) = crate::theme_package::import(&theme)
            .unwrap()
            .prepare(&root)
            .unwrap();
        assert!(asset.is_none());
        assert!(restored.visual.is_none());
        let card = &restored.cards[0];
        assert_eq!(card.metric, Metric::Disk);
        assert!(card.disk_letter.is_none());
        assert!(card.image.is_none() && card.text_template.is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn explicit_fan_role_text_uses_only_current_bound_samples_and_shares_no_ids() {
        use crate::config::Instrument;
        let binding = |role, id: &str| Card {
            visible: false,
            instrument: Some(Instrument {
                fan_role: Some(role),
                fan_id: Some(id.into()),
                ..Default::default()
            }),
            ..Card::metric(Metric::Fan)
        };
        let sample = |id: &str, rpm, duty_pct| FanReading {
            id: id.into(),
            rpm,
            duty_pct,
            ..Default::default()
        };
        let mut cfg = Config {
            cards: vec![
                Card {
                    text_template: "#{cpu_fan_rpm}/#{cpu_fan_pwm} #{gpu_fan_rpm}/#{gpu_fan_pwm}"
                        .into(),
                    ..Card::metric(Metric::Text)
                },
                binding(FanRole::Cpu, "assigned-cpu"),
                binding(FanRole::Gpu, "assigned-gpu"),
            ],
            ..Default::default()
        };
        cfg.validate().unwrap();
        let live = Reading {
            fans: vec![
                sample("assigned-gpu", Some(1220), None),
                sample("assigned-cpu", Some(0), Some(0)),
                sample("other-source", Some(980), Some(70)),
            ],
            ..Default::default()
        };
        let line = |cards: &[Card], r: &Reading| expand_page_card(&cards[0], cards, r);
        assert_eq!(line(&cfg.cards, &live), "0/0 1220/--");
        assert_eq!(line(&cfg.cards, &Reading::default()), "--/-- --/--");
        let mut r = live.clone();
        r.fans[0].duty_pct = Some(101);
        r.fans[2].rpm = Some(0);
        assert!(!visible_reading_changed(&cfg, &live, &r));
        r.fans.remove(1);
        assert_eq!(line(&cfg.cards, &r), "--/-- 1220/--");
        assert!(visible_reading_changed(&cfg, &live, &r));
        r.fans.push(live.fans[0].clone());
        assert_eq!(line(&cfg.cards, &r), "--/-- --/--");
        cfg.cards.push(binding(FanRole::Cpu, "other-source"));
        assert_eq!(line(&cfg.cards, &live), "--/-- 1220/--");
        cfg.cards.pop();
        cfg.cards[2] = binding(FanRole::Gpu, "assigned-cpu");
        assert_eq!(line(&cfg.cards, &live), "--/-- --/--");
        cfg.cards[2] = binding(FanRole::Gpu, "assigned-gpu");
        let mut renderer = Renderer::new();
        let pixels = renderer.render(&cfg, &live, Path::new(""), 0).to_vec();
        let mut literal = cfg.clone();
        literal.cards[0].text_template = "0/0 1220/--".into();
        assert_eq!(
            renderer.render(&literal, &Reading::default(), Path::new(""), 0),
            pixels
        );
        assert_ne!(
            renderer.render(&cfg, &Reading::default(), Path::new(""), 0),
            pixels
        );

        let root = std::env::temp_dir().join(crate::config::random_id().unwrap());
        std::fs::create_dir(&root).unwrap();
        let package = root.join("fan-role.vktheme");
        crate::theme_package::export(
            &package,
            &root,
            Preset::capture("Fans".into(), &cfg),
            &[],
            &[],
        )
        .unwrap();
        let bytes = std::fs::read(&package).unwrap();
        assert!(!String::from_utf8_lossy(&bytes).contains("assigned-"));
        let (preset, _) = crate::theme_package::import(&package)
            .unwrap()
            .prepare(&root)
            .unwrap();
        assert_eq!(preset.cards[0].text_template, cfg.cards[0].text_template);
        assert!(
            preset.cards[1..]
                .iter()
                .all(|c| c.fan_role().is_none() && c.instrument.as_ref().unwrap().fan_id.is_none())
        );
        assert_eq!(line(&preset.cards, &live), "--/-- --/--");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn only_visible_rendered_fields_dirty_the_frame_and_match_literal_pixels() {
        let mut cfg = Config {
            cards: vec![Card {
                text_template: "负载 かな 한글 #{cpu_pct}% / #{gpu_temp}°C".into(),
                ..Card::metric(Metric::Text)
            }],
            ..Default::default()
        };
        let mut a = Reading::default();
        let mut b = Reading {
            cpu_pct: Some(0),
            gpu_temp: Some(48),
            ..Default::default()
        };
        let mut renderer = Renderer::new();
        let mut render =
            |cfg: &Config, r: &Reading| renderer.render(cfg, r, Path::new(""), 0).to_vec();
        assert!(visible_reading_changed(&cfg, &a, &b));
        let pixels = render(&cfg, &b);
        assert_ne!(pixels, render(&cfg, &a));
        let mut literal = cfg.clone();
        literal.cards[0].text_template = "负载 かな 한글 0% / 48°C".into();
        assert_eq!(pixels, render(&literal, &a));
        a = b.clone();
        b.gpu_pct = Some(52);
        assert!(!visible_reading_changed(&cfg, &a, &b));
        assert_eq!(pixels, render(&cfg, &b));
        b.gpu_temp = None;
        assert!(visible_reading_changed(&cfg, &a, &b));
        cfg.cards[0].visible = false;
        assert!(!visible_reading_changed(&cfg, &a, &b));
        assert_eq!(render(&cfg, &a), render(&cfg, &b));
    }
}
