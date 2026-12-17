//! One runtime banner for the live surface. Never queued or persisted.
use std::time::Instant;
use vk_core::{
    live_banner::{BannerText, DISPLAY_TIME},
    monitor::Renderer,
};

#[derive(Default)]
pub(crate) struct LiveBanner {
    until: Option<Instant>,
    origin: Origin,
}

#[derive(Default, PartialEq, Eq)]
enum Origin {
    #[default]
    Manual,
    Volume,
    Route,
}

pub(crate) fn authorized_text(
    requested: (&str, u64),
    current: (&str, u64),
    blocked: bool,
    text: String,
) -> Result<BannerText, &'static str> {
    if requested != current {
        return Err("后台或配置已变更，请重新确认提示");
    }
    if blocked {
        return Err("暂停、清黑或锁屏遮罩下不显示提示");
    }
    BannerText::new(text).ok_or("提示必须为 1–64 字的单行文本")
}

impl LiveBanner {
    pub(crate) fn show(&mut self, renderer: &mut Renderer, text: BannerText, now: Instant) -> bool {
        self.origin = Origin::Manual;
        self.paint(renderer, text, now)
    }

    pub(crate) fn show_volume(
        &mut self,
        renderer: &mut Renderer,
        text: BannerText,
        now: Instant,
    ) -> bool {
        if self.origin != Origin::Volume && self.until.is_some_and(|end| now < end) {
            return false;
        }
        self.origin = Origin::Volume;
        self.paint(renderer, text, now)
    }

    pub(crate) fn show_route(&mut self, renderer: &mut Renderer, now: Instant) -> bool {
        if self.origin == Origin::Manual && self.until.is_some_and(|end| now < end) {
            return false;
        }
        self.origin = Origin::Route;
        self.paint(
            renderer,
            BannerText::new("默认播放输出已切换".into()).expect("fixed route text"),
            now,
        )
    }

    fn paint(&mut self, renderer: &mut Renderer, text: BannerText, now: Instant) -> bool {
        self.until = Some(now + DISPLAY_TIME);
        renderer.set_live_banner(Some(text))
    }

    pub(crate) fn dismiss_volume(&mut self, renderer: &mut Renderer) -> bool {
        self.origin == Origin::Volume && self.dismiss(renderer)
    }

    pub(crate) fn dismiss_route(&mut self, renderer: &mut Renderer) -> bool {
        self.origin == Origin::Route && self.dismiss(renderer)
    }

    pub(crate) fn dismiss_system_audio(&mut self, renderer: &mut Renderer) -> bool {
        self.origin != Origin::Manual && self.dismiss(renderer)
    }

    pub(crate) fn dismiss(&mut self, renderer: &mut Renderer) -> bool {
        self.origin = Origin::Manual;
        self.until.take().is_some() && renderer.set_live_banner(None)
    }

    pub(crate) fn maintain(
        &mut self,
        renderer: &mut Renderer,
        now: Instant,
        blocked: bool,
    ) -> bool {
        (blocked || self.until.is_some_and(|until| now >= until)) && self.dismiss(renderer)
    }
}

#[cfg(test)]
mod tests;
