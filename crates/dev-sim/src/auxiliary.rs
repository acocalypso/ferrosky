// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Simulated observatory devices with positions shared across reconnects in one instance.

use ferrosky_core::error::{DeviceError, DeviceResult};
use ferrosky_equipment::{
    CalibratorState, CoverState, DomeCaps, DomeDriver, DomeStatus, FlatDeviceCaps,
    FlatDeviceDriver, FlatDeviceStatus, RotatorCaps, RotatorDriver, RotatorStatus,
    SafetyMonitorCaps, SafetyMonitorDriver, SafetyMonitorStatus, ShutterState, SwitchCaps,
    SwitchChannel, SwitchDriver, SwitchStatus, WeatherCaps, WeatherDriver, WeatherReading,
    WeatherSensor, WeatherStatus,
};
use parking_lot::Mutex;
use std::{sync::Arc, time::Duration};
use tokio::time::Instant;

const MOVE_TIME: Duration = Duration::from_millis(120);
const MAX_BRIGHTNESS: u32 = 255;

struct Pending<T> {
    target: T,
    ready: Instant,
}

impl<T> Pending<T> {
    fn new(target: T) -> Self {
        Self {
            target,
            ready: Instant::now() + MOVE_TIME,
        }
    }

    fn completed(slot: &mut Option<Self>) -> Option<T> {
        if slot
            .as_ref()
            .is_some_and(|pending| Instant::now() >= pending.ready)
        {
            slot.take().map(|pending| pending.target)
        } else {
            None
        }
    }
}

fn angle(value: f64) -> DeviceResult<f64> {
    if (0.0..360.0).contains(&value) {
        Ok(value)
    } else {
        Err(DeviceError::invalid(
            "position must be between 0 and 360 degrees",
        ))
    }
}

#[derive(Default)]
struct Rotation {
    mechanical: f64,
    offset: f64,
    reverse: bool,
    pending: Option<Pending<f64>>,
}

#[derive(Clone, Default)]
pub(super) struct SimRotator(Arc<Mutex<Rotation>>);

impl RotatorDriver for SimRotator {
    async fn connect(&mut self) -> DeviceResult<()> {
        Ok(())
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        self.halt().await
    }

    async fn capabilities(&mut self) -> DeviceResult<RotatorCaps> {
        Ok(RotatorCaps {
            can_move: true,
            can_move_mechanical: true,
            can_sync: true,
            can_halt: true,
            can_reverse: true,
        })
    }

    async fn status(&mut self) -> DeviceResult<RotatorStatus> {
        let mut state = self.0.lock();
        if let Some(target) = Pending::completed(&mut state.pending) {
            state.mechanical = target;
        }
        Ok(RotatorStatus {
            position_deg: (state.mechanical + state.offset).rem_euclid(360.0),
            mechanical_position_deg: Some(state.mechanical),
            target_position_deg: state
                .pending
                .as_ref()
                .map(|pending| (pending.target + state.offset).rem_euclid(360.0)),
            moving: state.pending.is_some(),
            reversed: Some(state.reverse),
        })
    }

    async fn move_to(&mut self, angle_deg: f64) -> DeviceResult<()> {
        let mut state = self.0.lock();
        let mechanical = (angle(angle_deg)? - state.offset).rem_euclid(360.0);
        state.pending = Some(Pending::new(mechanical));
        Ok(())
    }

    async fn move_mechanical(&mut self, angle_deg: f64) -> DeviceResult<()> {
        self.0.lock().pending = Some(Pending::new(angle(angle_deg)?));
        Ok(())
    }

    async fn sync(&mut self, angle_deg: f64) -> DeviceResult<()> {
        let mut state = self.0.lock();
        state.offset = angle(angle_deg)? - state.mechanical;
        Ok(())
    }

    async fn halt(&mut self) -> DeviceResult<()> {
        self.0.lock().pending = None;
        Ok(())
    }

    async fn set_reverse(&mut self, reverse: bool) -> DeviceResult<()> {
        self.0.lock().reverse = reverse;
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum DomeTarget {
    Angle(f64),
    Park,
    Home,
}

struct DomeMotion {
    azimuth: f64,
    at_park: bool,
    at_home: bool,
    shutter: ShutterState,
    pending_azimuth: Option<Pending<DomeTarget>>,
    pending_shutter: Option<Pending<ShutterState>>,
}

impl Default for DomeMotion {
    fn default() -> Self {
        Self {
            azimuth: 0.0,
            at_park: false,
            at_home: true,
            shutter: ShutterState::Closed,
            pending_azimuth: None,
            pending_shutter: None,
        }
    }
}

#[derive(Clone)]
pub(super) struct SimDome {
    state: Arc<Mutex<DomeMotion>>,
    /// Only opens and closes; parking closes it.
    roof: bool,
}

impl SimDome {
    pub(super) fn new(roof: bool) -> Self {
        Self {
            state: Arc::default(),
            roof,
        }
    }
}

impl DomeDriver for SimDome {
    async fn connect(&mut self) -> DeviceResult<()> {
        Ok(())
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        self.halt().await
    }

    async fn capabilities(&mut self) -> DeviceResult<DomeCaps> {
        Ok(DomeCaps {
            can_set_shutter: true,
            can_slew: !self.roof,
            can_sync: !self.roof,
            can_park: true,
            can_find_home: !self.roof,
            can_halt: true,
            park_closes_shutter: self.roof,
        })
    }

    async fn status(&mut self) -> DeviceResult<DomeStatus> {
        let mut state = self.state.lock();
        if let Some(target) = Pending::completed(&mut state.pending_azimuth) {
            state.azimuth = match target {
                DomeTarget::Angle(value) => value,
                DomeTarget::Park | DomeTarget::Home => 0.0,
            };
            state.at_park = matches!(target, DomeTarget::Park);
            state.at_home = matches!(target, DomeTarget::Home);
        }
        if let Some(target) = Pending::completed(&mut state.pending_shutter) {
            state.shutter = target;
        }
        Ok(DomeStatus {
            azimuth_deg: Some(state.azimuth),
            shutter: Some(state.shutter),
            slewing: state.pending_azimuth.is_some(),
            at_park: Some(state.at_park),
            at_home: Some(state.at_home),
        })
    }

    async fn open_shutter(&mut self) -> DeviceResult<()> {
        let mut state = self.state.lock();
        state.shutter = ShutterState::Opening;
        state.pending_shutter = Some(Pending::new(ShutterState::Open));
        Ok(())
    }

    async fn close_shutter(&mut self) -> DeviceResult<()> {
        let mut state = self.state.lock();
        state.shutter = ShutterState::Closing;
        state.pending_shutter = Some(Pending::new(ShutterState::Closed));
        Ok(())
    }

    async fn slew_to(&mut self, azimuth_deg: f64) -> DeviceResult<()> {
        self.state.lock().pending_azimuth =
            Some(Pending::new(DomeTarget::Angle(angle(azimuth_deg)?)));
        Ok(())
    }

    async fn sync(&mut self, azimuth_deg: f64) -> DeviceResult<()> {
        self.state.lock().azimuth = angle(azimuth_deg)?;
        Ok(())
    }

    async fn park(&mut self) -> DeviceResult<()> {
        if self.roof {
            self.close_shutter().await?;
        }
        self.state.lock().pending_azimuth = Some(Pending::new(DomeTarget::Park));
        Ok(())
    }

    async fn find_home(&mut self) -> DeviceResult<()> {
        self.state.lock().pending_azimuth = Some(Pending::new(DomeTarget::Home));
        Ok(())
    }

    async fn halt(&mut self) -> DeviceResult<()> {
        self.state.lock().pending_azimuth = None;
        Ok(())
    }
}

struct FlatMotion {
    cover: CoverState,
    calibrator: CalibratorState,
    brightness: u32,
    pending_cover: Option<Pending<CoverState>>,
}

impl Default for FlatMotion {
    fn default() -> Self {
        Self {
            cover: CoverState::Closed,
            calibrator: CalibratorState::Off,
            brightness: MAX_BRIGHTNESS / 2,
            pending_cover: None,
        }
    }
}

#[derive(Clone, Default)]
pub(super) struct SimFlatDevice(Arc<Mutex<FlatMotion>>);

impl SimFlatDevice {
    pub(super) fn illumination(&self) -> Option<f64> {
        let panel = self.0.lock();
        (panel.cover == CoverState::Closed && panel.calibrator == CalibratorState::Ready)
            .then(|| f64::from(panel.brightness) / f64::from(MAX_BRIGHTNESS))
    }
}

impl FlatDeviceDriver for SimFlatDevice {
    async fn connect(&mut self) -> DeviceResult<()> {
        Ok(())
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        Ok(())
    }

    async fn capabilities(&mut self) -> DeviceResult<FlatDeviceCaps> {
        Ok(FlatDeviceCaps {
            can_set_cover: true,
            can_halt_cover: true,
            can_set_light: true,
            max_brightness: Some(MAX_BRIGHTNESS),
        })
    }

    async fn status(&mut self) -> DeviceResult<FlatDeviceStatus> {
        let mut state = self.0.lock();
        if let Some(target) = Pending::completed(&mut state.pending_cover) {
            state.cover = target;
        }
        Ok(FlatDeviceStatus {
            cover: Some(state.cover),
            calibrator: Some(state.calibrator),
            brightness: Some(state.brightness),
        })
    }

    async fn open_cover(&mut self) -> DeviceResult<()> {
        let mut state = self.0.lock();
        state.cover = CoverState::Moving;
        state.pending_cover = Some(Pending::new(CoverState::Open));
        Ok(())
    }

    async fn close_cover(&mut self) -> DeviceResult<()> {
        let mut state = self.0.lock();
        state.cover = CoverState::Moving;
        state.pending_cover = Some(Pending::new(CoverState::Closed));
        Ok(())
    }

    async fn halt_cover(&mut self) -> DeviceResult<()> {
        let mut state = self.0.lock();
        if state.pending_cover.take().is_some() {
            state.cover = CoverState::Unknown;
        }
        Ok(())
    }

    async fn set_light(&mut self, enabled: bool) -> DeviceResult<()> {
        self.0.lock().calibrator = if enabled {
            CalibratorState::Ready
        } else {
            CalibratorState::Off
        };
        Ok(())
    }

    async fn set_brightness(&mut self, brightness: u32) -> DeviceResult<()> {
        if brightness > MAX_BRIGHTNESS {
            return Err(DeviceError::invalid("simulator brightness is out of range"));
        }
        self.0.lock().brightness = brightness;
        Ok(())
    }
}

#[derive(Clone)]
pub(super) struct SimSwitch(Arc<Mutex<Vec<SwitchChannel>>>);

impl Default for SimSwitch {
    fn default() -> Self {
        Self(Arc::new(Mutex::new(vec![
            SwitchChannel {
                id: "power".into(),
                name: "Accessory power".into(),
                description: "Simulated switched outlet".into(),
                value: 1.0,
                min: 0.0,
                max: 1.0,
                step: Some(1.0),
                unit: None,
                writable: true,
            },
            SwitchChannel {
                id: "voltage".into(),
                name: "Supply voltage".into(),
                description: "Simulated voltage reading".into(),
                value: 12.5,
                min: 0.0,
                max: 20.0,
                step: None,
                unit: Some("V".into()),
                writable: false,
            },
        ])))
    }
}

impl SwitchDriver for SimSwitch {
    async fn connect(&mut self) -> DeviceResult<()> {
        Ok(())
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        Ok(())
    }

    async fn capabilities(&mut self) -> DeviceResult<SwitchCaps> {
        Ok(SwitchCaps)
    }

    async fn status(&mut self) -> DeviceResult<SwitchStatus> {
        Ok(SwitchStatus {
            channels: self.0.lock().clone(),
        })
    }

    async fn set_channel(&mut self, id: &str, value: f64) -> DeviceResult<()> {
        let mut channels = self.0.lock();
        let channel = channels
            .iter_mut()
            .find(|channel| channel.id == id)
            .ok_or_else(|| DeviceError::invalid("unknown simulator switch channel"))?;
        if !channel.writable {
            return Err(DeviceError::not_supported("writing this switch channel"));
        }
        if !(channel.min..=channel.max).contains(&value) || value.fract() != 0.0 {
            return Err(DeviceError::invalid(
                "simulator switch value is out of range",
            ));
        }
        channel.value = value;
        Ok(())
    }
}

pub(super) struct SimSafetyMonitor {
    unsafe_flag_file: Option<std::path::PathBuf>,
}

impl SimSafetyMonitor {
    pub(super) fn new(unsafe_flag_file: Option<std::path::PathBuf>) -> Self {
        Self { unsafe_flag_file }
    }

    fn is_safe(&self) -> bool {
        // A stat call on the device thread; the flag file is a test-only switch.
        !self
            .unsafe_flag_file
            .as_ref()
            .is_some_and(|path| path.exists())
    }
}

impl SafetyMonitorDriver for SimSafetyMonitor {
    async fn connect(&mut self) -> DeviceResult<()> {
        Ok(())
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        Ok(())
    }

    async fn capabilities(&mut self) -> DeviceResult<SafetyMonitorCaps> {
        Ok(SafetyMonitorCaps)
    }

    async fn status(&mut self) -> DeviceResult<SafetyMonitorStatus> {
        Ok(SafetyMonitorStatus {
            safe: Some(self.is_safe()),
        })
    }
}

pub(super) struct SimWeather;

const SENSORS: [(WeatherSensor, f64); 7] = [
    (WeatherSensor::Temperature, 8.5),
    (WeatherSensor::DewPoint, 5.0),
    (WeatherSensor::Humidity, 72.0),
    (WeatherSensor::Pressure, 1015.0),
    (WeatherSensor::CloudCover, 4.0),
    (WeatherSensor::WindSpeed, 1.3),
    (WeatherSensor::RainRate, 0.0),
];

impl WeatherDriver for SimWeather {
    async fn connect(&mut self) -> DeviceResult<()> {
        Ok(())
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        Ok(())
    }

    async fn capabilities(&mut self) -> DeviceResult<WeatherCaps> {
        Ok(WeatherCaps {
            sensors: SENSORS.map(|(sensor, _)| sensor).to_vec(),
        })
    }

    async fn status(&mut self) -> DeviceResult<WeatherStatus> {
        Ok(WeatherStatus {
            readings: SENSORS
                .into_iter()
                .map(|(sensor, value)| WeatherReading::new(sensor, Some(value)))
                .collect(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn safety_monitor_follows_the_flag_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let flag = dir.path().join("unsafe.flag");
        let mut monitor = SimSafetyMonitor::new(Some(flag.clone()));
        assert_eq!(monitor.status().await.expect("status").safe, Some(true));
        std::fs::write(&flag, b"").expect("create flag");
        assert_eq!(monitor.status().await.expect("status").safe, Some(false));
        std::fs::remove_file(&flag).expect("remove flag");
        assert_eq!(monitor.status().await.expect("status").safe, Some(true));
        let mut plain = SimSafetyMonitor::new(None);
        assert_eq!(plain.status().await.expect("status").safe, Some(true));
    }
}
