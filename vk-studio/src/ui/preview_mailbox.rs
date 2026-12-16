use eframe::egui::ColorImage;
use std::sync::Mutex;
use vk_core::{HEIGHT, RGBA_BYTES, WIDTH};

/// A preview belongs to one daemon stream and one canvas/output view.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct PreviewTarget {
    pub(super) stream: u64,
    pub(super) output: bool,
}

#[derive(Default)]
struct Slot {
    target: Option<PreviewTarget>,
    page: Option<String>,
    pixels: Vec<u8>,
}

/// Best-effort latest image, separate from the reliable control/status channel.
pub(super) struct PreviewImage {
    pub(super) image: ColorImage,
    pub(super) page: Option<String>,
}

#[derive(Default)]
pub(super) struct PreviewMailbox(Mutex<Slot>);

impl PreviewMailbox {
    /// Swap the reader's scratch buffer into the slot without allocating or copying.
    /// If the UI is converting a frame, the producer can immediately continue.
    pub(super) fn offer_frame(
        &self,
        target: PreviewTarget,
        page: Option<String>,
        scratch: &mut Vec<u8>,
    ) -> bool {
        debug_assert_eq!(scratch.len(), RGBA_BYTES);
        let Ok(mut slot) = self.0.try_lock() else {
            return false;
        };
        std::mem::swap(&mut slot.pixels, scratch);
        slot.target = Some(target);
        slot.page = page;
        true
    }

    /// A frame may arrive ahead of the UI processing the corresponding status.
    /// Leave it in the slot until its destination is current or a newer frame replaces it.
    pub(super) fn take_frame(&self, target: PreviewTarget) -> Option<PreviewImage> {
        let mut slot = self.0.lock().ok()?;
        if slot.target != Some(target) {
            return None;
        }
        slot.target = None;
        Some(PreviewImage {
            image: ColorImage::from_rgba_unmultiplied([WIDTH, HEIGHT], &slot.pixels),
            page: slot.page.take(),
        })
    }

    #[cfg(test)]
    pub(super) fn offer(&self, target: PreviewTarget, scratch: &mut Vec<u8>) -> bool {
        self.offer_frame(target, None, scratch)
    }

    #[cfg(test)]
    pub(super) fn take_image(&self, target: PreviewTarget) -> Option<ColorImage> {
        self.take_frame(target).map(|frame| frame.image)
    }

    /// Drop the extra raw buffer when the preview is no longer requested.
    pub(super) fn discard(&self) {
        if let Ok(mut slot) = self.0.try_lock() {
            *slot = Slot::default();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{hint::black_box, sync::mpsc, time::Instant};
    use vk_core::{
        config::random_id,
        ipc::{FrameReader, FrameWriter},
        preview::test_chart,
    };

    const CANVAS: PreviewTarget = PreviewTarget {
        stream: 1,
        output: false,
    };

    #[test]
    fn newest_full_image_survives_backpressure_without_stealing_wrong_view() {
        let inbox = PreviewMailbox::default();
        let mut scratch = vec![7; RGBA_BYTES];
        let first_buffer = scratch.as_ptr();
        assert!(inbox.offer(CANVAS, &mut scratch));
        assert!(scratch.is_empty());

        scratch.resize(RGBA_BYTES, 0);
        test_chart(&mut scratch).unwrap();
        let next_buffer = scratch.as_ptr();
        assert_ne!(first_buffer, next_buffer);
        let expected = ColorImage::from_rgba_unmultiplied([WIDTH, HEIGHT], &scratch);
        assert!(inbox.offer(CANVAS, &mut scratch));
        assert_eq!(scratch.as_ptr(), first_buffer);

        assert!(
            inbox
                .take_image(PreviewTarget {
                    stream: 0,
                    ..CANVAS
                })
                .is_none()
        );
        assert!(
            inbox
                .take_image(PreviewTarget {
                    output: true,
                    ..CANVAS
                })
                .is_none()
        );
        let result = inbox.take_image(CANVAS).unwrap();
        assert_eq!(result.size, expected.size);
        assert_eq!(result.pixels, expected.pixels);
        assert!(inbox.take_image(CANVAS).is_none());

        assert!(inbox.offer(CANVAS, &mut scratch));
        assert_eq!(scratch.as_ptr(), next_buffer);
        inbox.discard();
        assert!(inbox.take_image(CANVAS).is_none());
        assert_eq!(inbox.0.lock().unwrap().pixels.capacity(), 0);
    }

    #[test]
    fn producer_can_skip_contention_without_replacing_the_pending_image() {
        let inbox = PreviewMailbox::default();
        let mut first = vec![255; RGBA_BYTES];
        assert!(inbox.offer(CANVAS, &mut first));
        let guard = inbox.0.lock().unwrap();
        let mut next = vec![0; RGBA_BYTES];
        std::thread::scope(|s| {
            assert!(!s.spawn(|| inbox.offer(CANVAS, &mut next)).join().unwrap());
        });
        drop(guard);
        assert_eq!(
            inbox.take_image(CANVAS).unwrap().pixels[0],
            eframe::egui::Color32::WHITE
        );
        assert!(inbox.offer(CANVAS, &mut next));
        assert_eq!(
            inbox.take_image(CANVAS).unwrap().pixels[0],
            eframe::egui::Color32::TRANSPARENT
        );
    }

    /// Compares the prior single-slot channel with the current mailbox. This is
    /// a same-thread release microbenchmark of two mapped-buffer readers and
    /// image handoffs, not a Studio window, daemon IPC, or device measurement.
    #[test]
    #[ignore = "offline release build performance measurement"]
    fn preview_handoff_benchmark() {
        const WARMUP: usize = 16;
        const SAMPLES: usize = 100;
        let dir = std::env::temp_dir();
        let id = random_id().unwrap();
        let mut writer = FrameWriter::create(&dir, &id).unwrap();
        let reader = FrameReader::open(&dir, &id).unwrap();
        let mut fixture = vec![0; RGBA_BYTES];
        test_chart(&mut fixture).unwrap();

        let run = |swapped: bool, round: usize, file: &mut FrameWriter, fixture: &mut [u8]| {
            let (legacy_tx, legacy_rx) = mpsc::sync_channel(1);
            let mailbox = PreviewMailbox::default();
            let mut sequence = 0;
            let mut scratch = vec![0; RGBA_BYTES];
            let mut handoff = Vec::with_capacity(SAMPLES);
            let mut mapped = Vec::with_capacity(SAMPLES);
            for i in 0..SAMPLES + WARMUP {
                // Change a visible, opaque pixel; the final comparison still
                // checks the whole asymmetric fixture, not just this marker.
                fixture[0] = i as u8;
                file.publish(fixture).unwrap();
                let start = Instant::now();
                scratch.resize(RGBA_BYTES, 0);
                sequence = reader.read(sequence, &mut scratch).unwrap().unwrap();
                let before_send = Instant::now();
                if swapped {
                    assert!(mailbox.offer(CANVAS, &mut scratch));
                } else {
                    legacy_tx
                        .try_send(scratch.clone().into_boxed_slice())
                        .unwrap();
                }
                let sent = Instant::now();
                let image = if swapped {
                    mailbox.take_image(CANVAS).unwrap()
                } else {
                    let pixels = legacy_rx.try_recv().unwrap();
                    ColorImage::from_rgba_unmultiplied([WIDTH, HEIGHT], &pixels)
                };
                black_box(&image);
                if i >= WARMUP {
                    handoff.push((sent - before_send).as_nanos());
                    mapped.push((sent - start).as_nanos());
                }
                if i == SAMPLES + WARMUP - 1 {
                    assert_eq!(
                        image.pixels,
                        ColorImage::from_rgba_unmultiplied([WIDTH, HEIGHT], fixture).pixels
                    );
                }
            }
            handoff.sort_unstable();
            mapped.sort_unstable();
            let summary = |xs: &[u128]| (xs[49], xs[94]);
            println!(
                "round={round} mode={} n={SAMPLES} offer_ns(p50,p95)={:?} read_offer_ns(p50,p95)={:?}",
                if swapped { "mailbox" } else { "legacy" },
                summary(&handoff),
                summary(&mapped)
            );
        };
        for round in 1..=3 {
            // Alternate order to keep warm-cache or scheduler effects from all
            // favoring one arm.
            for swapped in [round % 2 == 0, round % 2 == 1] {
                run(swapped, round, &mut writer, &mut fixture);
            }
        }
    }
}
