use std::time::{Duration, Instant};

pub const COOLDOWN: Duration = Duration::from_millis(2500);
pub const KEEPALIVE: Duration = Duration::from_millis(200);
#[derive(Debug, Default)]
pub struct ReconnectGate {
    until: Option<Instant>,
}
impl ReconnectGate {
    /// Drop any remaining handle before starting the full cooldown. Open failures
    /// also get a fresh deadline even though they leave no panel in the slot.
    pub fn release<T>(&mut self, panel: &mut Option<T>) -> Instant {
        self.release_with(panel, Instant::now)
    }
    fn release_with<T>(
        &mut self,
        panel: &mut Option<T>,
        clock: impl FnOnce() -> Instant,
    ) -> Instant {
        *panel = None;
        self.lost(clock())
    }
    pub fn lost(&mut self, now: Instant) -> Instant {
        let deadline = now + COOLDOWN;
        self.until = Some(deadline);
        deadline
    }
    pub fn remaining(&self, now: Instant) -> Duration {
        self.until
            .map_or(Duration::ZERO, |t| t.saturating_duration_since(now))
    }
    pub fn allow(&self, now: Instant, official_running: bool) -> bool {
        !official_running && self.remaining(now).is_zero()
    }
}
pub fn is_official_process(name: &str) -> bool {
    name.eq_ignore_ascii_case("mythcool.exe") || name.eq_ignore_ascii_case("myth.cool.exe")
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cooldown_starts_after_slow_failure_and_handle_release() {
        use std::cell::Cell;
        struct Handle<'a>(&'a Cell<Instant>);
        impl Drop for Handle<'_> {
            fn drop(&mut self) {
                self.0.set(self.0.get() + Duration::from_millis(37));
            }
        }
        let start = Instant::now();
        for delay in [0, 1800, 3200] {
            for connected in [false, true] {
                let now = Cell::new(start + Duration::from_millis(delay));
                let mut panel = connected.then(|| Handle(&now));
                let mut gate = ReconnectGate::default();
                let deadline = gate.release_with(&mut panel, || now.get());
                assert!(panel.is_none());
                assert_eq!(deadline, now.get() + COOLDOWN);
                assert!(!gate.allow(now.get() + Duration::from_millis(2499), false));
                assert!(!gate.allow(deadline, true));
                assert!(gate.allow(deadline, false));
            }
        }
    }

    #[test]
    fn protects_reconnect_and_conflict() {
        let t = Instant::now();
        let mut g = ReconnectGate::default();
        assert!(g.allow(t, false));
        assert!(!g.allow(t, true));
        g.lost(t);
        assert!(!g.allow(t + Duration::from_millis(2499), false));
        assert!(g.allow(t + COOLDOWN, false));
        assert!(!g.allow(t + COOLDOWN, true));
        assert!(is_official_process("MythCool.exe"));
        assert!(is_official_process("MYTH.COOL.EXE"));
        assert!(!is_official_process("notMythCool.exe"));
    }
}
