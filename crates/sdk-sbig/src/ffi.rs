// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016-2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/SDK/CameraSDKs/SBIGSDK/SbigSharp.cs

//! The SBIG Universal Driver C ABI. All unsafe code of this crate lives here.
//!
//! The driver has one entry point taking a command number, an input and an output structure.
//! The C declarations use `unsigned long`, hence [`c_ulong`]: 4 bytes on Windows, 8 on 64-bit
//! Linux and macOS.

#![allow(
    unsafe_code,
    reason = "Vendor ABI declarations and the calls through them."
)]

use std::ffi::{c_ulong, c_void};
use std::path::Path;

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_sdk_zwo::Library;

pub(crate) const CC_START_EXPOSURE: u16 = 1;
pub(crate) const CC_END_EXPOSURE: u16 = 2;
pub(crate) const CC_READOUT_LINE: u16 = 3;
pub(crate) const CC_QUERY_TEMPERATURE_STATUS: u16 = 6;
pub(crate) const CC_ESTABLISH_LINK: u16 = 9;
pub(crate) const CC_GET_CCD_INFO: u16 = 11;
pub(crate) const CC_QUERY_COMMAND_STATUS: u16 = 12;
pub(crate) const CC_OPEN_DRIVER: u16 = 17;
pub(crate) const CC_CLOSE_DRIVER: u16 = 18;
pub(crate) const CC_END_READOUT: u16 = 25;
pub(crate) const CC_OPEN_DEVICE: u16 = 27;
pub(crate) const CC_CLOSE_DEVICE: u16 = 28;
pub(crate) const CC_GET_DRIVER_HANDLE: u16 = 33;
pub(crate) const CC_SET_DRIVER_HANDLE: u16 = 34;
pub(crate) const CC_START_READOUT: u16 = 35;
pub(crate) const CC_QUERY_USB: u16 = 40;
pub(crate) const CC_CFW: u16 = 43;
pub(crate) const CC_START_EXPOSURE2: u16 = 50;
pub(crate) const CC_SET_TEMPERATURE_REGULATION2: u16 = 51;

/// No driver instance.
pub(crate) const NO_HANDLE: i16 = -1;
/// Device type of the first USB camera; the others follow.
pub(crate) const DEV_USB1: u16 = 0x7F02;
pub(crate) const USB_SLOTS: u16 = 8;
pub(crate) const NO_CAMERA: u16 = 0xFFFF;

/// The imaging sensor. The tracking sensors are not used.
pub(crate) const CCD_IMAGING: u16 = 0;

pub(crate) const INFO_IMAGING: u16 = 0;
pub(crate) const INFO_CAMERA: u16 = 2;
pub(crate) const INFO_ADC: u16 = 3;
pub(crate) const INFO_CAPABILITIES: u16 = 4;
pub(crate) const INFO_BITS: u16 = 6;

pub(crate) const SHUTTER_OPEN: u16 = 1;
pub(crate) const SHUTTER_CLOSE: u16 = 2;

pub(crate) const REGULATION_OFF: u16 = 0;
pub(crate) const REGULATION_ON: u16 = 1;
pub(crate) const REGULATION_FREEZE: u16 = 3;
pub(crate) const REGULATION_UNFREEZE: u16 = 4;
const TEMP_STATUS_ADVANCED2: u16 = 2;

pub(crate) const CFW_QUERY: u16 = 0;
pub(crate) const CFW_GOTO: u16 = 1;
pub(crate) const CFW_GET_INFO: u16 = 3;
const CFW_AUTO: u16 = 6;
pub(crate) const CFW_UNKNOWN_MODEL: u16 = 0;
pub(crate) const CFW_IDLE: u16 = 1;
pub(crate) const CFW_BUSY: u16 = 2;

/// Entries of the readout mode table.
pub(crate) const READOUT_MODES: usize = 20;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct StartExposureParams {
    pub(crate) ccd: u16,
    /// Hundredths of a second in the lower 24 bits.
    pub(crate) exposure_time: c_ulong,
    pub(crate) abg_state: u16,
    pub(crate) open_shutter: u16,
    pub(crate) readout_mode: u16,
    pub(crate) top: u16,
    pub(crate) left: u16,
    pub(crate) height: u16,
    pub(crate) width: u16,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct StartReadoutParams {
    pub(crate) ccd: u16,
    pub(crate) readout_mode: u16,
    pub(crate) top: u16,
    pub(crate) left: u16,
    pub(crate) height: u16,
    pub(crate) width: u16,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct ReadoutLineParams {
    pub(crate) ccd: u16,
    pub(crate) readout_mode: u16,
    pub(crate) pixel_start: u16,
    pub(crate) pixel_length: u16,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct TemperatureStatus {
    pub(crate) cooling_enabled: u16,
    pub(crate) fan_enabled: u16,
    pub(crate) ccd_setpoint: f64,
    pub(crate) imaging_temperature: f64,
    pub(crate) tracking_temperature: f64,
    pub(crate) external_temperature: f64,
    pub(crate) ambient_temperature: f64,
    /// Percent.
    pub(crate) imaging_power: f64,
    pub(crate) tracking_power: f64,
    pub(crate) external_power: f64,
    pub(crate) heatsink_temperature: f64,
    pub(crate) fan_power: f64,
    pub(crate) fan_speed: f64,
    pub(crate) tracking_setpoint: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct RegulationParams {
    state: u16,
    setpoint: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct OpenDeviceParams {
    device_type: u16,
    lpt_base_address: u16,
    ip_address: c_ulong,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct UsbInfo {
    pub(crate) camera_found: u16,
    pub(crate) camera_type: u16,
    pub(crate) name: [u8; 64],
    pub(crate) serial: [u8; 10],
}

impl UsbInfo {
    pub(crate) const EMPTY: Self = Self {
        camera_found: 0,
        camera_type: 0,
        name: [0; 64],
        serial: [0; 10],
    };
}

#[repr(C)]
#[derive(Clone, Copy)]
struct UsbResults {
    cameras_found: u16,
    devices: [UsbInfo; USB_SLOTS as usize],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct ReadoutInfo {
    pub(crate) mode: u16,
    pub(crate) width: u16,
    pub(crate) height: u16,
    /// Electrons per ADU times 100, binary coded decimal.
    pub(crate) gain: u16,
    /// Micrometres times 100, binary coded decimal.
    pub(crate) pixel_width: c_ulong,
    pub(crate) pixel_height: c_ulong,
}

/// Result of information requests 0 and 1.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct CcdInfo {
    pub(crate) firmware_version: u16,
    pub(crate) camera_type: u16,
    pub(crate) name: [u8; 64],
    pub(crate) readout_mode_count: u16,
    pub(crate) readout: [ReadoutInfo; READOUT_MODES],
}

impl CcdInfo {
    pub(crate) fn empty() -> Self {
        Self {
            firmware_version: 0,
            camera_type: 0,
            name: [0; 64],
            readout_mode_count: 0,
            readout: [ReadoutInfo::default(); READOUT_MODES],
        }
    }
}

/// Result of information request 2.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct CameraInfo {
    pub(crate) bad_columns: u16,
    pub(crate) columns: [u16; 4],
    pub(crate) imaging_abg: u16,
    pub(crate) serial: [u8; 10],
}

/// Result of information request 3.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct AdcInfo {
    /// 1 is 12 bits, 2 is 16 bits.
    pub(crate) a2d_size: u16,
    pub(crate) filter_type: u16,
}

/// Result of information requests 4 and 5.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct Capabilities {
    pub(crate) bits: u16,
    pub(crate) dump_extra: u16,
}

/// Result of information request 6.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct CameraBits {
    /// Bit 1: mechanical shutter.
    pub(crate) camera: c_ulong,
    /// Bit 0: colour; bit 1: `TrueSense` matrix instead of Bayer.
    pub(crate) ccd: c_ulong,
    pub(crate) extra: c_ulong,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CfwParams {
    model: u16,
    command: u16,
    param1: c_ulong,
    param2: c_ulong,
    out_length: u16,
    out_pointer: *mut c_void,
    in_length: u16,
    in_pointer: *mut c_void,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct CfwResult {
    pub(crate) model: u16,
    /// One-based; 0 is unknown.
    pub(crate) position: u16,
    pub(crate) status: u16,
    pub(crate) error: u16,
    pub(crate) result1: c_ulong,
    /// Number of slots for [`CFW_GET_INFO`].
    pub(crate) result2: c_ulong,
}

/// The driver commands used. All device commands act on the current driver instance.
pub(crate) trait Api {
    fn driver_handle(&self) -> DeviceResult<i16>;
    fn set_driver_handle(&self, handle: i16) -> DeviceResult<()>;
    fn open_driver(&self) -> DeviceResult<()>;
    fn close_driver(&self) -> DeviceResult<()>;
    fn open_device(&self, device_type: u16) -> DeviceResult<()>;
    fn close_device(&self) -> DeviceResult<()>;
    /// Returns the camera type.
    fn establish_link(&self) -> DeviceResult<u16>;
    fn query_usb(&self) -> DeviceResult<Vec<UsbInfo>>;
    fn ccd_info(&self) -> DeviceResult<CcdInfo>;
    fn camera_info(&self) -> DeviceResult<CameraInfo>;
    fn adc_info(&self) -> DeviceResult<AdcInfo>;
    fn capabilities(&self) -> DeviceResult<Capabilities>;
    fn camera_bits(&self) -> DeviceResult<CameraBits>;
    fn start_exposure(&self, params: StartExposureParams) -> DeviceResult<()>;
    fn end_exposure(&self) -> DeviceResult<()>;
    /// State bits of the running exposure command.
    fn exposure_status(&self) -> DeviceResult<u16>;
    fn start_readout(&self, params: StartReadoutParams) -> DeviceResult<()>;
    /// Reads the next line; `out` is exactly the line.
    fn readout_line(&self, params: ReadoutLineParams, out: &mut [u16]) -> DeviceResult<()>;
    fn end_readout(&self, params: StartReadoutParams) -> DeviceResult<()>;
    fn temperature(&self) -> DeviceResult<TemperatureStatus>;
    fn regulate(&self, state: u16, celsius: f64) -> DeviceResult<()>;
    fn filter_wheel(&self, command: u16, param: u16) -> DeviceResult<CfwResult>;
}

/// Maps a driver error code.
pub(crate) fn check(action: &str, code: u16) -> DeviceResult<()> {
    let (kind, text) = match code {
        0 => return Ok(()),
        1 => (ErrorKind::Disconnected, "camera not found"),
        2 => (ErrorKind::Busy, "exposure in progress"),
        3 => (ErrorKind::Conflict, "no exposure in progress"),
        4 | 5 | 30 => (ErrorKind::NotSupported, "command not supported"),
        6 => (ErrorKind::InvalidArgument, "bad parameter"),
        7 | 8 => (ErrorKind::Disconnected, "communication timeout"),
        9..=12 => (ErrorKind::Driver, "communication error"),
        13 => (ErrorKind::Timeout, "A/D converter timeout"),
        17 => (ErrorKind::Driver, "shutter error"),
        20 => (ErrorKind::Driver, "driver not open"),
        22 => (ErrorKind::Busy, "device used by another application"),
        27 => (ErrorKind::Disconnected, "device not found"),
        28 => (ErrorKind::Disconnected, "device not open"),
        35 => (ErrorKind::Driver, "filter wheel error"),
        _ => (ErrorKind::Driver, "driver error"),
    };
    Err(DeviceError::new(
        kind,
        format!("SBIG driver could not {action}: {text} (code {code})"),
    ))
}

/// Cuts a buffer at its first NUL.
pub(crate) fn text(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).trim().to_owned()
}

/// `SBIGUnivDrvCommand`.
type Command = unsafe extern "system" fn(u16, *mut c_void, *mut c_void) -> u16;

pub(crate) struct Sdk {
    _library: Library,
    command: Command,
}

impl Sdk {
    pub(crate) fn load(path: &Path) -> DeviceResult<Self> {
        let library = Library::load(path)?;
        // SAFETY: the signature is the one declared in the source, and `_library` keeps the
        // code loaded as long as the pointer lives.
        let command = unsafe { library.resolve(c"SBIGUnivDrvCommand")? };
        Ok(Self {
            _library: library,
            command,
        })
    }

    /// # Safety
    ///
    /// `params` and `results` must be null or point to the structures `command` expects.
    unsafe fn raw(
        &self,
        action: &str,
        command: u16,
        params: *mut c_void,
        results: *mut c_void,
    ) -> DeviceResult<()> {
        // SAFETY: the caller guarantees the pointers; the library is loaded.
        check(action, unsafe { (self.command)(command, params, results) })
    }

    fn plain(&self, action: &str, command: u16) -> DeviceResult<()> {
        // SAFETY: the command takes neither input nor output.
        unsafe { self.raw(action, command, std::ptr::null_mut(), std::ptr::null_mut()) }
    }

    fn input<P>(&self, action: &str, command: u16, mut params: P) -> DeviceResult<()> {
        // SAFETY: each caller passes the structure belonging to its command.
        unsafe {
            self.raw(
                action,
                command,
                (&raw mut params).cast(),
                std::ptr::null_mut(),
            )
        }
    }

    fn exchange<P, R>(
        &self,
        action: &str,
        command: u16,
        mut params: P,
        results: &mut R,
    ) -> DeviceResult<()> {
        // SAFETY: each caller passes the structures belonging to its command.
        unsafe {
            self.raw(
                action,
                command,
                (&raw mut params).cast(),
                std::ptr::from_mut(results).cast(),
            )
        }
    }

    fn info<R>(&self, request: u16, mut results: R) -> DeviceResult<R> {
        self.exchange(
            "read the camera information",
            CC_GET_CCD_INFO,
            request,
            &mut results,
        )?;
        Ok(results)
    }
}

impl Api for Sdk {
    fn driver_handle(&self) -> DeviceResult<i16> {
        let mut handle = NO_HANDLE;
        // SAFETY: the command writes one short and reads nothing.
        unsafe {
            self.raw(
                "read the driver handle",
                CC_GET_DRIVER_HANDLE,
                std::ptr::null_mut(),
                (&raw mut handle).cast(),
            )
        }?;
        Ok(handle)
    }

    fn set_driver_handle(&self, handle: i16) -> DeviceResult<()> {
        self.input("select the driver handle", CC_SET_DRIVER_HANDLE, handle)
    }

    fn open_driver(&self) -> DeviceResult<()> {
        self.plain("open the driver", CC_OPEN_DRIVER)
    }

    fn close_driver(&self) -> DeviceResult<()> {
        self.plain("close the driver", CC_CLOSE_DRIVER)
    }

    fn open_device(&self, device_type: u16) -> DeviceResult<()> {
        let params = OpenDeviceParams {
            device_type,
            lpt_base_address: 0,
            ip_address: 0,
        };
        self.input("open the device", CC_OPEN_DEVICE, params)
    }

    fn close_device(&self) -> DeviceResult<()> {
        self.plain("close the device", CC_CLOSE_DEVICE)
    }

    fn establish_link(&self) -> DeviceResult<u16> {
        let mut camera_type = NO_CAMERA;
        self.exchange(
            "establish the link",
            CC_ESTABLISH_LINK,
            0u16,
            &mut camera_type,
        )?;
        Ok(camera_type)
    }

    fn query_usb(&self) -> DeviceResult<Vec<UsbInfo>> {
        let mut results = UsbResults {
            cameras_found: 0,
            devices: [UsbInfo::EMPTY; USB_SLOTS as usize],
        };
        // SAFETY: the command writes the USB result structure and reads nothing.
        unsafe {
            self.raw(
                "list the USB cameras",
                CC_QUERY_USB,
                std::ptr::null_mut(),
                (&raw mut results).cast(),
            )
        }?;
        let count = usize::from(results.cameras_found.min(USB_SLOTS));
        Ok(results.devices[..count].to_vec())
    }

    fn ccd_info(&self) -> DeviceResult<CcdInfo> {
        self.info(INFO_IMAGING, CcdInfo::empty())
    }

    fn camera_info(&self) -> DeviceResult<CameraInfo> {
        self.info(INFO_CAMERA, CameraInfo::default())
    }

    fn adc_info(&self) -> DeviceResult<AdcInfo> {
        self.info(INFO_ADC, AdcInfo::default())
    }

    fn capabilities(&self) -> DeviceResult<Capabilities> {
        self.info(INFO_CAPABILITIES, Capabilities::default())
    }

    fn camera_bits(&self) -> DeviceResult<CameraBits> {
        self.info(INFO_BITS, CameraBits::default())
    }

    fn start_exposure(&self, params: StartExposureParams) -> DeviceResult<()> {
        self.input("start the exposure", CC_START_EXPOSURE2, params)
    }

    fn end_exposure(&self) -> DeviceResult<()> {
        self.input("end the exposure", CC_END_EXPOSURE, CCD_IMAGING)
    }

    fn exposure_status(&self) -> DeviceResult<u16> {
        let mut status = 0u16;
        self.exchange(
            "read the exposure state",
            CC_QUERY_COMMAND_STATUS,
            CC_START_EXPOSURE,
            &mut status,
        )?;
        Ok(status)
    }

    fn start_readout(&self, params: StartReadoutParams) -> DeviceResult<()> {
        self.input("start the readout", CC_START_READOUT, params)
    }

    fn readout_line(&self, mut params: ReadoutLineParams, out: &mut [u16]) -> DeviceResult<()> {
        if out.len() != usize::from(params.pixel_length) {
            return Err(DeviceError::invalid(
                "SBIG line buffer has the wrong length",
            ));
        }
        // SAFETY: the driver writes `pixel_length` 16-bit values, checked to fit `out`.
        unsafe {
            self.raw(
                "read a line",
                CC_READOUT_LINE,
                (&raw mut params).cast(),
                out.as_mut_ptr().cast(),
            )
        }
    }

    fn end_readout(&self, params: StartReadoutParams) -> DeviceResult<()> {
        // The command reads only the leading sensor number, as in the source.
        self.input("end the readout", CC_END_READOUT, params)
    }

    fn temperature(&self) -> DeviceResult<TemperatureStatus> {
        let mut status = TemperatureStatus::default();
        self.exchange(
            "read the temperature",
            CC_QUERY_TEMPERATURE_STATUS,
            TEMP_STATUS_ADVANCED2,
            &mut status,
        )?;
        Ok(status)
    }

    fn regulate(&self, state: u16, celsius: f64) -> DeviceResult<()> {
        let params = RegulationParams {
            state,
            setpoint: celsius,
        };
        self.input(
            "set the temperature regulation",
            CC_SET_TEMPERATURE_REGULATION2,
            params,
        )
    }

    fn filter_wheel(&self, command: u16, param: u16) -> DeviceResult<CfwResult> {
        let params = CfwParams {
            model: CFW_AUTO,
            command,
            param1: c_ulong::from(param),
            param2: 0,
            out_length: 0,
            out_pointer: std::ptr::null_mut(),
            in_length: 0,
            in_pointer: std::ptr::null_mut(),
        };
        let mut result = CfwResult::default();
        self.exchange("command the filter wheel", CC_CFW, params, &mut result)?;
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use std::mem::{offset_of, size_of};

    use super::*;

    /// Sizes against the C# declarations (natural alignment, `Pack = 8`), for both sizes of
    /// `unsigned long`.
    #[test]
    fn structures_have_the_declared_layout() {
        let lp64 = size_of::<c_ulong>() == 8;
        let pick = |windows: usize, unix: usize| if lp64 { unix } else { windows };
        assert_eq!(size_of::<StartExposureParams>(), pick(24, 32));
        assert_eq!(offset_of!(StartExposureParams, abg_state), pick(8, 16));
        assert_eq!(size_of::<StartReadoutParams>(), 12);
        assert_eq!(size_of::<ReadoutLineParams>(), 8);
        assert_eq!(size_of::<TemperatureStatus>(), 104);
        assert_eq!(offset_of!(TemperatureStatus, ccd_setpoint), 8);
        assert_eq!(size_of::<RegulationParams>(), 16);
        assert_eq!(offset_of!(RegulationParams, setpoint), 8);
        assert_eq!(size_of::<OpenDeviceParams>(), pick(8, 16));
        assert_eq!(size_of::<UsbInfo>(), 78);
        assert_eq!(size_of::<UsbResults>(), 626);
        assert_eq!(size_of::<ReadoutInfo>(), pick(16, 24));
        assert_eq!(offset_of!(CcdInfo, readout_mode_count), 68);
        assert_eq!(offset_of!(CcdInfo, readout), 72);
        assert_eq!(size_of::<CcdInfo>(), pick(392, 552));
        assert_eq!(size_of::<CameraInfo>(), 22);
        assert_eq!(offset_of!(CameraInfo, serial), 12);
        assert_eq!(size_of::<AdcInfo>(), 4);
        assert_eq!(size_of::<Capabilities>(), 4);
        assert_eq!(size_of::<CameraBits>(), pick(12, 24));
        assert_eq!(size_of::<CfwParams>(), pick(40, 56));
        assert_eq!(offset_of!(CfwParams, out_pointer), pick(16, 32));
        assert_eq!(size_of::<CfwResult>(), pick(16, 24));
    }
}
