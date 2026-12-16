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
}

impl Rotation {
    /// Rebuild only after startup or an accepted config change. Editing or
    /// choosing a manual layout returns to the working canvas for a full dwell.
    pub(crate) fn configure(&mut self, config: &Config) {
        let settings = &config.page_rotation;
        self.order.clear();
        if settings.enabled {
            self.order.extend(settings.indices(&config.presets));
        } else {
            self.held = false;
        }
        self.next = 0;
        self.due = None;
        self.shown = None;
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
        // Return to the working canvas. Resume starts with a full dwell.
        self.shown.take().is_some()
    }

    pub(crate) fn advance(&mut self, config: &Config, now: Instant, blocked: bool) -> bool {
        if blocked || self.held || self.order.len() < 2 {
            self.due = None;
            return false;
        }
        let wait = Duration::from_secs(u64::from(config.page_rotation.interval_secs));
        if now < *self.due.get_or_insert_with(|| now + wait) {
            return false;
        }

        let page = &config.presets[self.order[self.next]];
        self.next = (self.next + 1) % self.order.len();
        self.due = Some(now + wait); // never catch up missed frames
        let mut projection = config.clone();
        projection.cards.clone_from(&page.cards);
        if let Some(visual) = &page.visual {
            projection.background.clone_from(&visual.background);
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
        }
    }
}

#[cfg(test)]
mod tests;
