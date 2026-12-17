//! A layout-only V1 copy. No asset source is opened.
use super::{MAGIC, MAX_LAYOUT, invalid, portable::strip_hardware};
use crate::{
    config::{Preset, WallpaperFit},
    private_output,
    theme_file::{local_theme_path, strip_local_paths, verify_portable},
};
use std::{
    io::{self, Write},
    path::Path,
};

pub struct CompatibleV1 {
    theme: Preset,
    omissions: Vec<&'static str>,
}

impl CompatibleV1 {
    pub fn new(mut theme: Preset) -> Self {
        let mut omissions = Vec::new();
        let mut note = |changed, label| {
            if changed && !omissions.contains(&label) {
                omissions.push(label);
            }
        };
        if let Some(background) = theme.visual.as_mut().map(|v| &mut v.background) {
            note(!background.path.is_empty(), "壁纸素材");
            note(
                background.wallpaper_fit != WallpaperFit::Cover,
                "完整显示构图改为铺满裁剪",
            );
            background.wallpaper_fit = WallpaperFit::Cover;
        }
        let original_text: Vec<_> = theme
            .cards
            .iter()
            .map(|c| c.text_template.clone())
            .collect();
        for card in &mut theme.cards {
            note(card.disk_letter.is_some(), "本机盘符绑定");
            if let Some(instrument) = &mut card.instrument {
                note(
                    instrument.fan_id.is_some() || instrument.fan_role.is_some(),
                    "本机风扇绑定",
                );
                note(instrument.center_glyph.take().is_some(), "自选中心图标");
            }
            if let Some(image) = &mut card.image {
                note(
                    !image.path.is_empty()
                        || image.temperature_swap.is_some()
                        || image.gif_speed_role.is_some(),
                    "图片素材及本机切换／跟随设置",
                );
                note(image.tint.take().is_some(), "图片单色着色");
                note(std::mem::take(&mut image.rounded_clip), "图片圆角裁切");
            }
            note(
                card.text_sum.take().is_some(),
                "文字组合指标（原占位符可显示 --）",
            );
            note(std::mem::take(&mut card.text_tabular_digits), "纯数值等宽");
            note(
                std::mem::take(&mut card.text_tabular_units),
                "带单位数字等宽",
            );
        }
        strip_local_paths(&mut theme);
        strip_hardware(&mut theme);
        note(
            original_text
                .iter()
                .zip(&theme.cards)
                .any(|(before, after)| before != &after.text_template),
            "本机文字数据绑定",
        );
        Self { theme, omissions }
    }

    pub fn omissions(&self) -> &[&'static str] {
        &self.omissions
    }

    pub fn export(self, path: &Path) -> io::Result<()> {
        local_theme_path(path, "vktheme")?;
        let leaf = path
            .as_os_str()
            .as_encoded_bytes()
            .rsplit(|&byte| byte == b'/' || (cfg!(windows) && byte == b'\\'))
            .next()
            .unwrap_or_default();
        if leaf.is_empty() || matches!(leaf, b"." | b"..") {
            return Err(invalid("兼容副本需要普通本机文件名"));
        }
        verify_portable(&self.theme)?;
        let json = serde_json::to_vec(&self.theme).map_err(io::Error::other)?;
        if json.len() > MAX_LAYOUT {
            return Err(invalid("主题配置超过 64 KiB"));
        }
        // V1 header and layout only. There is no asset root, read, or payload.
        private_output::publish_new(path, |file| {
            file.write_all(&MAGIC)?;
            file.write_all(&(json.len() as u32).to_le_bytes())?;
            file.write_all(&json)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        config::{Card, Config, FanRole, InstrumentShape, Metric, TextSum, random_id},
        icons::Icon,
    };
    use std::fs;

    #[test]
    fn v1_copy_lists_each_omission_and_exports_only_the_layout() {
        let root = std::env::temp_dir().join(random_id().unwrap());
        fs::create_dir(&root).unwrap();
        let mut cpu = Card::instrument(Metric::Cpu, InstrumentShape::Dial);
        cpu.locked = true;
        let instrument = cpu.instrument.as_mut().unwrap();
        instrument.center_icon = false;
        instrument.center_glyph = Some(Icon::Chip);
        let mut image = Card::metric(Metric::Image);
        let picture = image.image.as_mut().unwrap();
        picture.path = "does-not-exist.png".into();
        picture.tint = Some([32, 31, 30]);
        picture.rounded_clip = true;
        let mut fan = Card::metric(Metric::Fan);
        let instrument = fan.instrument.as_mut().unwrap();
        instrument.fan_id = Some("private-synthetic-fan".into());
        instrument.fan_role = Some(FanRole::Cpu);
        let cfg = Config {
            cards: vec![
                cpu,
                image.clone(),
                image,
                fan,
                Card {
                    text_tabular_digits: true,
                    text_tabular_units: true,
                    text_sum: Some(TextSum::CpuGpuPower),
                    text_template: "#{sum} / #{ext.synthetic}".into(),
                    ..Card::metric(Metric::Text)
                },
                Card {
                    disk_letter: Some('D'),
                    ..Card::metric(Metric::Disk)
                },
            ],
            ..Config::default()
        };
        let mut source = Preset::capture("Synthetic copy".into(), &cfg);
        let background = &mut source.visual.as_mut().unwrap().background;
        background.wallpaper_fit = WallpaperFit::Contain;
        background.path = "do-not-open-wallpaper.png".into();
        background.solid = Some([27, 38, 49]);
        let before = source.clone();
        let copy = CompatibleV1::new(source.clone());
        let omissions = copy.omissions();
        assert_eq!(omissions.len(), 12);
        for label in [
            "壁纸素材",
            "完整显示构图改为铺满裁剪",
            "自选中心图标",
            "图片素材及本机切换／跟随设置",
            "图片单色着色",
            "图片圆角裁切",
            "本机风扇绑定",
            "文字组合指标（原占位符可显示 --）",
            "纯数值等宽",
            "带单位数字等宽",
            "本机盘符绑定",
            "本机文字数据绑定",
        ] {
            assert_eq!(
                omissions.iter().filter(|&&item| item == label).count(),
                1,
                "{label}"
            );
        }
        let path = root.join("copy.vktheme");
        copy.export(&path).unwrap();
        assert_eq!(source, before);
        let bytes = fs::read(&path).unwrap();
        assert_eq!(&bytes[..8], b"VKTHEME1");
        let length = u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize;
        assert_eq!(bytes.len(), 12 + length);
        let body = std::str::from_utf8(&bytes[12..]).unwrap();
        for forbidden in [
            "does-not-exist",
            "do-not-open-wallpaper",
            "private-synthetic-fan",
            "wallpaper_fit",
            "center_glyph",
            "rounded_clip",
            "tint",
            "text_sum",
            "text_tabular_digits",
            "text_tabular_units",
            "disk_letter",
            "ext.synthetic",
        ] {
            assert!(!body.contains(forbidden), "{forbidden}");
        }
        let (exported, asset) = super::super::import(&path).unwrap().prepare(&root).unwrap();
        assert!(asset.is_none());
        assert_eq!(exported.cards.len(), before.cards.len());
        let normal_cpu = exported.cards[0].instrument.as_ref().unwrap();
        assert!(exported.cards[0].locked);
        assert!(
            !normal_cpu.center_icon,
            "visibility is not the new custom icon choice"
        );
        assert_eq!(exported.cards[4].text_template, "#{sum} / --");
        assert_eq!(
            exported.visual.unwrap().background.solid,
            Some([27, 38, 49])
        );
        let error = CompatibleV1::new(source).export(&path).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&path).unwrap(), bytes);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn already_compatible_layout_has_no_omissions() {
        let original = Preset::capture("Built-in".into(), &Config::default());
        let plan = CompatibleV1::new(original.clone());
        assert_eq!(plan.theme, original);
        assert!(plan.omissions().is_empty());
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn relative_v1_copy_respects_the_umask_without_making_a_subdirectory() {
        use std::os::unix::{fs::PermissionsExt, process::CommandExt};
        use std::process::Command;
        const FLAG: &str = "VK_TEST_COMPATIBLE_V1_CHILD";
        const TEST: &str = "theme_package::compatibility::tests::relative_v1_copy_respects_the_umask_without_making_a_subdirectory";
        if std::env::var_os(FLAG).is_some() {
            CompatibleV1::new(Preset::capture("Synthetic".into(), &Config::default()))
                .export(Path::new("relative.vktheme"))
                .unwrap();
            return;
        }
        let root = std::env::temp_dir().join(random_id().unwrap());
        fs::create_dir(&root).unwrap();
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", TEST])
            .current_dir(&root)
            .env(FLAG, "1");
        // SAFETY: this pre-exec hook sets only the child's umask via a syscall.
        unsafe {
            command.pre_exec(|| {
                rustix::process::umask(rustix::fs::Mode::from_raw_mode(0o777));
                Ok(())
            });
        }
        let output = command.output().unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
        let meta = fs::metadata(root.join("relative.vktheme")).unwrap();
        assert!(meta.len() > 12);
        assert_eq!(meta.permissions().mode() & 0o777, 0);
        fs::remove_dir_all(root).unwrap();
    }
}
