//! The rehearsed layouts are owned by this modal, not by the real output.
use super::{Config, Direction, details::Details};

#[derive(Default)]
pub(super) struct Pages {
    working: Details,
    saved: Vec<(String, Details)>,
    current: usize,
}

impl Pages {
    pub(super) fn from_config(config: &Config) -> Self {
        // The board draws card outlines only; no theme assets, device settings
        // or actual preview buffers are loaded when a page is rehearsed.
        let mut layout = Config::default();
        let saved = config
            .presets
            .iter()
            .map(|page| {
                layout.cards.clone_from(&page.cards);
                (page.name.clone(), Details::from_config(&layout))
            })
            .collect();
        Self {
            working: Details::from_config(config),
            saved,
            current: 0,
        }
    }

    pub(super) fn details(&self) -> &Details {
        match self.current {
            0 => &self.working,
            i => &self.saved[i - 1].1,
        }
    }

    pub(super) fn details_mut(&mut self) -> &mut Details {
        match self.current {
            0 => &mut self.working,
            i => &mut self.saved[i - 1].1,
        }
    }

    pub(super) fn swipe(&mut self, direction: Direction, flipped: bool) {
        // The recognizer reports unrotated canvas coordinates. Page order
        // follows the finger on the physical surface, in either orientation.
        let next = match (direction, flipped) {
            (Direction::Left, false) | (Direction::Right, true)
                if self.current < self.saved.len() =>
            {
                self.current + 1
            }
            (Direction::Right, false) | (Direction::Left, true) if self.current > 0 => {
                self.current - 1
            }
            _ => return,
        };
        self.select(next);
    }

    pub(super) fn select(&mut self, next: usize) {
        if next <= self.saved.len() && next != self.current {
            self.details_mut().clear();
            self.current = next;
        }
    }

    pub(super) fn has_saved(&self) -> bool {
        !self.saved.is_empty()
    }

    pub(super) fn choices(&self) -> impl Iterator<Item = (usize, &str, bool)> {
        (0..=self.saved.len()).map(|i| (i, self.name(i), i == self.current))
    }

    fn name(&self, index: usize) -> &str {
        match index {
            0 => "工作画布",
            i => self.saved[i - 1].0.as_str(),
        }
    }

    pub(super) fn label(&self) -> String {
        let name = self.name(self.current);
        format!(
            "离线预演页 {}/{} · {name}",
            self.current + 1,
            self.saved.len() + 1
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_saved_pages_keep_the_working_board() {
        let config = Config {
            presets: Vec::new(),
            ..Config::default()
        };
        let mut pages = Pages::from_config(&config);
        for flipped in [false, true] {
            for direction in [Direction::Left, Direction::Right] {
                pages.swipe(direction, flipped);
                assert_eq!(pages.label(), "离线预演页 1/1 · 工作画布");
            }
        }
    }
}
