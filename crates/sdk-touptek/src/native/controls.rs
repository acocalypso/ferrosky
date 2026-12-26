// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Optional sensor controls. All calls run on the camera's device thread.
use super::{Sdk, check};
use ferrosky_core::error::{DeviceError, DeviceResult};
use ferrosky_equipment::{CameraCaps, CameraStatus, RangeCaps};

const TEC: u32 = 0x08;
const TARGET: u32 = 0x0f;
const BLACK: u32 = 0x15;
const HEAT: u32 = 0x37;
const TEC_SWITCH: u64 = 0x20000;
const SENSOR_TEMP: u64 = 0x400;
const BLACK_LEVEL: u64 = 0x0040_0000;
const WINDOW_HEAT: u64 = 0x0080_0000_0000;

#[derive(Clone, Copy)]
pub(crate) enum Setting {
    Gain(i32),
    Offset(i32),
    Usb(i32),
    Cooler(bool),
    Target(f64),
    Dew(bool),
}

fn range(min: i32, max: i32, default: i32) -> RangeCaps {
    RangeCaps {
        can_set: min < max && (min..=max).contains(&default),
        min,
        max,
        default,
        presets: Vec::new(),
    }
}

impl Sdk {
    fn level(&self, read: Option<super::ReadLevel>) -> Option<i32> {
        let mut level = 0;
        // SAFETY: open camera and one writable SDK unsigned short.
        check("read level", unsafe {
            read?(self.handle().ok()?, &raw mut level)
        })
        .ok()?;
        Some(i32::from(level))
    }

    fn sensor(&self) -> Option<f64> {
        if self.format().ok()?.flags & SENSOR_TEMP == 0 {
            return None;
        }
        let mut tenths = 0;
        // SAFETY: open camera and one writable SDK signed short.
        check("sensor temperature", unsafe {
            (self.temperature?)(self.handle().ok()?, &raw mut tenths)
        })
        .ok()?;
        Some(f64::from(tenths) / 10.0)
    }

    pub(crate) fn controls(&self) -> DeviceResult<CameraCaps> {
        let format = self.format()?;
        let flags = format.flags;
        let handle = self.handle()?;
        let mut caps = CameraCaps {
            can_set_temperature: flags & TEC_SWITCH != 0
                && self.temperature.is_some()
                && self.option_value(TEC).is_ok()
                && self.option_value(TARGET).is_ok(),
            has_dew_heater: flags & WINDOW_HEAT != 0
                && self.option_value(0x36).is_ok_and(|max| max > 0)
                && self.option_value(HEAT).is_ok(),
            ..CameraCaps::default()
        };
        if let Some(read) = self.gain_range
            && self.set_gain.is_some()
            && self.level(self.gain).is_some()
        {
            let (mut min, mut max, mut default) = (0, 0, 0);
            // SAFETY: open camera and three distinct writable unsigned shorts.
            if unsafe { read(handle, &raw mut min, &raw mut max, &raw mut default) } >= 0 {
                caps.gain = range(min.into(), max.into(), default.into());
            }
        }
        if flags & BLACK_LEVEL != 0
            && (8..=16).contains(&format.bit_depth)
            && let Ok(value) = self.option_value(BLACK)
        {
            caps.offset = range(0, 31 << (format.bit_depth - 8), value);
        }
        if let Some(max) = self.max_speed
            && self.set_speed.is_some()
            && let Some(value) = self.level(self.speed)
        {
            // SAFETY: the live camera owns the handle for the duration of this call.
            if let Ok(limit) = u16::try_from(unsafe { max(handle) }) {
                caps.usb_limit = range(0, limit.into(), value);
            }
        }
        Ok(caps)
    }

    pub(crate) fn readings(&self) -> DeviceResult<CameraStatus> {
        let flags = self.format()?.flags;
        let temperature_c = self.sensor();
        let cooler_on = flags & TEC_SWITCH != 0 && self.option_value(TEC)? != 0;
        let target_temperature_c = (flags & TEC_SWITCH != 0)
            .then(|| self.option_value(TARGET).ok().map(|t| f64::from(t) / 10.0))
            .flatten();
        Ok(CameraStatus {
            temperature_c,
            cooler_on,
            target_temperature_c,
            at_target_temperature: cooler_on
                && temperature_c
                    .zip(target_temperature_c)
                    .is_some_and(|(temp, target)| (temp - target).abs() <= 1.0),
            dew_heater_on: flags & WINDOW_HEAT != 0
                && self.option_value(HEAT).is_ok_and(|level| level > 0),
            gain: self.level(self.gain),
            offset: (flags & BLACK_LEVEL != 0)
                .then(|| self.option_value(BLACK).ok())
                .flatten(),
            usb_limit: self.level(self.speed),
            ..CameraStatus::default()
        })
    }

    pub(crate) fn power(&self) -> Option<f64> {
        let maximum = self.option_value(0x21).ok()?;
        let voltage = self.option_value(0x20).ok()?;
        (maximum > 0 && voltage >= 0)
            .then(|| (100.0 * f64::from(voltage) / f64::from(maximum)).min(100.0))
    }

    pub(crate) fn change(&self, setting: Setting) -> DeviceResult<()> {
        let caps = self.controls()?;
        let write = |set: Option<super::WriteLevel>, value: i32, limits: &RangeCaps| {
            let set = set.ok_or_else(|| DeviceError::not_supported("camera control"))?;
            if !limits.can_set || !(limits.min..=limits.max).contains(&value) {
                return Err(DeviceError::invalid("camera level out of range"));
            }
            let value =
                u16::try_from(value).map_err(|_| DeviceError::invalid("invalid camera level"))?;
            // SAFETY: open handle, SDK-validated level and the matching setter.
            check("set camera level", unsafe { set(self.handle()?, value) })
        };
        match setting {
            Setting::Gain(value) => write(self.set_gain, value, &caps.gain),
            Setting::Usb(value) => write(self.set_speed, value, &caps.usb_limit),
            Setting::Offset(value)
                if caps.offset.can_set && (0..=caps.offset.max).contains(&value) =>
            {
                self.option(BLACK, value)
            }
            Setting::Cooler(on) if caps.can_set_temperature => self.option(TEC, i32::from(on)),
            Setting::Dew(on) if caps.has_dew_heater => {
                let current = self.option_value(HEAT)?;
                self.option(HEAT, if on { current.max(1) } else { 0 })
            }
            Setting::Target(celsius) if caps.can_set_temperature => {
                if !(-100.0..=100.0).contains(&celsius) {
                    return Err(DeviceError::invalid("invalid cooling target"));
                }
                #[allow(clippy::cast_possible_truncation)] // Bounded above to +/-1000 tenths.
                let target = (celsius * 10.0).round() as i32;
                if let Ok(packed) = self.option_value(0x6d) {
                    let [a, b, c, d] = packed.to_le_bytes();
                    let min = i32::from(i16::from_le_bytes([a, b]));
                    let max = i32::from(i16::from_le_bytes([c, d]));
                    if min < max && !(min..=max).contains(&target) {
                        return Err(DeviceError::invalid(
                            "target outside camera temperature range",
                        ));
                    }
                }
                self.option(TARGET, target)
            }
            _ => Err(DeviceError::not_supported(
                "unsupported camera control or value",
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::{Handle, fake};
    use std::cell::Cell;

    thread_local! {
        static VALUES: Cell<[i32; 3]> = const { Cell::new([0, 0, 0]) };
    }

    unsafe extern "system" fn put(_: Handle, option: u32, value: i32) -> i32 {
        let mut values = VALUES.get();
        match option {
            TEC => values[0] = value,
            TARGET => values[1] = value,
            HEAT => values[2] = value,
            _ => return -1,
        }
        VALUES.set(values);
        0
    }

    unsafe extern "system" fn get(_: Handle, option: u32, out: *mut i32) -> i32 {
        let value = match option {
            TEC => VALUES.get()[0],
            TARGET => VALUES.get()[1],
            HEAT => VALUES.get()[2],
            0x36 => 4,
            0x20 => 50,
            0x21 => 100,
            _ => return -1,
        };
        // SAFETY: the test caller provides an SDK output of the declared type.
        unsafe { *out = value };
        0
    }

    unsafe extern "system" fn temperature(_: Handle, out: *mut i16) -> i32 {
        // SAFETY: the test caller provides a writable short.
        unsafe { *out = -102 };
        0
    }

    #[test]
    fn thermal_controls_require_support_and_keep_the_heater_independent() {
        let mut sdk = fake::sdk();
        sdk.temperature = Some(temperature);
        sdk.put_option = put;
        sdk.get_option = get;
        assert!(sdk.change(Setting::Dew(true)).is_err());
        assert!(sdk.change(Setting::Cooler(true)).is_err());
        sdk.format.as_mut().unwrap().flags = TEC_SWITCH | SENSOR_TEMP | WINDOW_HEAT;
        assert!(sdk.change(Setting::Target(f64::NAN)).is_err());
        sdk.change(Setting::Target(-10.2)).unwrap();
        sdk.change(Setting::Cooler(true)).unwrap();
        sdk.change(Setting::Dew(true)).unwrap();
        let reading = sdk.readings().unwrap();
        assert_eq!(reading.temperature_c, Some(-10.2));
        assert_eq!(reading.target_temperature_c, Some(-10.2));
        assert!(reading.at_target_temperature && reading.cooler_on && reading.dew_heater_on);
        assert_eq!(sdk.power(), Some(50.0));
        sdk.change(Setting::Cooler(false)).unwrap();
        assert!(sdk.readings().unwrap().dew_heater_on);
        sdk.change(Setting::Dew(false)).unwrap();
        assert!(!sdk.readings().unwrap().dew_heater_on);
    }
}
