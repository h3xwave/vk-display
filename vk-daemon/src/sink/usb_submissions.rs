//! Host-side normal bulk completions, not device display feedback.
use std::time::Instant;

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct UsbSubmissions {
    generation: u64,
    completed: u64,
    connected: bool,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Endpoint {
    generation: u64,
    completed: u64,
}

impl UsbSubmissions {
    #[cfg(any(windows, test))]
    pub(crate) fn connect(&mut self) -> u64 {
        self.generation += 1;
        self.connected = true;
        self.generation
    }

    pub(crate) fn disconnect(&mut self) {
        self.connected = false;
    }

    #[cfg(any(windows, test))]
    pub(crate) fn record_completion(&mut self, frame_generation: Option<u64>) {
        if self.connected && frame_generation == Some(self.generation) {
            self.completed += 1;
        }
    }

    pub(crate) fn endpoint(&self) -> Option<Endpoint> {
        self.connected.then_some(Endpoint {
            generation: self.generation,
            completed: self.completed,
        })
    }
}

/// Reuse consecutive health observations. The recorded result is only valid
/// while that same connection is still the most recent worker observation.
#[derive(Default)]
pub(crate) struct UsbSubmissionRate {
    previous: Option<(Endpoint, Instant)>,
    measured: Option<(u64, f32)>,
}

impl UsbSubmissionRate {
    pub(crate) fn observe(&mut self, current: Option<(Endpoint, Instant)>) {
        let previous = std::mem::replace(&mut self.previous, current);
        self.measured = previous.zip(current).and_then(|((a, start), (b, end))| {
            let elapsed = end.checked_duration_since(start)?;
            if a.generation != b.generation || elapsed.is_zero() {
                return None;
            }
            let delta = b.completed.checked_sub(a.completed)?;
            Some((b.generation, delta as f32 / elapsed.as_secs_f32()))
        });
    }

    pub(crate) fn for_endpoint(&self, current: Option<Endpoint>) -> Option<f32> {
        let (generation, fps) = self.measured?;
        (current?.generation == generation).then_some(fps)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sink::{Reqs, Sink};
    use std::time::Duration;
    use vk_core::RGBA_BYTES;

    #[test]
    fn new_host_frames_are_not_black_cached_failed_queued_or_simulated() {
        let plain = Reqs::default();
        let mut meter = UsbSubmissions::default();
        assert!(meter.endpoint().is_none());
        let generation = meter.connect();
        let mut rate = UsbSubmissionRate::default();
        let start = Instant::now();
        rate.observe(meter.endpoint().map(|point| (point, start)));
        assert_eq!(rate.for_endpoint(meter.endpoint()), None);

        for (request, source, complete) in [
            (
                Reqs {
                    pause: true,
                    ..Reqs::default()
                },
                Some(generation),
                true,
            ),
            (
                Reqs {
                    black: true,
                    ..Reqs::default()
                },
                Some(generation),
                true,
            ),
            (
                Reqs {
                    automatic_blank: true,
                    ..Reqs::default()
                },
                Some(generation),
                true,
            ),
            (Reqs::default(), None, true), // cache or mask-release replacement
            (Reqs::default(), Some(generation), false), // queue/short transfer or error
        ] {
            meter.record_completion(request.ordinary_usb_generation(source, complete));
        }
        rate.observe(
            meter
                .endpoint()
                .map(|point| (point, start + Duration::from_secs(1))),
        );
        assert_eq!(rate.for_endpoint(meter.endpoint()), Some(0.));

        meter.record_completion(plain.ordinary_usb_generation(Some(generation), true));
        rate.observe(
            meter
                .endpoint()
                .map(|point| (point, start + Duration::from_millis(2250))),
        );
        assert_eq!(rate.for_endpoint(meter.endpoint()), Some(0.8));

        let mock = Sink::new(false).unwrap();
        let pixels = vec![0; RGBA_BYTES];
        mock.latest(1, &pixels, false, true);
        mock.latest(2, &pixels, true, true);
        let health = mock.health.lock().unwrap();
        assert_eq!(health.count, 2); // legacy simulation accounting is unchanged
        assert!(health.usb_submissions.endpoint().is_none());
    }

    #[test]
    fn uneven_health_samples_use_consecutive_endpoint_times() {
        let mut submissions = UsbSubmissions::default();
        let mut rate = UsbSubmissionRate::default();
        let generation = submissions.connect();
        let start = Instant::now();
        rate.observe(
            submissions
                .endpoint()
                .map(|point| (point, start + Duration::from_millis(180))),
        );

        submissions.record_completion(Some(generation));
        submissions.record_completion(Some(generation));
        // The count observation lands at 1430ms, not a nominal 1000ms tick.
        rate.observe(
            submissions
                .endpoint()
                .map(|point| (point, start + Duration::from_millis(1430))),
        );
        assert_eq!(rate.for_endpoint(submissions.endpoint()), Some(1.6));

        submissions.record_completion(Some(generation));
        rate.observe(
            submissions
                .endpoint()
                .map(|point| (point, start + Duration::from_millis(2230))),
        );
        assert_eq!(rate.for_endpoint(submissions.endpoint()), Some(1.25));
        rate.observe(
            submissions
                .endpoint()
                .map(|point| (point, start + Duration::from_millis(3300))),
        );
        assert_eq!(rate.for_endpoint(submissions.endpoint()), Some(0.));
    }

    #[test]
    fn reconnect_rejects_old_pending_mail_and_invalidates_the_previous_window() {
        let mut sink = Sink::new(false).unwrap();
        sink.hard = true; // Only inspect the mailbox; no Windows worker/device.
        let pixels = vec![0; RGBA_BYTES];
        let old = sink.health.lock().unwrap().usb_submissions.connect();
        sink.mail.lock().unwrap().usb_generation = Some(old);
        let mut rate = UsbSubmissionRate::default();
        let start = Instant::now();
        let current = || sink.health.lock().unwrap().usb_submissions.endpoint();
        rate.observe(current().map(|point| (point, start + Duration::from_secs(0))));
        // The frame is still queued when the connection is replaced.
        sink.latest(2, &pixels, false, true);
        rate.observe(current().map(|point| (point, start + Duration::from_secs(1))));
        assert_eq!(rate.for_endpoint(current()), Some(0.));
        sink.health.lock().unwrap().usb_submissions.disconnect();
        assert_eq!(rate.for_endpoint(current()), None);
        let new = sink.health.lock().unwrap().usb_submissions.connect();
        sink.mail.lock().unwrap().usb_generation = Some(new);
        assert_ne!(old, new);
        assert_eq!(rate.for_endpoint(current()), None);

        let pending = sink.mail.lock().unwrap().next.take().unwrap();
        assert_eq!((pending.0, pending.2), (2, Some(old)));
        // Even a successful send of the old pending picture is not a new submission.
        sink.health
            .lock()
            .unwrap()
            .usb_submissions
            .record_completion(pending.2);
        rate.observe(current().map(|point| (point, start + Duration::from_secs(2))));
        assert_eq!(rate.for_endpoint(current()), None);
        rate.observe(current().map(|point| (point, start + Duration::from_secs(3))));
        assert_eq!(rate.for_endpoint(current()), Some(0.));

        sink.latest(3, &pixels, false, true);
        sink.latest(3, &pixels, false, false); // restored cached output, not a fresh render
        assert_eq!(sink.mail.lock().unwrap().next.take().unwrap().2, None);
        sink.latest(4, &pixels, false, true);
        let pending = sink.mail.lock().unwrap().next.take().unwrap();
        assert_eq!((pending.0, pending.2), (4, Some(new)));
        sink.health
            .lock()
            .unwrap()
            .usb_submissions
            .record_completion(pending.2);
        rate.observe(current().map(|point| (point, start + Duration::from_secs(4))));
        assert_eq!(rate.for_endpoint(current()), Some(1.));
        rate.observe(None);
        assert_eq!(rate.for_endpoint(current()), None);
    }
}
