//! Local executable-name rules for saved, layout-only pages.
use crate::config::{Preset, is_template_char};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct AppPages {
    pub enabled: bool,
    pub rules: Vec<AppPageRule>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AppPageRule {
    pub executable: String,
    pub page: String,
}

impl AppPages {
    pub const MAX_RULES: usize = 16;

    pub(crate) fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub fn valid_executable(name: &str) -> bool {
        name == name.trim()
            && name.encode_utf16().count() <= 255
            && name.rsplit_once('.').is_some_and(|(stem, extension)| {
                !stem.trim().is_empty() && extension.eq_ignore_ascii_case("exe")
            })
            && name
                .chars()
                .all(|c| is_template_char(c) && !r#"\/:*?"<>|"#.contains(c))
    }

    pub fn contains_executable(&self, name: &str) -> bool {
        let name = name.to_lowercase();
        self.rules
            .iter()
            .any(|rule| rule.executable.to_lowercase() == name)
    }

    pub(crate) fn valid(&self) -> bool {
        self.rules.len() <= Self::MAX_RULES
            && self.rules.iter().enumerate().all(|(i, rule)| {
                Self::valid_executable(&rule.executable)
                    && !rule.page.trim().is_empty()
                    && rule.page.len() <= 80
                    && rule.page.chars().all(is_template_char)
                    && !self.rules[..i].iter().any(|prev| {
                        prev.executable.to_lowercase() == rule.executable.to_lowercase()
                    })
            })
    }

    /// Deleted pages are ignored until the user reassigns the rule.
    pub fn resolved<'a>(
        &'a self,
        presets: &'a [Preset],
    ) -> impl Iterator<Item = (&'a str, usize)> + 'a {
        self.rules.iter().filter_map(|rule| {
            let page = presets.iter().position(|p| p.name == rule.page)?;
            Some((rule.executable.as_str(), page))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    #[test]
    fn only_explicit_executable_basenames_and_unique_rules_are_accepted() {
        for valid in ["Code.exe", "会议.EXE", "My Editor.exe"] {
            assert!(AppPages::valid_executable(valid), "{valid}");
        }
        for invalid in [
            "Code",
            " Code.exe",
            "C:\\Program Files\\Code.exe",
            "folder/Code.exe",
            "*.exe",
            "Code .exe:stream",
            "Code.exe\n",
            ".exe",
        ] {
            assert!(!AppPages::valid_executable(invalid), "{invalid}");
        }
        let old = Config::default();
        let old_wire = old.to_toml().unwrap();
        assert!(!old_wire.contains("app_pages"));
        assert_eq!(toml::from_str::<Config>(&old_wire).unwrap(), old);
        let mut cfg = old.clone();
        cfg.app_pages = AppPages {
            enabled: true,
            rules: vec![AppPageRule {
                executable: "Code.exe".into(),
                page: cfg.presets[0].name.clone(),
            }],
        };
        assert!(cfg.app_pages.contains_executable("CODE.EXE"));
        assert!(!cfg.app_pages.contains_executable("CodeHelper.exe"));
        let save = cfg.to_toml().unwrap();
        assert_eq!(toml::from_str::<Config>(&save).unwrap(), cfg);
        let theme = Preset::capture("Only layout".into(), &cfg);
        assert!(
            serde_json::to_value(&theme)
                .unwrap()
                .get("app_pages")
                .is_none()
        );
        theme.apply(&mut cfg);
        assert_eq!(cfg.app_pages.resolved(&cfg.presets).count(), 1);
        cfg.app_pages.rules.push(AppPageRule {
            executable: "CODE.EXE".into(),
            page: cfg.presets[1].name.clone(),
        });
        assert!(cfg.validate().is_err());
        cfg.app_pages.rules.pop();
        cfg.presets.remove(0);
        assert!(cfg.validate().is_ok());
        assert_eq!(cfg.app_pages.resolved(&cfg.presets).count(), 0);
    }
}
