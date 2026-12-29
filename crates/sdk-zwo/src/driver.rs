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
const OPEN_RETRIES: u32 = 5;
const OPEN_RETRY_PAUSE: Duration = Duration::from_millis(400);
const READY_POLL: Duration = Duration::from_millis(50);
const MOTION_GRACE: Duration = Duration::from_millis(500);
const MOTION_TIMEOUT: Duration = Duration::from_secs(300);

/// How a stored device id names its device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Key {
    /// The number the SDK gave it. It changes when the devices are plugged in another way.
    Number(i32),
    /// The serial number, used where several devices of the family are connected.
    Serial(String),
}

/// The numbers of the connected devices. The SDK knows a device only after this ran in the same
/// process.
fn numbers(sdk: &Sdk) -> DeviceResult<Vec<i32>> {
    let mut numbers = Vec::new();
    for index in 0..sdk.count()? {
        match sdk.id(index) {
            Ok(id) if numbers.contains(&id) => {}
            Ok(id) => numbers.push(id),
            Err(error) if matches!(error.kind, ErrorKind::NotFound | ErrorKind::Disconnected) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(numbers)
}

/// The connected devices with their names. Several of one family are opened for a moment to read
/// their serial numbers, which tell them apart.
pub(crate) fn inventory(sdk: &Sdk) -> DeviceResult<Vec<(Key, String)>> {
    let numbers = numbers(sdk)?;
    let several = numbers.len() > 1;
    let mut devices = Vec::new();
    for id in numbers {
        // Fails while this process or another program uses the device.
        let opened = several && sdk.open(id).is_ok();
        let serial = if opened { sdk.serial(id) } else { Ok(None) };
        let properties = sdk.properties(id);
        if opened {
            let _ = sdk.close(id);
        }
        let name = match properties {
            Ok(info) => display_name(sdk.family(), id, &info),
            Err(error) if matches!(error.kind, ErrorKind::Busy | ErrorKind::NotConnected) => {
                fallback_name(sdk.family(), id)
            }
            Err(error) if matches!(error.kind, ErrorKind::NotFound | ErrorKind::Disconnected) => {
                continue;
            }
            Err(error) => return Err(error),
        };
        devices.push(match serial? {
            Some(serial) => {
                let short = serial[serial.len() - 4..].to_uppercase();
                let name = if name == fallback_name(sdk.family(), id) {
                    sdk.family().name().to_owned()
                } else {
                    name
                };
                (Key::Serial(serial), format!("{name} ({short})"))
            }
            None => (Key::Number(id), name),
        });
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
    key: Key,
    /// The number of the device in this process, once it is found.
    id: i32,
    /// The name of a device that is only known by its number, or empty.
    expected_name: String,
    opened: bool,
    limit: Option<i32>,
    has_temperature: bool,
    position: Option<i32>,
    motion: Motion,
}

impl Device {
    fn new(sdk: Sdk, key: Key, expected_name: String) -> Self {
        Self {
            sdk,
            key,
            id: -1,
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
            let mut tries = 0;
            // Another instance of Ferrosky can have the device open for a moment to read its
            // serial number.
            while let Err(error) = self.open() {
                tries += 1;
                if tries >= OPEN_RETRIES {
                    return Err(error);
                }
                std::thread::sleep(OPEN_RETRY_PAUSE);
            }
        }
        if let Err(error) = self.initialize() {
            let _ = self.disconnect();
            return Err(error);
        }
        Ok(())
    }

    /// Find the device in the SDK's current list and open it.
    fn open(&mut self) -> DeviceResult<()> {
        let mut refused = None;
        for id in numbers(&self.sdk)? {
            if matches!(self.key, Key::Number(number) if number != id) {
                continue;
            }
            if let Err(error) = self.sdk.open(id) {
                refused = Some(error);
                continue;
            }
            let found = match &self.key {
                Key::Number(_) => self.keeps_name(id),
                Key::Serial(serial) => self
                    .sdk
                    .serial(id)
                    .map(|found| found.as_ref() == Some(serial)),
            };
            if matches!(found, Ok(true)) {
                self.id = id;
                self.opened = true;
                return Ok(());
            }
            let _ = self.sdk.close(id);
            if let Err(error) = found {
                refused = Some(error);
            }
        }
        Err(refused.unwrap_or_else(|| {
            DeviceError::new(ErrorKind::Disconnected, "the ZWO device is not plugged in")
                .with_reason("device-not-plugged-in")
        }))
    }

    /// Whether the device with this number still has the name of the last search. A search that
    /// met a busy device made a name up.
    fn keeps_name(&self, id: i32) -> DeviceResult<bool> {
        let family = self.sdk.family();
        if self.expected_name.is_empty() || self.expected_name == fallback_name(family, id) {
            return Ok(true);
        }
        match self.sdk.properties(id) {
            Ok(info) => Ok(display_name(family, id, &info) == self.expected_name),
            Err(error) if error.kind == ErrorKind::Busy => Ok(true),
            Err(error) => Err(error),
        }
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
    key: Key,
    name: String,
) -> DeviceResult<DeviceThread<Device>> {
    let thread = DeviceThread::spawn(family.name(), move || {
        Sdk::load(&directory, family).map(|sdk| Device::new(sdk, key, name))
    })?;
    // Surface unavailable or incompatible SDKs to the caller before publishing a device actor.
    thread.call(|_| Ok(())).await?;
    Ok(thread)
}

impl Focuser {
    pub(crate) async fn new(directory: PathBuf, key: Key, name: String) -> DeviceResult<Self> {
        open_worker(directory, Family::Eaf, key, name)
            .await
            .map(Self)
    }
}

impl FilterWheel {
    pub(crate) async fn new(directory: PathBuf, key: Key, name: String) -> DeviceResult<Self> {
        open_worker(directory, Family::Efw, key, name)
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

    /// A search and a connection can run in two processes, and the numbers differ between them.
    #[test]
    fn a_wheel_connects_without_a_search_and_is_found_by_its_serial_number() {
        use crate::native::fake;

        let connect = |key: &Key, name: &str| {
            let mut wheel = Device::new(fake::wheels(), key.clone(), name.to_owned());
            wheel.connect().map(|()| {
                assert_eq!(wheel.limit().unwrap(), 7);
                let id = wheel.id;
                wheel.disconnect().unwrap();
                id
            })
        };
        fake::PLUGGED.set(&[7, 8, 9]);
        assert_eq!(connect(&Key::Number(1), "ZWO EFW 1").unwrap(), 1);
        let nine = Key::Serial("0000000000000009".into());
        assert_eq!(connect(&nine, "").unwrap(), 2);
        let listed = inventory(&fake::wheels()).unwrap();
        assert_eq!(listed[2], (nine.clone(), "ZWO EFW (0009)".to_owned()));
        fake::PLUGGED.set(&[9, 7]);
        assert_eq!(connect(&nine, "").unwrap(), 0);
        fake::PLUGGED.set(&[7]);
        assert_eq!(
            connect(&nine, "").unwrap_err().kind,
            ErrorKind::Disconnected
        );
        // One wheel alone needs no serial number.
        let alone = inventory(&fake::wheels()).unwrap();
        assert_eq!(alone, [(Key::Number(0), "ZWO EFW 0".to_owned())]);
    }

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
