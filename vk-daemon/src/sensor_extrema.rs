use crate::thermal_history::ThermalHistory;
use vk_core::{
    calibration::{self, Channel},
    config::Sensors,
    monitor::{Reading, SensorBound, SensorExtrema, ThermalOrigin},
};

#[derive(Debug, Default)]
struct GroupExtrema {
    history: ThermalHistory,
    temperature: Option<SensorBound>,
    power: Option<SensorBound>,
}

impl GroupExtrema {
    fn observe(
        &mut self,
        origin: Option<&ThermalOrigin>,
        temperature: Option<i16>,
        power: Option<u16>,
    ) {
        let Some(origin) = origin else {
            return;
        };
        let [temperature_changed, power_changed] = self.history.update(origin);
        if temperature_changed {
            self.temperature = None;
        }
        if power_changed {
            self.power = None;
        }
        if origin.temperature.is_some() {
            add(&mut self.temperature, temperature.map(i32::from));
        }
        if origin.power.is_some() {
            add(&mut self.power, power.map(i32::from));
        }
    }
}

fn add(bounds: &mut Option<SensorBound>, value: Option<i32>) {
    if let Some(value) = value {
        let bounds = bounds.get_or_insert(SensorBound {
            min: value,
            max: value,
        });
        bounds.min = bounds.min.min(value);
        bounds.max = bounds.max.max(value);
    }
}

/// Only accepted acquisitions count. No extrema are shared between daemon instances.
#[derive(Debug, Default)]
pub(crate) struct RunExtrema {
    cpu: GroupExtrema,
    gpu: GroupExtrema,
}

impl RunExtrema {
    pub(crate) fn config_changed(&mut self, previous: &Sensors, next: &Sensors) {
        if !previous.same_provider_selection(next) {
            *self = Self::default();
            return;
        }
        for (channel, bounds) in [
            (Channel::CpuTemp, &mut self.cpu.temperature),
            (Channel::CpuWatts, &mut self.cpu.power),
            (Channel::GpuTemp, &mut self.gpu.temperature),
            (Channel::GpuWatts, &mut self.gpu.power),
        ] {
            let coefficient =
                |s: &Sensors| s.calibration.get(&channel).copied().unwrap_or_default();
            if coefficient(previous) != coefficient(next) {
                *bounds = None;
            }
        }
    }

    pub(crate) fn observe(&mut self, reading: &Reading, sensors: &Sensors) {
        if reading.cpu_origin.is_none() && reading.gpu_origin.is_none() {
            return;
        }
        let values = calibration::calibrated_values(&sensors.calibration, reading);
        self.cpu.observe(
            reading.cpu_origin.as_ref(),
            values.cpu_temp,
            values.cpu_watts,
        );
        self.gpu.observe(
            reading.gpu_origin.as_ref(),
            values.gpu_temp,
            values.gpu_watts,
        );
    }

    pub(crate) fn snapshot(&self) -> SensorExtrema {
        SensorExtrema {
            cpu_temp: self.cpu.temperature,
            cpu_watts: self.cpu.power,
            gpu_temp: self.gpu.temperature,
            gpu_watts: self.gpu.power,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vk_core::monitor::{ThermalChannel, ThermalProvider};

    fn origin(provider: ThermalProvider, device: &str) -> ThermalOrigin {
        ThermalOrigin::new(provider, device)
            .with_channels(Some(ThermalChannel::Fixed), Some(ThermalChannel::Fixed))
    }

    fn bound(min: i32, max: i32) -> Option<SensorBound> {
        Some(SensorBound { min, max })
    }

    #[test]
    fn unavailable_and_replaced_origins_are_not_mixed() {
        let sensors = Sensors::default();
        let mut run = RunExtrema::default();
        let mut reading = Reading {
            cpu_origin: Some(origin(ThermalProvider::Hwinfo, "cpu-id")),
            gpu_origin: Some(origin(ThermalProvider::Nvml, "uuid-a")),
            cpu_temp: Some(60),
            cpu_watts: Some(0),
            gpu_name: "same display name".into(),
            gpu_temp: Some(32),
            gpu_watts: Some(85),
            ..Reading::default()
        };
        run.observe(&reading, &sensors);
        reading.cpu_temp = Some(58);
        reading.gpu_temp = Some(70);
        reading.gpu_watts = Some(123);
        run.observe(&reading, &sensors);
        assert_eq!(run.snapshot().gpu_temp, bound(32, 70));
        assert_eq!(run.snapshot().gpu_watts, bound(85, 123));

        reading.gpu_origin = None;
        reading.gpu_temp = Some(0); // a value without the selected device must not be folded in
        run.observe(&reading, &sensors);
        assert_eq!(run.snapshot().gpu_temp, bound(32, 70));
        reading.gpu_origin = Some(origin(ThermalProvider::Nvml, "uuid-b"));
        reading.gpu_temp = Some(42);
        reading.gpu_watts = None;
        run.observe(&reading, &sensors);
        assert_eq!(run.snapshot().gpu_temp, bound(42, 42));
        assert_eq!(run.snapshot().gpu_watts, None);
        assert_eq!(run.snapshot().cpu_temp, bound(58, 60));
        assert_eq!(run.snapshot().cpu_watts, bound(0, 0));

        reading.gpu_origin = Some(origin(ThermalProvider::Lhm, "uuid-b"));
        reading.gpu_temp = Some(33);
        run.observe(&reading, &sensors);
        assert_eq!(run.snapshot().gpu_temp, bound(33, 33));
        assert_eq!(run.snapshot().cpu_temp, bound(58, 60));
    }
}
