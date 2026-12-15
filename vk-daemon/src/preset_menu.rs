//! Each menu owns its snapshot until selection. No lock is held while Windows
//! displays the popup, and a stale ordinal is never applied to a different list.
use std::sync::{Arc, Mutex};
use vk_core::config::Preset;

#[derive(Default)]
pub struct PresetMenu(Mutex<Arc<[Preset]>>);

impl PresetMenu {
    pub fn publish(&self, presets: &[Preset]) {
        let mut current = self.0.lock().unwrap();
        if current.as_ref() != presets {
            *current = Arc::from(presets);
        }
    }

    pub fn snapshot(&self) -> Arc<[Preset]> {
        self.0.lock().unwrap().clone()
    }

    pub fn resolve<'a>(&self, shown: &'a Arc<[Preset]>, index: usize) -> Option<&'a Preset> {
        if !Arc::ptr_eq(shown, &self.0.lock().unwrap()) {
            return None;
        }
        shown.get(index)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vk_core::config::Config;

    #[test]
    fn latest_wins_before_open_and_stale_clicks_never_switch_layouts() {
        let menu = PresetMenu::default();
        let mut items = Config::default().presets;
        menu.publish(&items);
        items.remove(0);
        menu.publish(&items);
        let visible = menu.snapshot();
        assert_eq!(visible.as_ref(), items);
        menu.publish(&items);
        assert_eq!(menu.resolve(&visible, 0), Some(&items[0]));
        items.swap(0, 1);
        menu.publish(&items);
        assert!(menu.resolve(&visible, 0).is_none());
        let open = menu.snapshot();
        items[0].name = "renamed".into();
        menu.publish(&items);
        assert!(menu.resolve(&open, 0).is_none());
        let open = menu.snapshot();
        items[0].cards[0].accent[0] ^= 1;
        menu.publish(&items);
        assert!(menu.resolve(&open, 0).is_none());
        let open = menu.snapshot();
        items.clear();
        menu.publish(&items);
        assert!(menu.resolve(&open, 0).is_none());
        assert!(menu.snapshot().is_empty());
    }
}
