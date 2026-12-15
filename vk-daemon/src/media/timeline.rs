use vk_core::monitor::MusicProgress;

/// One GSMTC snapshot. All values are signed WinRT ticks (100 ns).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Report {
    pub start: i64,
    pub end: i64,
    pub position: i64,
    pub min_seek: i64,
    pub max_seek: i64,
    pub updated: i64,
}

impl Report {
    fn progress(self) -> Option<MusicProgress> {
        // Players can leave both seek limits unspecified. A partial/sliding
        // seek window isn't the duration of a song.
        let seek = (self.min_seek, self.max_seek);
        if self.start < 0
            || !(self.start..=self.end).contains(&self.position)
            || (seek != (0, 0) && seek != (self.start, self.end))
        {
            return None;
        }
        // Validate before converting or rounding; never clamp a live sentinel
        // or an out-of-range position into the start/end of the track.
        let duration_ms = u32::try_from((self.end - self.start) / 10_000).ok()?;
        (duration_ms != 0).then(|| MusicProgress {
            position_ms: ((self.position - self.start) / 10_000) as u32,
            duration_ms,
        })
    }
}

/// Owned by one media session and discarded when the session/epoch changes.
#[derive(Default)]
pub(super) struct Timeline {
    watermark: i64,
    candidate: Option<Report>,
}

impl Timeline {
    /// Lose the consecutive evidence, but keep the newest source timestamp.
    pub fn invalidate(&mut self) {
        self.candidate = None;
    }

    pub fn observe(
        &mut self,
        track_changed: bool,
        sample: Option<Report>,
    ) -> Option<MusicProgress> {
        if track_changed {
            self.invalidate();
        }
        let Some(now) = sample else {
            self.invalidate();
            return None;
        };
        // Even a malformed new report establishes a high-water mark. Exact
        // repeats count only while the preceding valid evidence is intact.
        let current = now.updated > self.watermark || self.candidate == Some(now);
        self.watermark = self.watermark.max(now.updated);
        let Some(progress) = now.progress().filter(|_| current) else {
            self.invalidate();
            return None;
        };
        // Confirm fixed boundaries on two polls. Position itself may move in
        // either direction (seeking), or stay unchanged indefinitely (pause).
        let prev = self.candidate.replace(now)?;
        (prev.start == now.start && prev.end == now.end).then_some(progress)
    }
}
