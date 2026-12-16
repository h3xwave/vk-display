//! One explicit, cancellable import. No path or permission survives the job.
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
};
use vk_core::{
    config::{Config, Metric},
    monitor::{Renderer, TextFont},
    text_font::{Choice, Status},
};

struct Pending {
    result: mpsc::Receiver<Option<TextFont>>,
    cancelled: Arc<AtomicBool>,
}

#[derive(Default)]
pub(crate) struct Import {
    generation: u64,
    pending: Option<Pending>,
    failed: bool,
}

impl Import {
    pub(crate) fn status(&self, renderer: &Renderer) -> Status {
        Status {
            generation: self.generation,
            custom: renderer.has_text_font(),
            loading: self.pending.is_some(),
            failed: self.failed,
        }
    }

    pub(crate) fn apply(
        &mut self,
        renderer: &mut Renderer,
        (instance, revision): (&str, u64),
        (expected, base): (&str, u64),
        generation: u64,
        choice: Option<Choice>,
    ) -> Result<bool, &'static str> {
        if expected != instance {
            return Err("后台已重启，请刷新后重试");
        }
        let Some(choice) = choice else {
            // Explicitly restoring the default in this run always wins,
            // even after a normal draft edit or while already at default.
            return Ok(self.clear(renderer));
        };
        if base != revision {
            return Err("后台配置已变更，请刷新后重新选择字体");
        }
        self.select(generation, choice, renderer.text_font_locale().to_owned())?;
        Ok(false)
    }

    fn select(
        &mut self,
        generation: u64,
        choice: Choice,
        locale: String,
    ) -> Result<(), &'static str> {
        self.start(generation, move |cancelled| {
            if cancelled.load(Ordering::Acquire) {
                None
            } else {
                TextFont::load(&choice, locale).ok()
            }
        })
    }

    fn start(
        &mut self,
        generation: u64,
        load: impl FnOnce(&AtomicBool) -> Option<TextFont> + Send + 'static,
    ) -> Result<(), &'static str> {
        if generation != self.generation {
            return Err("字体选择已过期，请刷新后重试");
        }
        if self.pending.is_some() {
            return Err("正在处理上一次字体选择，请稍候");
        }
        let (send, result) = mpsc::sync_channel(1);
        let cancelled = Arc::new(AtomicBool::new(false));
        let permit = Arc::clone(&cancelled);
        thread::Builder::new()
            .name("vk-text-font".into())
            .spawn(move || {
                let ready = load(&permit);
                if !permit.load(Ordering::Acquire) {
                    let _ = send.try_send(ready);
                }
            })
            .map_err(|_| "无法启动文字卡字体导入")?;
        self.pending = Some(Pending { result, cancelled });
        self.generation = self.generation.wrapping_add(1);
        self.failed = false;
        Ok(())
    }

    fn clear(&mut self, renderer: &mut Renderer) -> bool {
        self.generation = self.generation.wrapping_add(1);
        if let Some(pending) = &self.pending {
            // Keep the slot until its one worker finishes; repeated clears
            // cannot leave detached reads queued behind a newer choice.
            pending.cancelled.store(true, Ordering::Release);
        }
        self.failed = false;
        renderer.set_text_font(None)
    }

    pub(crate) fn poll(&mut self, renderer: &mut Renderer) -> bool {
        let Some(pending) = &self.pending else {
            return false;
        };
        let font = match pending.result.try_recv() {
            Ok(font) => font,
            Err(mpsc::TryRecvError::Disconnected) => None,
            Err(mpsc::TryRecvError::Empty) => return false,
        };
        let cancelled = pending.cancelled.load(Ordering::Acquire);
        self.pending = None;
        if cancelled {
            return false;
        }
        if let Some(font) = font {
            renderer.set_text_font(Some(font))
        } else {
            self.failed = true;
            false
        }
    }
}

impl Drop for Import {
    fn drop(&mut self) {
        if let Some(pending) = &self.pending {
            pending.cancelled.store(true, Ordering::Release);
        }
    }
}

pub(crate) fn visible_on(config: &Config) -> bool {
    config
        .cards
        .iter()
        .any(|card| card.visible && card.metric == Metric::Text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn finish(job: &mut Import, renderer: &mut Renderer) -> bool {
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut changed = false;
        while job.status(renderer).loading {
            changed |= job.poll(renderer);
            assert!(Instant::now() < deadline, "font job did not finish");
            thread::sleep(Duration::from_millis(2));
        }
        changed
    }

    #[test]
    fn one_pending_import_is_bounded_and_cancelled_completion_cannot_fail_default() {
        let mut renderer = Renderer::new();
        let mut job = Import::default();
        let (release, ready) = mpsc::sync_channel(1);
        job.start(0, move |_| {
            ready.recv_timeout(Duration::from_secs(3)).unwrap();
            None // a disappeared ordinary source
        })
        .unwrap();
        assert!(job.status(&renderer).loading);
        assert!(job.start(1, |_| None).is_err());
        assert!(!job.clear(&mut renderer));
        assert!(
            job.start(2, |_| None).is_err(),
            "clear does not detach another read slot"
        );
        release.send(()).unwrap();
        assert!(!finish(&mut job, &mut renderer));
        assert_eq!(
            job.status(&renderer),
            Status {
                generation: 2,
                ..Default::default()
            }
        );
        job.start(2, |_| None).unwrap();
        assert!(!finish(&mut job, &mut renderer));
        assert_eq!(
            job.status(&renderer),
            Status {
                generation: 3,
                failed: true,
                ..Default::default()
            }
        );
    }

    #[test]
    fn same_instance_restore_survives_edits_and_fences_a_queued_choice_even_at_default() {
        let mut renderer = Renderer::new();
        let mut job = Import::default();
        let old = job.status(&renderer).generation;
        let ordinary = Choice::new(r"D:\Public\Example.ttf".into()).unwrap();
        // Other Studio still has a pending request formed before this restore.
        assert_eq!(
            job.apply(&mut renderer, ("current", 8), ("current", 7), old, None),
            Ok(false)
        );
        let new = job.status(&renderer).generation;
        assert_ne!(old, new);
        assert!(
            job.apply(
                &mut renderer,
                ("current", 8),
                ("current", 8),
                old,
                Some(ordinary.clone())
            )
            .is_err()
        );
        assert!(
            job.apply(
                &mut renderer,
                ("current", 8),
                ("current", 7),
                new,
                Some(ordinary)
            )
            .is_err()
        );
        assert!(
            job.apply(&mut renderer, ("current", 8), ("previous", 7), new, None)
                .is_err()
        );
        assert_eq!(
            job.status(&renderer),
            Status {
                generation: new,
                ..Default::default()
            }
        );
    }

    #[cfg(windows)]
    #[test]
    fn real_ordinary_font_failure_keeps_previous_and_clear_discards_ready_old_face() {
        let dir = std::env::temp_dir().join(format!(
            "vk-font-daemon-{}",
            vk_core::config::random_id().unwrap()
        ));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("public-Hack.ttf");
        std::fs::write(&path, epaint_default_fonts::HACK_REGULAR).unwrap();
        let choice = Choice::new(path.to_str().unwrap().to_owned()).unwrap();
        let mut renderer = Renderer::new();
        let locale = renderer.text_font_locale().to_owned();
        let mut job = Import::default();
        job.select(0, choice.clone(), locale.clone()).unwrap();
        assert!(finish(&mut job, &mut renderer));
        assert!(job.status(&renderer).custom);
        // Hold a second verified ordinary face so its completion races the reset
        // deterministically, without depending on filesystem or thread timing.
        let old_face = TextFont::load(&choice, locale.clone()).unwrap();
        std::fs::remove_file(path).unwrap();
        job.select(1, choice, locale).unwrap();
        assert!(!finish(&mut job, &mut renderer));
        assert_eq!(
            job.status(&renderer),
            Status {
                generation: 2,
                custom: true,
                failed: true,
                loading: false
            }
        );
        let (release, blocked) = mpsc::sync_channel(1);
        job.start(2, move |_| {
            blocked.recv_timeout(Duration::from_secs(3)).unwrap();
            Some(old_face)
        })
        .unwrap();
        assert!(job.clear(&mut renderer));
        release.send(()).unwrap();
        assert!(!finish(&mut job, &mut renderer));
        assert_eq!(
            job.status(&renderer),
            Status {
                generation: 4,
                ..Default::default()
            }
        );
        std::fs::remove_dir(dir).unwrap();
    }
}
