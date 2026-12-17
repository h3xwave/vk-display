//! Runs in the existing daemon loop. It never changes the revision, file,
//! device settings, or sampling options of the working configuration.
use std::time::{Duration, Instant};
use vk_core::{config::Config, ipc::PageRotationStatus};

#[derive(Default)]
pub(crate) struct Rotation {
    order: Vec<usize>,
    next: usize,
    due: Option<Instant>,
    held: bool,
    shown: Option<(String, Config)>,
    app_source: bool,
    rules: Vec<(String, usize)>,
    foreground: Option<usize>,
}

impl Rotation {
    pub(crate) fn with_app_source(available: bool) -> Self {
        Self {
            app_source: available,
            ..Self::default()
        }
    }

    /// Rebuild only after startup or an accepted config change. Editing or
    /// choosing a manual layout returns to the working canvas for a full dwell.
    pub(crate) fn configure(&mut self, config: &Config) {
        let settings = &config.page_rotation;
        self.order.clear();
        if settings.enabled {
            self.order.extend(settings.indices(&config.presets));
        }
        self.rules.clear();
        if self.app_source && config.app_pages.enabled {
            self.rules.extend(
                config
                    .app_pages
                    .resolved(&config.presets)
                    .map(|(name, page)| (name.to_lowercase(), page)),
            );
        } else if !settings.enabled {
            self.held = false;
        }
        self.next = 0;
        self.due = None;
        self.shown = None;
        self.foreground = None;
    }

    pub(crate) fn configure_after_edit(
        &mut self,
        previous: &Config,
        next: &Config,
        manual_preset: bool,
    ) {
        let visual_changed = previous.cards != next.cards
            || previous.background != next.background
            || previous.theme_font != next.theme_font;
        if self.foreground.is_some() && next.app_pages.enabled && (visual_changed || manual_preset)
        {
            // A confirmed preset still wins if it happens to have the same
            // cards/background as the workbench, including direction-only changes.
            self.set_hold(true);
        }
        let retained = self.foreground.filter(|_| {
            !visual_changed
                && previous.app_pages == next.app_pages
                && previous.presets == next.presets
        });
        self.configure(next);
        if retained.is_some() {
            // The matched layout still owns output; apply unrelated device
            // settings immediately without flashing the working canvas.
            self.foreground = retained;
            self.show(next, retained);
        }
    }

    pub(crate) fn has_app_rules(&self) -> bool {
        !self.rules.is_empty()
    }

    pub(crate) fn observe_foreground(
        &mut self,
        config: &Config,
        stopped: bool,
        read_name: impl FnOnce() -> Option<String>,
    ) -> bool {
        if stopped || self.held || !self.has_app_rules() {
            return false;
        }
        let page = read_name().and_then(|name| {
            let name = name.to_lowercase();
            self.rules
                .iter()
                .find(|(rule, _)| *rule == name)
                .map(|(_, page)| *page)
        });
        if self.foreground == page {
            return false;
        }
        self.foreground = page;
        self.restart_wait();
        self.show(config, page)
    }

    pub(crate) fn restart_wait(&mut self) {
        self.due = None;
    }

    pub(crate) fn set_hold(&mut self, hold: bool) -> bool {
        if self.held == hold {
            return false;
        }
        self.held = hold;
        self.due = None;
        self.foreground = None;
        // Return to the working canvas. Resume starts with a full dwell.
        self.shown.take().is_some()
    }

    pub(crate) fn advance(&mut self, config: &Config, now: Instant, blocked: bool) -> bool {
        if blocked || self.held || self.foreground.is_some() || self.order.len() < 2 {
            self.due = None;
            return false;
        }
        let wait = Duration::from_secs(u64::from(config.page_rotation.interval_secs));
        if now < *self.due.get_or_insert_with(|| now + wait) {
            return false;
        }

        let page = self.order[self.next];
        self.next = (self.next + 1) % self.order.len();
        self.due = Some(now + wait); // never catch up missed frames
        self.show(config, Some(page))
    }

    fn show(&mut self, config: &Config, index: Option<usize>) -> bool {
        let Some(index) = index else {
            return self.shown.take().is_some();
        };
        let page = &config.presets[index];
        if self.page() == Some(page.name.as_str()) {
            return false;
        }
        let mut projection = config.clone();
        projection.cards.clone_from(&page.cards);
        if let Some(visual) = &page.visual {
            projection.background.clone_from(&visual.background);
            projection.theme_font = visual.theme_font;
        }
        self.shown = Some((page.name.clone(), projection));
        true
    }

    pub(crate) fn output<'a>(&'a self, working: &'a Config) -> &'a Config {
        self.shown.as_ref().map_or(working, |(_, config)| config)
    }

    pub(crate) fn page(&self) -> Option<&str> {
        self.shown.as_ref().map(|(name, _)| name.as_str())
    }

    pub(crate) fn status(&self) -> PageRotationStatus {
        PageRotationStatus {
            held: self.held,
            ready: self.order.len() >= 2,
            foreground_presented: false,
        }
    }

    pub(crate) fn presented_status(&self, page: Option<&str>) -> PageRotationStatus {
        PageRotationStatus {
            foreground_presented: self.foreground.is_some()
                && page.is_some()
                && page == self.page(),
            ..self.status()
        }
    }
}

#[cfg(test)]
mod tests;
