use vk_core::monitor::{ThermalChannel, ThermalOrigin};

/// Remembers each selected channel separately, retaining known identities across missing samples.
#[derive(Debug, Default)]
pub(crate) struct ThermalHistory {
    last: Option<ThermalOrigin>,
}

impl ThermalHistory {
    pub(crate) fn update(&mut self, next: &ThermalOrigin) -> [bool; 2] {
        let Some(last) = &mut self.last else {
            self.last = Some(next.clone());
            return [true, true];
        };
        if last.provider != next.provider || last.device != next.device {
            last.clone_from(next);
            return [true, true];
        }
        fn changed(last: &mut Option<ThermalChannel>, next: &Option<ThermalChannel>) -> bool {
            if let Some(next) = next
                && last.as_ref() != Some(next)
            {
                *last = Some(next.clone());
                return true;
            }
            false
        }
        [
            changed(&mut last.temperature, &next.temperature),
            changed(&mut last.power, &next.power),
        ]
    }
}
