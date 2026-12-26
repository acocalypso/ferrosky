// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016-2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/SDK/FocuserSDKs/OasisSDK/AOFocus.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/SDK/FilterWheelSDKs/OasisSDK/AOFilterWheel.cs

//! The Oasis C ABI. All unsafe code of this crate lives here.

#![allow(
    unsafe_code,
    reason = "Vendor ABI declarations and the calls through them."
)]

use std::path::Path;

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_sdk_zwo::Library;

/// Value of `temperature_ext` when no reading exists.
pub(crate) const TEMPERATURE_INVALID: i32 = i32::MIN;

pub(crate) const MASK_BACKLASH: u32 = 0x02;
pub(crate) const MASK_BACKLASH_DIRECTION: u32 = 0x04;
pub(crate) const MASK_REVERSE_DIRECTION: u32 = 0x08;
pub(crate) const MASK_BEEP_ON_MOVE: u32 = 0x20;
pub(crate) const MASK_BEEP_ON_STARTUP: u32 = 0x40;

/// `filterStatus` of a wheel at rest.
pub(crate) const STATUS_IDLE: i32 = 0;

/// Maximum number of devices one scan can return.
const MAX_DEVICES: usize = 32;
/// Larger than every vendor string buffer (16 or 32 bytes), so a longer write stays inside.
const TEXT_LEN: usize = 256;

/// `AOFocuserVersion` and `OFWVersion`, which have the same layout.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct Version {
    pub(crate) protocol: u32,
    pub(crate) hardware: u32,
    pub(crate) firmware: u32,
    pub(crate) built: [u8; 24],
}

/// `AOFocuserConfig`.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub(crate) struct FocuserConfig {
    pub(crate) mask: u32,
    pub(crate) max_step: i32,
    pub(crate) backlash: i32,
    pub(crate) backlash_direction: i32,
    pub(crate) reverse_direction: i32,
    pub(crate) speed: i32,
    pub(crate) beep_on_move: i32,
    pub(crate) beep_on_startup: i32,
    pub(crate) bluetooth_on: i32,
    pub(crate) stall_detection: i32,
    pub(crate) heating_temperature: i32,
    pub(crate) heating_on: i32,
    pub(crate) usb_power_capacity: i32,
}

/// `AOFocuserStatus`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct FocuserStatusRaw {
    pub(crate) temperature_int: i32,
    pub(crate) temperature_ext: i32,
    pub(crate) temperature_detection: i32,
    pub(crate) position: i32,
    pub(crate) moving: i32,
    pub(crate) stall_detection: i32,
    pub(crate) heating_on: i32,
    pub(crate) heating_power: i32,
    pub(crate) dc_power: i32,
    pub(crate) reserved: [i32; 20],
}

/// `OFWStatus`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct WheelStatusRaw {
    pub(crate) temperature: i32,
    pub(crate) filter_status: i32,
    pub(crate) filter_position: i32,
    pub(crate) seq: i32,
}

/// Calls both Oasis libraries offer.
pub(crate) trait DeviceApi {
    fn scan(&self) -> DeviceResult<Vec<i32>>;
    fn open(&self, id: i32) -> DeviceResult<()>;
    fn close(&self, id: i32) -> DeviceResult<()>;
    fn sdk_version(&self) -> DeviceResult<String>;
    fn model(&self, id: i32) -> DeviceResult<String>;
    fn friendly_name(&self, id: i32) -> DeviceResult<String>;
    /// `None` when the library has no serial number call (the filter wheel).
    fn serial(&self, id: i32) -> DeviceResult<Option<String>>;
    fn version(&self, id: i32) -> DeviceResult<Version>;
}

/// The focuser library.
pub(crate) trait FocuserApi: DeviceApi {
    fn config(&self, id: i32) -> DeviceResult<FocuserConfig>;
    fn set_config(&self, id: i32, config: FocuserConfig) -> DeviceResult<()>;
    fn status(&self, id: i32) -> DeviceResult<FocuserStatusRaw>;
    fn move_to(&self, id: i32, position: i32) -> DeviceResult<()>;
    fn stop(&self, id: i32) -> DeviceResult<()>;
    fn clear_stall(&self, id: i32) -> DeviceResult<()>;
}

/// The filter wheel library. Positions and name slots are 1-based.
pub(crate) trait WheelApi: DeviceApi {
    fn status(&self, id: i32) -> DeviceResult<WheelStatusRaw>;
    fn slot_count(&self, id: i32) -> DeviceResult<i32>;
    fn slot_name(&self, id: i32, slot: i32) -> DeviceResult<String>;
    fn focus_offsets(&self, id: i32, slots: usize) -> DeviceResult<Vec<i32>>;
    fn set_position(&self, id: i32, position: i32) -> DeviceResult<()>;
    fn calibrate(&self, id: i32) -> DeviceResult<()>;
}

/// Maps an `AOReturn` code.
pub(crate) fn check(action: &str, code: i32) -> DeviceResult<()> {
    let (kind, text) = match code {
        0 => return Ok(()),
        1 => (ErrorKind::Disconnected, "invalid device id"),
        2 => (ErrorKind::InvalidArgument, "invalid parameter"),
        3 => (ErrorKind::Conflict, "invalid device state"),
        4 => (ErrorKind::Driver, "buffer too small"),
        5 => (ErrorKind::Disconnected, "communication error"),
        6 => (ErrorKind::Timeout, "timeout"),
        7 => (ErrorKind::Busy, "device used by another application"),
        10 => (ErrorKind::NotSupported, "not implemented"),
        11 => (ErrorKind::Driver, "device fault"),
        _ => (ErrorKind::Driver, "SDK error"),
    };
    Err(DeviceError::new(
        kind,
        format!("Oasis SDK could not {action}: {text} (code {code})"),
    ))
}

pub(crate) fn text(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).trim().to_owned()
}

type Scan = unsafe extern "C" fn(*mut i32, *mut i32) -> i32;
type Command = unsafe extern "C" fn(i32) -> i32;
type Argument = unsafe extern "C" fn(i32, i32) -> i32;
type ReadText = unsafe extern "C" fn(i32, *mut u8) -> i32;
type SdkVersion = unsafe extern "C" fn(*mut u8) -> i32;
type Get<T> = unsafe extern "C" fn(i32, *mut T) -> i32;
type SetFocuserConfig = unsafe extern "C" fn(i32, *mut FocuserConfig) -> i32;
type SlotName = unsafe extern "C" fn(i32, i32, *mut u8) -> i32;
type Offsets = unsafe extern "C" fn(i32, i32, *mut i32) -> i32;

/// Exports present in both libraries.
struct Common {
    _library: Library,
    scan: Scan,
    open: Command,
    close: Command,
    sdk_version: SdkVersion,
    model: ReadText,
    friendly_name: ReadText,
    version: Get<Version>,
}

impl Common {
    fn scan(&self) -> DeviceResult<Vec<i32>> {
        let mut count = 0;
        let mut ids = [0; MAX_DEVICES];
        // SAFETY: the outputs are one int and the 32-int array the vendor API requires.
        check("scan", unsafe {
            (self.scan)(&raw mut count, ids.as_mut_ptr())
        })?;
        let count = usize::try_from(count)
            .ok()
            .filter(|count| *count <= MAX_DEVICES)
            .ok_or_else(|| DeviceError::new(ErrorKind::Driver, "invalid Oasis device count"))?;
        Ok(ids[..count].to_vec())
    }

    fn command(action: &str, function: Command, id: i32) -> DeviceResult<()> {
        // SAFETY: the export takes only the device id; its library is owned by the caller.
        check(action, unsafe { function(id) })
    }

    fn argument(action: &str, function: Argument, id: i32, value: i32) -> DeviceResult<()> {
        // SAFETY: the export takes two ints; its library is owned by the caller.
        check(action, unsafe { function(id, value) })
    }

    fn read_text(action: &str, function: ReadText, id: i32) -> DeviceResult<String> {
        let mut buffer = [0u8; TEXT_LEN];
        // SAFETY: the buffer is writable and larger than the vendor's string length.
        check(action, unsafe { function(id, buffer.as_mut_ptr()) })?;
        Ok(text(&buffer))
    }

    fn get<T: Default>(action: &str, function: Get<T>, id: i32) -> DeviceResult<T> {
        let mut value = T::default();
        // SAFETY: each caller pairs the export with its `repr(C)` output struct.
        check(action, unsafe { function(id, &raw mut value) })?;
        Ok(value)
    }

    fn version_text(&self) -> DeviceResult<String> {
        let mut buffer = [0u8; TEXT_LEN];
        // SAFETY: the buffer is writable and larger than the vendor's version length.
        check("read SDK version", unsafe {
            (self.sdk_version)(buffer.as_mut_ptr())
        })?;
        Ok(text(&buffer))
    }
}

/// The loaded focuser library.
pub(crate) struct FocuserSdk {
    common: Common,
    serial: ReadText,
    config: Get<FocuserConfig>,
    set_config: SetFocuserConfig,
    status: Get<FocuserStatusRaw>,
    move_to: Argument,
    stop: Command,
    clear_stall: Command,
}

impl FocuserSdk {
    pub(crate) fn load(path: &Path) -> DeviceResult<Self> {
        let library = Library::load(path)?;
        // SAFETY: the pointer types match the cdecl declarations of the focuser API, and
        // the library is stored next to the pointers, so it outlives every call.
        unsafe {
            let serial = library.resolve(c"AOFocuserGetSerialNumber")?;
            let config = library.resolve(c"AOFocuserGetConfig")?;
            let set_config = library.resolve(c"AOFocuserSetConfig")?;
            let status = library.resolve(c"AOFocuserGetStatus")?;
            let move_to = library.resolve(c"AOFocuserMoveTo")?;
            let stop = library.resolve(c"AOFocuserStopMove")?;
            let clear_stall = library.resolve(c"AOFocuserClearStall")?;
            Ok(Self {
                common: Common {
                    scan: library.resolve(c"AOFocuserScan")?,
                    open: library.resolve(c"AOFocuserOpen")?,
                    close: library.resolve(c"AOFocuserClose")?,
                    sdk_version: library.resolve(c"AOFocuserGetSDKVersion")?,
                    model: library.resolve(c"AOFocuserGetProductModel")?,
                    friendly_name: library.resolve(c"AOFocuserGetFriendlyName")?,
                    version: library.resolve(c"AOFocuserGetVersion")?,
                    _library: library,
                },
                serial,
                config,
                set_config,
                status,
                move_to,
                stop,
                clear_stall,
            })
        }
    }
}

macro_rules! device_api {
    ($sdk:ty, $serial:expr) => {
        impl DeviceApi for $sdk {
            fn scan(&self) -> DeviceResult<Vec<i32>> {
                self.common.scan()
            }
            fn open(&self, id: i32) -> DeviceResult<()> {
                Common::command("open the device", self.common.open, id)
            }
            fn close(&self, id: i32) -> DeviceResult<()> {
                Common::command("close the device", self.common.close, id)
            }
            fn sdk_version(&self) -> DeviceResult<String> {
                self.common.version_text()
            }
            fn model(&self, id: i32) -> DeviceResult<String> {
                Common::read_text("read the model", self.common.model, id)
            }
            fn friendly_name(&self, id: i32) -> DeviceResult<String> {
                Common::read_text("read the name", self.common.friendly_name, id)
            }
            fn serial(&self, id: i32) -> DeviceResult<Option<String>> {
                let serial: fn(&$sdk, i32) -> DeviceResult<Option<String>> = $serial;
                serial(self, id)
            }
            fn version(&self, id: i32) -> DeviceResult<Version> {
                Common::get("read the firmware version", self.common.version, id)
            }
        }
    };
}

device_api!(FocuserSdk, |sdk, id| {
    Common::read_text("read the serial number", sdk.serial, id).map(Some)
});
device_api!(WheelSdk, |_, _| Ok(None));

impl FocuserApi for FocuserSdk {
    fn config(&self, id: i32) -> DeviceResult<FocuserConfig> {
        Common::get("read the configuration", self.config, id)
    }
    fn set_config(&self, id: i32, mut config: FocuserConfig) -> DeviceResult<()> {
        // SAFETY: the pointer refers to a complete `AOFocuserConfig` for the call.
        check("write the configuration", unsafe {
            (self.set_config)(id, &raw mut config)
        })
    }
    fn status(&self, id: i32) -> DeviceResult<FocuserStatusRaw> {
        Common::get("read the status", self.status, id)
    }
    fn move_to(&self, id: i32, position: i32) -> DeviceResult<()> {
        Common::argument("start the move", self.move_to, id, position)
    }
    fn stop(&self, id: i32) -> DeviceResult<()> {
        Common::command("stop the motor", self.stop, id)
    }
    fn clear_stall(&self, id: i32) -> DeviceResult<()> {
        Common::command("clear the stall flag", self.clear_stall, id)
    }
}

/// The loaded filter wheel library.
pub(crate) struct WheelSdk {
    common: Common,
    status: Get<WheelStatusRaw>,
    slot_count: Get<i32>,
    slot_name: SlotName,
    focus_offsets: Offsets,
    set_position: Argument,
    calibrate: Argument,
}

impl WheelSdk {
    pub(crate) fn load(path: &Path) -> DeviceResult<Self> {
        let library = Library::load(path)?;
        // SAFETY: the pointer types match the cdecl declarations of the wheel API, and the
        // library is stored next to the pointers, so it outlives every call.
        unsafe {
            let status = library.resolve(c"OFWGetStatus")?;
            let slot_count = library.resolve(c"OFWGetSlotNum")?;
            let slot_name = library.resolve(c"OFWGetSlotName")?;
            let focus_offsets = library.resolve(c"OFWGetFocusOffset")?;
            let set_position = library.resolve(c"OFWSetPosition")?;
            let calibrate = library.resolve(c"OFWCalibrate")?;
            Ok(Self {
                common: Common {
                    scan: library.resolve(c"OFWScan")?,
                    open: library.resolve(c"OFWOpen")?,
                    close: library.resolve(c"OFWClose")?,
                    sdk_version: library.resolve(c"OFWGetSDKVersion")?,
                    model: library.resolve(c"OFWGetProductModel")?,
                    friendly_name: library.resolve(c"OFWGetFriendlyName")?,
                    version: library.resolve(c"OFWGetVersion")?,
                    _library: library,
                },
                status,
                slot_count,
                slot_name,
                focus_offsets,
                set_position,
                calibrate,
            })
        }
    }
}

impl WheelApi for WheelSdk {
    fn status(&self, id: i32) -> DeviceResult<WheelStatusRaw> {
        Common::get("read the status", self.status, id)
    }
    fn slot_count(&self, id: i32) -> DeviceResult<i32> {
        Common::get("read the slot count", self.slot_count, id)
    }
    fn slot_name(&self, id: i32, slot: i32) -> DeviceResult<String> {
        let mut buffer = [0u8; TEXT_LEN];
        // SAFETY: the buffer is writable and larger than the vendor's 16-byte slot name.
        check("read a slot name", unsafe {
            (self.slot_name)(id, slot, buffer.as_mut_ptr())
        })?;
        Ok(text(&buffer))
    }
    fn focus_offsets(&self, id: i32, slots: usize) -> DeviceResult<Vec<i32>> {
        let mut offsets = vec![0; slots];
        let count = i32::try_from(slots)
            .map_err(|_| DeviceError::invalid("too many Oasis filter slots"))?;
        // SAFETY: the buffer holds exactly the number of ints passed as `num`.
        check("read the focus offsets", unsafe {
            (self.focus_offsets)(id, count, offsets.as_mut_ptr())
        })?;
        Ok(offsets)
    }
    fn set_position(&self, id: i32, position: i32) -> DeviceResult<()> {
        Common::argument("start the move", self.set_position, id, position)
    }
    fn calibrate(&self, id: i32) -> DeviceResult<()> {
        Common::argument("start the calibration", self.calibrate, id, 0)
    }
}

#[cfg(test)]
mod tests {
    use std::mem::{offset_of, size_of};

    use super::*;

    #[test]
    fn struct_layouts_match_the_vendor_declarations() {
        assert_eq!(size_of::<Version>(), 36);
        assert_eq!(offset_of!(Version, built), 12);
        assert_eq!(size_of::<FocuserConfig>(), 52);
        assert_eq!(offset_of!(FocuserConfig, speed), 20);
        assert_eq!(offset_of!(FocuserConfig, usb_power_capacity), 48);
        assert_eq!(size_of::<FocuserStatusRaw>(), 116);
        assert_eq!(offset_of!(FocuserStatusRaw, position), 12);
        assert_eq!(offset_of!(FocuserStatusRaw, reserved), 36);
        assert_eq!(size_of::<WheelStatusRaw>(), 16);
        assert_eq!(offset_of!(WheelStatusRaw, filter_position), 8);
    }

    #[test]
    fn return_codes_keep_removal_apart_from_other_failures() {
        assert_eq!(check("x", 5).unwrap_err().kind, ErrorKind::Disconnected);
        assert_eq!(check("x", 6).unwrap_err().kind, ErrorKind::Timeout);
        assert_eq!(check("x", 7).unwrap_err().kind, ErrorKind::Busy);
        assert_eq!(check("x", 0x40).unwrap_err().kind, ErrorKind::Driver);
        assert!(check("x", 0).is_ok());
        assert_eq!(text(b"ab \0zz"), "ab");
    }

    #[test]
    fn absent_libraries_are_not_supported() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("absent");
        for error in [FocuserSdk::load(&path).err(), WheelSdk::load(&path).err()] {
            assert_eq!(error.unwrap().kind, ErrorKind::NotSupported);
        }
    }
}
