use std::time::{Duration, Instant};

pub const COOLDOWN: Duration = Duration::from_millis(2500);
pub const KEEPALIVE: Duration = Duration::from_millis(200);
#[derive(Debug, Default)]
pub struct ReconnectGate {
    until: Option<Instant>,
}
impl ReconnectGate {
    pub fn lost(&mut self, now: Instant) {
        self.until = Some(now + COOLDOWN);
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
