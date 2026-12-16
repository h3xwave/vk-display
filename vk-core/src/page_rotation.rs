//! Opt-in order and dwell time for previously saved layouts.
use crate::config::{Preset, is_template_char};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct PageRotation {
    pub enabled: bool,
    pub interval_secs: u16,
    pub pages: Vec<String>,
}

impl Default for PageRotation {
    fn default() -> Self {
        Self {
            enabled: false,
            interval_secs: 30,
            pages: Vec::new(),
        }
    }
}

impl PageRotation {
    pub const MIN_INTERVAL_SECS: u16 = 5;
    pub const MAX_INTERVAL_SECS: u16 = 3600;
    pub const MAX_PAGES: usize = 12;

    pub(crate) fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub(crate) fn valid(&self) -> bool {
        (Self::MIN_INTERVAL_SECS..=Self::MAX_INTERVAL_SECS).contains(&self.interval_secs)
            && self.pages.len() <= Self::MAX_PAGES
            && self.pages.iter().enumerate().all(|(i, name)| {
                !name.trim().is_empty()
                    && name.len() <= 80
                    && name.chars().all(is_template_char)
                    && !self.pages[..i].contains(name)
            })
    }

    /// A deleted preset is skipped, never silently replaced by a different page.
    /// Returning fewer than two matches leaves the daemon idle.
    pub fn indices<'a>(&'a self, presets: &'a [Preset]) -> impl Iterator<Item = usize> + 'a {
        self.pages
            .iter()
            .filter_map(|name| presets.iter().position(|p| p.name == *name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    #[test]
    fn page_rotation_old_config_and_theme_format_do_not_gain_active_scene_state() {
        let config = Config::default();
        let old = config.to_toml().unwrap();
        assert!(!old.contains("page_rotation"));
        assert_eq!(toml::from_str::<Config>(&old).unwrap(), config);

        let mut configured = config.clone();
        configured.page_rotation.enabled = true;
        configured.page_rotation.pages = vec![
            config.presets[1].name.clone(),
            config.presets[0].name.clone(),
        ];
        let saved = configured.to_toml().unwrap();
        assert_eq!(toml::from_str::<Config>(&saved).unwrap(), configured);
        let saved_plan = configured.page_rotation.clone();
        let theme = Preset::capture("Visual only".into(), &configured);
        assert!(
            serde_json::to_value(&theme)
                .unwrap()
                .get("page_rotation")
                .is_none()
        );
        theme.apply(&mut configured);
        assert_eq!(configured.page_rotation, saved_plan);

        configured
            .page_rotation
            .pages
            .push(config.presets[0].name.clone());
        assert!(configured.validate().is_err());
        configured.page_rotation.pages.pop();
        configured.page_rotation.interval_secs = PageRotation::MIN_INTERVAL_SECS - 1;
        assert!(configured.validate().is_err());
    }
}
