//! Studio-only video importer. Selecting and trusting the two local tools
//! is an explicit action for each import, not part of a theme or profile.
use super::egui;
use std::{
    io,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
};
use vk_core::config::Background;
use vk_core::video_wallpaper::{Prepared, prepare};

struct Pending {
    cancel: Arc<AtomicBool>,
    result: mpsc::Receiver<io::Result<Prepared>>,
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

#[derive(Default)]
pub(super) struct VideoImport {
    ffmpeg: String,
    trusted: bool,
    #[cfg(not(windows))]
    source: String,
    pending: Option<Pending>,
    ready: Option<Prepared>,
    profile: PathBuf,
    notice: Option<String>,
}

impl VideoImport {
    fn start(&mut self, ctx: egui::Context, source: PathBuf, profile: &Path) {
        if self.pending.is_some() || self.ready.is_some() || !self.trusted {
            return;
        }
        self.trusted = false;
        let tool = PathBuf::from(&self.ffmpeg);
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        let (send, result) = mpsc::sync_channel(1);
        let root = profile.parent().unwrap_or(Path::new(".")).to_owned();
        match thread::Builder::new()
            .name("vk-import-video".into())
            .spawn(move || {
                let outcome = prepare(&tool, &source, &root, &stop);
                let _ = send.send(outcome);
                ctx.request_repaint();
            }) {
            Ok(_) => {
                self.pending = Some(Pending { cancel, result });
                self.profile = profile.to_owned();
                self.notice = None;
            }
            Err(_) => self.notice = Some("无法启动视频导入任务。".into()),
        }
    }

    fn poll(&mut self, profile: &Path) {
        if self.profile != profile {
            self.ready = None;
            if let Some(pending) = &self.pending {
                pending.cancel.store(true, Ordering::Relaxed);
            }
        }
        let Some(pending) = &self.pending else {
            return;
        };
        let outcome = match pending.result.try_recv() {
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => Err(io::Error::other("视频导入任务中断")),
            Ok(outcome) => outcome,
        };
        if pending.cancel.load(Ordering::Relaxed) {
            self.notice = Some("已取消导入，原壁纸未改动。".into());
        } else {
            match outcome {
                Ok(clip) => self.ready = Some(clip),
                Err(e) => self.notice = Some(format!("未导入：{e}")),
            }
        }
        self.pending = None;
    }

    pub(super) fn show(&mut self, ui: &mut egui::Ui, background: &mut Background, profile: &Path) {
        self.poll(profile);
        if vk_core::video_wallpaper::is_clip(&background.path) {
            ui.small("动态壁纸 · 静音循环，按动效 FPS 取帧。视频缓存仅在本机使用，不随主题分享。");
        }
        egui::CollapsingHeader::new("导入 MP4 / WebM 动态壁纸")
            .id_salt("video_import")
            .show(ui, |ui| self.controls(ui, background, profile));
    }

    fn controls(&mut self, ui: &mut egui::Ui, background: &mut Background, profile: &Path) {
        ui.small("H.264 MP4 或 VP8/VP9 WebM；最长 30 秒，≤96 MiB、1080p、60 FPS。生成本地静音缓存，不覆盖原片。");
        if let Some(pending) = &self.pending {
            ui.horizontal_wrapped(|ui| {
                ui.spinner();
                ui.label("正在转换视频…");
                if ui.button("取消导入").clicked() {
                    pending.cancel.store(true, Ordering::Relaxed);
                }
            });
            return;
        }
        if let Some(clip) = &self.ready {
            ui.label(format!("已生成 {} 帧，15 FPS。", clip.frames()));
            ui.horizontal_wrapped(|ui| {
                if ui.button("使用此动态壁纸").clicked()
                    && let Some(clip) = self.ready.take()
                {
                    background.path = clip.keep();
                    background.crop = [0, 0, 10000, 10000];
                    self.notice = None;
                }
                if ui.button("放弃导入").clicked() {
                    self.ready = None;
                }
            });
            return;
        }
        ui.small("只在导入时调用 FFmpeg 7.1+。请自行准备可信的 ffmpeg 和同目录的 ffprobe；不会自动下载。");
        #[cfg(windows)]
        if ui.button("选择 ffmpeg.exe…").clicked()
            && let Some(path) = super::win::choose_ffmpeg()
        {
            self.ffmpeg = path;
            self.trusted = false;
            self.notice = None;
        }
        #[cfg(not(windows))]
        {
            ui.label("ffmpeg 绝对路径");
            if ui.text_edit_singleline(&mut self.ffmpeg).changed() {
                self.trusted = false;
            }
            ui.label("本地视频绝对路径");
            ui.text_edit_singleline(&mut self.source);
        }
        if !self.ffmpeg.is_empty() {
            ui.add(egui::Label::new(&self.ffmpeg).wrap());
            ui.checkbox(
                &mut self.trusted,
                "本次信任并允许运行所选 ffmpeg 及同目录的 ffprobe",
            );
            if ui
                .add_enabled(self.trusted, egui::Button::new("选择视频并导入…"))
                .clicked()
            {
                #[cfg(windows)]
                let path = super::win::choose_video();
                #[cfg(not(windows))]
                let path = Some(self.source.clone());
                if let Some(path) = path {
                    self.start(ui.ctx().clone(), path.into(), profile);
                }
            }
        }
        if let Some(notice) = &self.notice {
            ui.add(egui::Label::new(notice).wrap());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn import_needs_explicit_trust_and_never_autoreplaces_the_active_wallpaper() {
        let profile = Path::new("draft.toml");
        let ctx = egui::Context::default();
        let mut importer = VideoImport::default();
        importer.start(ctx.clone(), PathBuf::from("never.mp4"), profile);
        assert!(importer.pending.is_none());
        importer.trusted = true;
        importer.start(ctx.clone(), PathBuf::from("relative.webm"), profile);
        assert!(!importer.trusted);
        let mut b = Background {
            path: "unchanged.png".into(),
            ..Default::default()
        };
        let before = b.clone();
        let limit = Instant::now() + Duration::from_secs(120);
        while importer.pending.is_some() {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| importer.show(ui, &mut b, profile));
            });
            assert!(Instant::now() < limit);
            thread::sleep(Duration::from_millis(3));
        }
        assert!(importer.ready.is_none());
        assert!(importer.notice.as_deref().unwrap().contains("未导入"));
        assert_eq!(b, before);
    }

    #[test]
    fn changed_profile_or_closing_window_cancels_pending_imports() {
        let (send, result) = mpsc::sync_channel(1);
        let cancel = Arc::new(AtomicBool::new(false));
        let mut importer = VideoImport {
            profile: "A.toml".into(),
            pending: Some(Pending {
                cancel: cancel.clone(),
                result,
            }),
            ..Default::default()
        };
        importer.poll(Path::new("B.toml"));
        assert!(cancel.load(Ordering::Relaxed));
        send.send(Err(io::Error::other("late failure"))).unwrap();
        importer.poll(Path::new("B.toml"));
        assert!(importer.notice.as_deref().unwrap().contains("已取消"));
        let (_sender, result) = mpsc::sync_channel(1);
        cancel.store(false, Ordering::Relaxed);
        importer.pending = Some(Pending {
            cancel: cancel.clone(),
            result,
        });
        drop(importer);
        assert!(cancel.load(Ordering::Relaxed));
    }
}
