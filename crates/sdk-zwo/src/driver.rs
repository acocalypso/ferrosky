// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016-2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyFocuser/ASIFocuser.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyFilterWheel/ASIFilterWheel.cs

//! Dedicated-thread hardware driver operations.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_equipment::{
    DeviceThread, FilterWheelCaps, FilterWheelDriver, FilterWheelStatus, FocuserCaps,
    FocuserDriver, FocuserStatus,
};

use crate::native::{Family, Info, Sdk};

const READY_TIMEOUT: Duration = Duration::from_secs(5);
const READY_POLL: Duration = Duration::from_millis(50);
const MOTION_GRACE: Duration = Duration::from_millis(500);
const MOTION_TIMEOUT: Duration = Duration::from_secs(300);

pub(crate) fn inventory(sdk: &Sdk) -> DeviceResult<Vec<(i32, String)>> {
    let mut devices = Vec::new();
    for index in 0..sdk.count()? {
        let id = match sdk.id(index) {
            Ok(id) => id,
            Err(error) if matches!(error.kind, ErrorKind::NotFound | ErrorKind::Disconnected) => {
                continue;
            }
            Err(error) => return Err(error),
        };
        if devices.iter().any(|(existing, _)| *existing == id) {
            continue;
        }
        let name = match sdk.properties(id) {
            Ok(info) => display_name(sdk.family(), id, &info),
            Err(error) if matches!(error.kind, ErrorKind::Busy | ErrorKind::NotConnected) => {
                fallback_name(sdk.family(), id)
            }
            Err(error) if matches!(error.kind, ErrorKind::NotFound | ErrorKind::Disconnected) => {
                continue;
            }
            Err(error) => return Err(error),
        };
        devices.push((id, name));
    }
    Ok(devices)
}

fn fallback_name(family: Family, id: i32) -> String {
    format!("{} {id}", family.name())
}

fn display_name(family: Family, id: i32, info: &Info) -> String {
    let name = info.name();
    if name.is_empty() {
        fallback_name(family, id)
    } else {
        name
    }
}

struct Device {
    sdk: Sdk,
    id: i32,
    expected_name: String,
    opened: bool,
    limit: Option<i32>,
    has_temperature: bool,
    position: Option<i32>,
    motion: Motion,
}

impl Device {
    fn new(sdk: Sdk, id: i32, expected_name: String) -> Self {
        Self {
            sdk,
            id,
            expected_name,
            opened: false,
            limit: None,
            has_temperature: false,
            position: None,
            motion: Motion::default(),
        }
    }

    fn connect(&mut self) -> DeviceResult<()> {
        if self.limit.is_some() {
            return Ok(());
        }
        if !self.opened {
            // Discovery could have returned a temporary label while the device was busy.
            if self.expected_name != fallback_name(self.sdk.family(), self.id) {
                let current = self.wait_for_properties()?;
                if display_name(self.sdk.family(), self.id, &current) != self.expected_name {
                    return Err(DeviceError::new(
                        ErrorKind::Disconnected,
                        "ZWO device identity changed since discovery",
                    ));
                }
            }
            self.sdk.open(self.id)?;
            self.opened = true;
        }
        if let Err(error) = self.initialize() {
            let _ = self.disconnect();
            return Err(error);
        }
        Ok(())
    }

    fn initialize(&mut self) -> DeviceResult<()> {
        let info = self.wait_for_properties()?;
        let limit = match self.sdk.family() {
            Family::Eaf => {
                let configured = self.sdk.max_steps(self.id)?;
                self.has_temperature = self.temperature()?.is_some();
                self.position = Some(self.sdk.position(self.id)?);
                if configured <= 0 || (info.limit > 0 && configured > info.limit) {
                    return Err(invalid_reading("focuser step limits"));
                }
                configured
            }
            Family::Efw => {
                if !(1..=256).contains(&info.limit) {
                    return Err(invalid_reading("filter wheel slot count"));
                }
                info.limit
            }
        };
        self.limit = Some(limit);
        Ok(())
    }

    fn wait_for_properties(&self) -> DeviceResult<Info> {
        let started = Instant::now();
        loop {
            match self.sdk.properties(self.id) {
                Err(error)
                    if error.kind == ErrorKind::Busy && started.elapsed() < READY_TIMEOUT =>
                {
                    // Dedicated SDK thread. Some wheels report Moving while homing.
                    std::thread::sleep(READY_POLL);
                }
                Err(error) if error.kind == ErrorKind::Busy => {
                    return Err(DeviceError::new(
                        ErrorKind::Timeout,
                        "ZWO device did not finish initialization",
                    ));
                }
                result => return result,
            }
        }
    }

    fn disconnect(&mut self) -> DeviceResult<()> {
        if self.opened {
            match self.sdk.close(self.id) {
                Ok(()) => {}
                Err(error)
                    if matches!(
                        error.kind,
                        ErrorKind::Disconnected | ErrorKind::NotConnected
                    ) => {}
                Err(error) => return Err(error),
            }
        }
        self.opened = false;
        self.limit = None;
        self.position = None;
        self.motion = Motion::default();
        Ok(())
    }

    fn move_to(&mut self, position: i32) -> DeviceResult<()> {
        let limit = self.limit()?;
        let max = match self.sdk.family() {
            Family::Eaf => limit,
            Family::Efw => limit - 1,
        };
        if !(0..=max).contains(&position) {
            return Err(DeviceError::invalid(format!(
                "ZWO position {position} outside 0..={max}"
            )));
        }
        self.sdk.move_to(self.id, position)?;
        self.motion.start(position, Instant::now());
        Ok(())
    }

    fn focus_status(&mut self) -> DeviceResult<FocuserStatus> {
        self.limit()?;
        let native_moving = self.sdk.moving(self.id)?;
        let position = match self.sdk.position(self.id) {
            Ok(position) => {
                self.position = Some(position);
                position
            }
            Err(error) if native_moving && error.kind == ErrorKind::Busy => {
                self.position.ok_or(error)?
            }
            Err(error) => return Err(error),
        };
        let moving = self
            .motion
            .observe(Some(position), native_moving, Instant::now())?;
        Ok(FocuserStatus {
            position,
            moving,
            temperature_c: self.temperature()?,
            temperature_compensation: false,
        })
    }

    fn wheel_status(&mut self) -> DeviceResult<FilterWheelStatus> {
        let limit = self.limit()?;
        let position = match self.sdk.position(self.id) {
            Ok(-1) => None,
            Ok(position) if (0..limit).contains(&position) => Some(position),
            Ok(_) => return Err(invalid_reading("filter wheel slot")),
            Err(error) if error.kind == ErrorKind::Busy => None,
            Err(error) => return Err(error),
        };
        let moving = self
            .motion
            .observe(position, position.is_none(), Instant::now())?;
        let slot = if moving {
            None
        } else {
            position
                .map(|position| {
                    u16::try_from(position).map_err(|_| invalid_reading("filter wheel slot"))
                })
                .transpose()?
        };
        Ok(FilterWheelStatus {
            slot,
            filter_name: slot.map(filter_name),
            moving,
        })
    }

    fn halt(&mut self) -> DeviceResult<()> {
        self.limit()?;
        self.sdk.stop(self.id)?;
        self.motion = Motion::default();
        Ok(())
    }

    fn limit(&self) -> DeviceResult<i32> {
        self.limit.ok_or_else(DeviceError::not_connected)
    }

    fn temperature(&self) -> DeviceResult<Option<f64>> {
        match self.sdk.temperature(self.id) {
            Err(error) if error.kind == ErrorKind::Driver => Ok(None),
            value => value,
        }
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        let _ = self.disconnect();
    }
}

fn invalid_reading(what: &str) -> DeviceError {
    DeviceError::new(
        ErrorKind::Driver,
        format!("ZWO SDK returned invalid {what}"),
    )
}

fn filter_name(slot: u16) -> String {
    format!("Filter {}", u32::from(slot) + 1)
}

#[derive(Default)]
struct Motion(Option<(i32, Instant)>);

impl Motion {
    fn start(&mut self, target: i32, now: Instant) {
        self.0 = Some((target, now));
    }

    fn observe(&mut self, position: Option<i32>, moving: bool, now: Instant) -> DeviceResult<bool> {
        let Some((target, started)) = self.0 else {
            return Ok(moving);
        };
        if !moving && position == Some(target) {
            self.0 = None;
            return Ok(false);
        }
        let elapsed = now.saturating_duration_since(started);
        if moving && elapsed < MOTION_TIMEOUT || elapsed < MOTION_GRACE {
            return Ok(true);
        }
        self.0 = None;
        if moving {
            Err(DeviceError::new(
                ErrorKind::Timeout,
                "ZWO device did not finish moving",
            ))
        } else {
            Err(DeviceError::new(
                ErrorKind::Driver,
                "ZWO device stopped before reaching its target",
            ))
        }
    }
}

pub(crate) struct Focuser(DeviceThread<Device>);
pub(crate) struct FilterWheel(DeviceThread<Device>);

async fn open_worker(
    directory: PathBuf,
    family: Family,
    id: i32,
    name: String,
) -> DeviceResult<DeviceThread<Device>> {
    let thread = DeviceThread::spawn(family.name(), move || {
        Sdk::load(&directory, family).map(|sdk| Device::new(sdk, id, name))
    })?;
    // Surface unavailable or incompatible SDKs to the caller before publishing a device actor.
    thread.call(|_| Ok(())).await?;
    Ok(thread)
}

impl Focuser {
    pub(crate) async fn new(directory: PathBuf, id: i32, name: String) -> DeviceResult<Self> {
        open_worker(directory, Family::Eaf, id, name)
            .await
            .map(Self)
    }
}

impl FilterWheel {
    pub(crate) async fn new(directory: PathBuf, id: i32, name: String) -> DeviceResult<Self> {
        open_worker(directory, Family::Efw, id, name)
            .await
            .map(Self)
    }
}

impl FocuserDriver for Focuser {
    async fn connect(&mut self) -> DeviceResult<()> {
        self.0.call(Device::connect).await
    }
    async fn disconnect(&mut self) -> DeviceResult<()> {
        self.0.call(Device::disconnect).await
    }
    async fn capabilities(&mut self) -> DeviceResult<FocuserCaps> {
        self.0
            .call(|device| {
                let max_step = device.limit()?;
                Ok(FocuserCaps {
                    absolute: true,
                    max_step,
                    max_increment: max_step,
                    has_temperature: device.has_temperature,
                    ..FocuserCaps::default()
                })
            })
            .await
    }
    async fn status(&mut self) -> DeviceResult<FocuserStatus> {
        self.0.call(Device::focus_status).await
    }
    async fn move_to(&mut self, position: i32) -> DeviceResult<()> {
        self.0.call(move |device| device.move_to(position)).await
    }
    async fn halt(&mut self) -> DeviceResult<()> {
        self.0.call(Device::halt).await
    }
}

impl FilterWheelDriver for FilterWheel {
    async fn connect(&mut self) -> DeviceResult<()> {
        self.0.call(Device::connect).await
    }
    async fn disconnect(&mut self) -> DeviceResult<()> {
        self.0.call(Device::disconnect).await
    }
    async fn capabilities(&mut self) -> DeviceResult<FilterWheelCaps> {
        self.0
            .call(|device| {
                let slots = u16::try_from(device.limit()?)
                    .map_err(|_| invalid_reading("filter wheel slots"))?;
                Ok(FilterWheelCaps {
                    names: (0..slots).map(filter_name).collect(),
                    focus_offsets: vec![0; usize::from(slots)],
                })
            })
            .await
    }
    async fn status(&mut self) -> DeviceResult<FilterWheelStatus> {
        self.0.call(Device::wheel_status).await
    }
    async fn set_slot(&mut self, slot: u16) -> DeviceResult<()> {
        self.0
            .call(move |device| device.move_to(i32::from(slot)))
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn motion_waits_for_target_even_when_sdk_first_reports_old_stationary_slot() {
        let start = Instant::now();
        let mut motion = Motion::default();
        motion.start(3, start);
        assert!(motion.observe(Some(1), false, start).unwrap());
        assert!(motion.observe(None, true, start + MOTION_GRACE).unwrap());
        assert!(
            !motion
                .observe(Some(3), false, start + MOTION_GRACE)
                .unwrap()
        );
    }

    #[test]
    fn motion_fails_if_the_device_stops_short_or_never_stops() {
        let start = Instant::now();
        let mut motion = Motion::default();
        motion.start(500, start);
        assert_eq!(
            motion
                .observe(Some(400), false, start + MOTION_GRACE)
                .unwrap_err()
                .kind,
            ErrorKind::Driver
        );
        motion.start(500, start);
        assert_eq!(
            motion
                .observe(Some(400), true, start + MOTION_TIMEOUT)
                .unwrap_err()
                .kind,
            ErrorKind::Timeout
        );
    }
}
