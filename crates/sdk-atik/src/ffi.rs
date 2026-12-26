// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016-2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/SDK/CameraSDKs/AtikSDK/AtikCameraDll.cs

//! The Artemis (Atik) C ABI. All unsafe code of this crate lives here.
//!
//! The exports are `cdecl`. The source declares `ArtemisEFWIsPresent` as `stdcall`, which only
//! differs on 32-bit Windows; 64-bit is the only target. C `bool` results are read as their low
//! byte, which is right for both a one-byte `bool` and a four-byte `BOOL`.

#![allow(
    unsafe_code,
    reason = "Vendor ABI declarations and the calls through them."
)]

use std::ffi::c_void;
use std::path::Path;
use std::ptr::NonNull;

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_sdk_zwo::Library;

/// Camera flag: mechanical shutter.
pub(crate) const FLAG_SHUTTER: i32 = 0x10;
/// Camera flag: window (dew) heater.
pub(crate) const FLAG_HEATER: i32 = 0x80;
/// Camera flag: preview ("fast") readout.
pub(crate) const FLAG_PREVIEW: i32 = 0x4;
/// Camera flag: internal filter wheel.
pub(crate) const FLAG_WHEEL: i32 = 0x400;

/// Cooling flag: the camera has a cooler.
pub(crate) const COOL_HAS: i32 = 0x1;
/// Cooling flag: a set point can be given.
pub(crate) const COOL_SETPOINT: i32 = 0x10;
/// Cooling flag: warming up.
pub(crate) const COOL_WARMING: i32 = 0x20;
/// Cooling flag: the cooler is on.
pub(crate) const COOL_ON: i32 = 0x40;

/// Camera state: ready for an exposure.
pub(crate) const STATE_IDLE: i32 = 0;
/// Camera state: something went wrong.
pub(crate) const STATE_ERROR: i32 = -1;

/// `ARTEMISCOLOURTYPE`: a Bayer matrix.
pub(crate) const COLOUR_RGGB: i32 = 2;

/// Camera specific option ids.
pub(crate) const OPT_PRESET_MODE: u16 = 1;
pub(crate) const OPT_PRESET_LOW: u16 = 2;
pub(crate) const OPT_PRESET_MEDIUM: u16 = 3;
pub(crate) const OPT_PRESET_HIGH: u16 = 4;
pub(crate) const OPT_CUSTOM_GAIN: u16 = 5;
pub(crate) const OPT_CUSTOM_OFFSET: u16 = 6;
pub(crate) const OPT_BIT_SEND_MODE: u16 = 15;

/// Larger than the vendor's 40-byte strings, so a longer write stays inside.
const TEXT_LEN: usize = 256;

/// `ARTEMISPROPERTIES`. The source reserves 188 bytes for the 108 bytes of declared fields.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct Properties {
    pub(crate) protocol: i32,
    pub(crate) width: i32,
    pub(crate) height: i32,
    pub(crate) pixel_x_um: f32,
    pub(crate) pixel_y_um: f32,
    pub(crate) ccd_flags: i32,
    pub(crate) camera_flags: i32,
    pub(crate) description: [u8; 40],
    pub(crate) manufacturer: [u8; 40],
    pub(crate) reserved: [u8; 80],
}

impl Default for Properties {
    fn default() -> Self {
        Self {
            protocol: 0,
            width: 0,
            height: 0,
            pixel_x_um: 0.0,
            pixel_y_um: 0.0,
            ccd_flags: 0,
            camera_flags: 0,
            description: [0; 40],
            manufacturer: [0; 40],
            reserved: [0; 80],
        }
    }
}

/// An open camera or filter wheel (`ArtemisHandle`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Handle(pub(crate) usize);

/// Result of `ArtemisCoolingInfo`.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Cooling {
    pub(crate) flags: i32,
    /// Power, 0 to 255.
    pub(crate) level: i32,
    /// Set point in 1/100 degree Celsius.
    pub(crate) set_point: i32,
}

/// Result of `ArtemisFilterWheelInfo`.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct InternalWheel {
    pub(crate) slots: i32,
    pub(crate) moving: bool,
    pub(crate) position: i32,
}

/// The calls of the vendor library.
pub(crate) trait Api {
    /// Refreshes the device list.
    fn refresh(&self);
    fn present(&self, index: i32) -> bool;
    fn is_camera(&self, index: i32) -> bool;
    fn in_use(&self, index: i32) -> bool;
    fn name(&self, index: i32) -> String;
    fn serial(&self, index: i32) -> String;
    fn connect(&self, index: i32) -> DeviceResult<Handle>;
    fn disconnect(&self, camera: Handle);
    fn is_connected(&self, camera: Handle) -> bool;
    fn properties(&self, camera: Handle) -> DeviceResult<Properties>;
    /// Colour type and Bayer offset.
    fn colour(&self, camera: Handle) -> DeviceResult<(i32, i32, i32)>;
    fn max_bin(&self, camera: Handle) -> DeviceResult<(i32, i32)>;
    fn set_bin(&self, camera: Handle, bin: i32) -> DeviceResult<()>;
    /// Sub-frame in unbinned pixels.
    fn set_subframe(&self, camera: Handle, x: i32, y: i32, w: i32, h: i32) -> DeviceResult<()>;
    fn set_dark(&self, camera: Handle, dark: bool) -> DeviceResult<()>;
    fn set_amplifier(&self, camera: Handle, on: bool) -> DeviceResult<()>;
    fn set_preview(&self, camera: Handle, on: bool) -> DeviceResult<()>;
    fn start(&self, camera: Handle, seconds: f32) -> DeviceResult<()>;
    fn abort(&self, camera: Handle) -> DeviceResult<()>;
    fn state(&self, camera: Handle) -> i32;
    fn image_ready(&self, camera: Handle) -> bool;
    /// Binned width and height of the image.
    fn image_size(&self, camera: Handle) -> DeviceResult<(i32, i32)>;
    /// Copies the image; `out` must hold exactly `width * height` of [`Api::image_size`].
    fn read_image(&self, camera: Handle, out: &mut [u16]) -> DeviceResult<()>;
    fn cooling(&self, camera: Handle) -> DeviceResult<Cooling>;
    /// Sensor 0 returns the number of sensors, others 1/100 degree Celsius.
    fn temperature(&self, camera: Handle, sensor: i32) -> DeviceResult<i32>;
    fn set_cooling(&self, camera: Handle, set_point: i32) -> DeviceResult<()>;
    fn warm_up(&self, camera: Handle) -> DeviceResult<()>;
    fn set_window_heater(&self, camera: Handle, power: i32) -> DeviceResult<()>;
    fn has_option(&self, camera: Handle, option: u16) -> bool;
    fn get_option(&self, camera: Handle, option: u16, data: &mut [u8]) -> DeviceResult<()>;
    fn set_option(&self, camera: Handle, option: u16, data: &[u8]) -> DeviceResult<()>;

    fn internal_wheel(&self, camera: Handle) -> DeviceResult<InternalWheel>;
    fn move_internal_wheel(&self, camera: Handle, position: i32) -> DeviceResult<()>;

    fn efw_present(&self, index: i32) -> bool;
    /// Type and serial number of an EFW.
    fn efw_device(&self, index: i32) -> DeviceResult<(i32, String)>;
    fn efw_details(&self, wheel: Handle) -> DeviceResult<(i32, String)>;
    fn efw_connect(&self, index: i32) -> DeviceResult<Handle>;
    fn efw_disconnect(&self, wheel: Handle);
    fn efw_is_connected(&self, wheel: Handle) -> bool;
    fn efw_slots(&self, wheel: Handle) -> DeviceResult<i32>;
    /// Position and whether the wheel moves.
    fn efw_position(&self, wheel: Handle) -> DeviceResult<(i32, bool)>;
    fn efw_move(&self, wheel: Handle, position: i32) -> DeviceResult<()>;
}

/// Maps an `ArtemisErrorCode`.
pub(crate) fn check(action: &str, code: i32) -> DeviceResult<()> {
    let (kind, text) = match code {
        0 => return Ok(()),
        1 => (ErrorKind::InvalidArgument, "invalid parameter"),
        2 => (ErrorKind::Disconnected, "not connected"),
        3 => (ErrorKind::NotSupported, "not implemented"),
        4 => (ErrorKind::Timeout, "no response"),
        5 => (ErrorKind::NotSupported, "not available on this device"),
        6 => (ErrorKind::Driver, "not initialised"),
        7 => (ErrorKind::Driver, "operation failed"),
        8 => (ErrorKind::Driver, "invalid password"),
        _ => (ErrorKind::Driver, "SDK error"),
    };
    Err(DeviceError::new(
        kind,
        format!("Atik SDK could not {action}: {text} (code {code})"),
    ))
}

pub(crate) fn text(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).trim().to_owned()
}

type Raw = *mut c_void;
type Query = unsafe extern "C" fn(i32) -> u8;
type Count = unsafe extern "C" fn() -> i32;
type ReadText = unsafe extern "C" fn(i32, *mut u8) -> u8;
type Connect = unsafe extern "C" fn(i32) -> Raw;
type Flag = unsafe extern "C" fn(Raw) -> u8;
type Command = unsafe extern "C" fn(Raw) -> i32;
type Argument = unsafe extern "C" fn(Raw, i32) -> i32;
type ReadOne = unsafe extern "C" fn(Raw, *mut i32) -> i32;
type ReadTwo = unsafe extern "C" fn(Raw, *mut i32, *mut i32) -> i32;
type ReadFour = unsafe extern "C" fn(Raw, *mut i32, *mut i32, *mut i32, *mut i32) -> i32;
type ReadFive = unsafe extern "C" fn(Raw, *mut i32, *mut i32, *mut i32, *mut i32, *mut i32) -> i32;
type ReadSix =
    unsafe extern "C" fn(Raw, *mut i32, *mut i32, *mut i32, *mut i32, *mut i32, *mut i32) -> i32;

/// The loaded vendor library.
pub(crate) struct Sdk {
    _library: Library,
    refresh: Count,
    present: Query,
    is_camera: Query,
    in_use: Query,
    name: ReadText,
    serial: ReadText,
    connect: Connect,
    disconnect: Flag,
    is_connected: Flag,
    properties: unsafe extern "C" fn(Raw, *mut Properties) -> i32,
    colour: ReadFive,
    max_bin: ReadTwo,
    bin: unsafe extern "C" fn(Raw, i32, i32) -> i32,
    subframe: unsafe extern "C" fn(Raw, i32, i32, i32, i32) -> i32,
    dark: Argument,
    amplifier: Argument,
    preview: Argument,
    start: unsafe extern "C" fn(Raw, f32) -> i32,
    abort: Command,
    state: Command,
    image_ready: Flag,
    image_data: ReadSix,
    image_buffer: unsafe extern "C" fn(Raw) -> *const u16,
    cooling: ReadFive,
    temperature: unsafe extern "C" fn(Raw, i32, *mut i32) -> i32,
    set_cooling: Argument,
    warm_up: Command,
    heater: Argument,
    has_option: unsafe extern "C" fn(Raw, u16) -> u8,
    get_option: unsafe extern "C" fn(Raw, u16, *mut u8, i32, *mut i32) -> i32,
    set_option: unsafe extern "C" fn(Raw, u16, *mut u8, i32) -> i32,
    wheel_info: ReadFour,
    wheel_move: Argument,
    efw_present: Query,
    efw_device: unsafe extern "C" fn(i32, *mut i32, *mut u8) -> i32,
    efw_details: unsafe extern "C" fn(Raw, *mut i32, *mut u8) -> i32,
    efw_connect: Connect,
    efw_disconnect: Command,
    efw_is_connected: Flag,
    efw_slots: ReadOne,
    efw_position: ReadTwo,
    efw_move: Argument,
}

impl Sdk {
    pub(crate) fn load(path: &Path) -> DeviceResult<Self> {
        let library = Library::load(path)?;
        // SAFETY: every export is resolved with the signature of the Artemis headers as declared
        // by the source binding, and the library outlives the pointers in this struct.
        unsafe {
            Ok(Self {
                refresh: library.resolve(c"ArtemisRefreshDevicesCount")?,
                present: library.resolve(c"ArtemisDeviceIsPresent")?,
                is_camera: library.resolve(c"ArtemisDeviceIsCamera")?,
                in_use: library.resolve(c"ArtemisDeviceInUse")?,
                name: library.resolve(c"ArtemisDeviceName")?,
                serial: library.resolve(c"ArtemisDeviceSerial")?,
                connect: library.resolve(c"ArtemisConnect")?,
                disconnect: library.resolve(c"ArtemisDisconnect")?,
                is_connected: library.resolve(c"ArtemisIsConnected")?,
                properties: library.resolve(c"ArtemisProperties")?,
                colour: library.resolve(c"ArtemisColourProperties")?,
                max_bin: library.resolve(c"ArtemisGetMaxBin")?,
                bin: library.resolve(c"ArtemisBin")?,
                subframe: library.resolve(c"ArtemisSubframe")?,
                dark: library.resolve(c"ArtemisSetDarkMode")?,
                amplifier: library.resolve(c"ArtemisSetAmplifierSwitched")?,
                preview: library.resolve(c"ArtemisSetPreview")?,
                start: library.resolve(c"ArtemisStartExposure")?,
                abort: library.resolve(c"ArtemisAbortExposure")?,
                state: library.resolve(c"ArtemisCameraState")?,
                image_ready: library.resolve(c"ArtemisImageReady")?,
                image_data: library.resolve(c"ArtemisGetImageData")?,
                image_buffer: library.resolve(c"ArtemisImageBuffer")?,
                cooling: library.resolve(c"ArtemisCoolingInfo")?,
                temperature: library.resolve(c"ArtemisTemperatureSensorInfo")?,
                set_cooling: library.resolve(c"ArtemisSetCooling")?,
                warm_up: library.resolve(c"ArtemisCoolerWarmUp")?,
                heater: library.resolve(c"ArtemisSetWindowHeaterPower")?,
                has_option: library.resolve(c"ArtemisHasCameraSpecificOption")?,
                get_option: library.resolve(c"ArtemisCameraSpecificOptionGetData")?,
                set_option: library.resolve(c"ArtemisCameraSpecificOptionSetData")?,
                wheel_info: library.resolve(c"ArtemisFilterWheelInfo")?,
                wheel_move: library.resolve(c"ArtemisFilterWheelMove")?,
                efw_present: library.resolve(c"ArtemisEFWIsPresent")?,
                efw_device: library.resolve(c"ArtemisEFWGetDeviceDetails")?,
                efw_details: library.resolve(c"ArtemisEFWGetDetails")?,
                efw_connect: library.resolve(c"ArtemisEFWConnect")?,
                efw_disconnect: library.resolve(c"ArtemisEFWDisconnect")?,
                efw_is_connected: library.resolve(c"ArtemisEFWIsConnected")?,
                efw_slots: library.resolve(c"ArtemisEFWNmrPosition")?,
                efw_position: library.resolve(c"ArtemisEFWGetPosition")?,
                efw_move: library.resolve(c"ArtemisEFWSetPosition")?,
                _library: library,
            })
        }
    }

    fn read_text(function: ReadText, index: i32) -> String {
        let mut buffer = [0u8; TEXT_LEN];
        // SAFETY: the buffer is writable and larger than the vendor's 40-byte strings.
        if unsafe { function(index, buffer.as_mut_ptr()) } == 0 {
            return String::new();
        }
        text(&buffer)
    }

    fn opened(pointer: Raw, what: &str) -> DeviceResult<Handle> {
        NonNull::new(pointer)
            .map(|p| Handle(p.as_ptr() as usize))
            .ok_or_else(|| {
                DeviceError::new(
                    ErrorKind::Driver,
                    format!("Atik SDK could not connect to the {what}; it may be in use"),
                )
            })
    }

    fn argument(action: &str, function: Argument, handle: Handle, value: i32) -> DeviceResult<()> {
        // SAFETY: the handle is open in this library and the export takes one int.
        check(action, unsafe { function(raw(handle), value) })
    }
}

fn raw(handle: Handle) -> Raw {
    handle.0 as Raw
}

impl Api for Sdk {
    fn refresh(&self) {
        // SAFETY: no arguments.
        unsafe { (self.refresh)() };
    }
    fn present(&self, index: i32) -> bool {
        // SAFETY: takes a device index; any value is answered.
        unsafe { (self.present)(index) != 0 }
    }
    fn is_camera(&self, index: i32) -> bool {
        // SAFETY: takes a device index; any value is answered.
        unsafe { (self.is_camera)(index) != 0 }
    }
    fn in_use(&self, index: i32) -> bool {
        // SAFETY: takes a device index; any value is answered.
        unsafe { (self.in_use)(index) != 0 }
    }
    fn name(&self, index: i32) -> String {
        Self::read_text(self.name, index)
    }
    fn serial(&self, index: i32) -> String {
        Self::read_text(self.serial, index)
    }
    fn connect(&self, index: i32) -> DeviceResult<Handle> {
        // SAFETY: takes a device index and returns a handle or null.
        Self::opened(unsafe { (self.connect)(index) }, "camera")
    }
    fn disconnect(&self, camera: Handle) {
        // SAFETY: the handle came from ArtemisConnect of this library.
        unsafe { (self.disconnect)(raw(camera)) };
    }
    fn is_connected(&self, camera: Handle) -> bool {
        // SAFETY: the handle came from this library.
        unsafe { (self.is_connected)(raw(camera)) != 0 }
    }
    fn properties(&self, camera: Handle) -> DeviceResult<Properties> {
        let mut properties = Properties::default();
        // SAFETY: the output has the 188 bytes the source binding allocates.
        check("read the camera properties", unsafe {
            (self.properties)(raw(camera), &raw mut properties)
        })?;
        Ok(properties)
    }
    fn colour(&self, camera: Handle) -> DeviceResult<(i32, i32, i32)> {
        let [mut kind, mut x, mut y, mut px, mut py] = [0; 5];
        // SAFETY: five int outputs.
        check("read the colour properties", unsafe {
            (self.colour)(
                raw(camera),
                &raw mut kind,
                &raw mut x,
                &raw mut y,
                &raw mut px,
                &raw mut py,
            )
        })?;
        Ok((kind, x, y))
    }
    fn max_bin(&self, camera: Handle) -> DeviceResult<(i32, i32)> {
        let [mut x, mut y] = [0; 2];
        // SAFETY: two int outputs.
        check("read the maximum binning", unsafe {
            (self.max_bin)(raw(camera), &raw mut x, &raw mut y)
        })?;
        Ok((x, y))
    }
    fn set_bin(&self, camera: Handle, bin: i32) -> DeviceResult<()> {
        // SAFETY: the handle is open; two int arguments.
        check("set the binning", unsafe {
            (self.bin)(raw(camera), bin, bin)
        })
    }
    fn set_subframe(&self, camera: Handle, x: i32, y: i32, w: i32, h: i32) -> DeviceResult<()> {
        // SAFETY: the handle is open; four int arguments.
        check("set the sub-frame", unsafe {
            (self.subframe)(raw(camera), x, y, w, h)
        })
    }
    fn set_dark(&self, camera: Handle, dark: bool) -> DeviceResult<()> {
        Self::argument("set the dark mode", self.dark, camera, i32::from(dark))
    }
    fn set_amplifier(&self, camera: Handle, on: bool) -> DeviceResult<()> {
        Self::argument(
            "switch the amplifier",
            self.amplifier,
            camera,
            i32::from(on),
        )
    }
    fn set_preview(&self, camera: Handle, on: bool) -> DeviceResult<()> {
        Self::argument("set the readout mode", self.preview, camera, i32::from(on))
    }
    fn start(&self, camera: Handle, seconds: f32) -> DeviceResult<()> {
        // SAFETY: the handle is open; one float argument.
        check("start the exposure", unsafe {
            (self.start)(raw(camera), seconds)
        })
    }
    fn abort(&self, camera: Handle) -> DeviceResult<()> {
        // SAFETY: the handle is open.
        check("abort the exposure", unsafe { (self.abort)(raw(camera)) })
    }
    fn state(&self, camera: Handle) -> i32 {
        // SAFETY: the handle is open; returns the state enum.
        unsafe { (self.state)(raw(camera)) }
    }
    fn image_ready(&self, camera: Handle) -> bool {
        // SAFETY: the handle is open.
        unsafe { (self.image_ready)(raw(camera)) != 0 }
    }
    fn image_size(&self, camera: Handle) -> DeviceResult<(i32, i32)> {
        let [mut x, mut y, mut w, mut h, mut bx, mut by] = [0; 6];
        // SAFETY: six int outputs.
        check("read the image size", unsafe {
            (self.image_data)(
                raw(camera),
                &raw mut x,
                &raw mut y,
                &raw mut w,
                &raw mut h,
                &raw mut bx,
                &raw mut by,
            )
        })?;
        Ok((w, h))
    }
    fn read_image(&self, camera: Handle, out: &mut [u16]) -> DeviceResult<()> {
        let (width, height) = self.image_size(camera)?;
        if usize::try_from(i64::from(width) * i64::from(height)).ok() != Some(out.len()) {
            return Err(DeviceError::new(
                ErrorKind::Driver,
                "Atik image size changed while reading",
            ));
        }
        // SAFETY: the handle is open.
        let buffer = unsafe { (self.image_buffer)(raw(camera)) };
        if buffer.is_null() {
            return Err(DeviceError::new(
                ErrorKind::Driver,
                "Atik SDK has no image buffer",
            ));
        }
        // SAFETY: the library's buffer holds width * height 16-bit values, which equals
        // out.len(); it stays valid until the next exposure, and only this thread starts one.
        unsafe { std::ptr::copy_nonoverlapping(buffer, out.as_mut_ptr(), out.len()) };
        Ok(())
    }
    fn cooling(&self, camera: Handle) -> DeviceResult<Cooling> {
        let [mut flags, mut level, mut min, mut max, mut set_point] = [0; 5];
        // SAFETY: five int outputs.
        check("read the cooling state", unsafe {
            (self.cooling)(
                raw(camera),
                &raw mut flags,
                &raw mut level,
                &raw mut min,
                &raw mut max,
                &raw mut set_point,
            )
        })?;
        Ok(Cooling {
            flags,
            level,
            set_point,
        })
    }
    fn temperature(&self, camera: Handle, sensor: i32) -> DeviceResult<i32> {
        let mut value = 0;
        // SAFETY: one int output.
        check("read the temperature", unsafe {
            (self.temperature)(raw(camera), sensor, &raw mut value)
        })?;
        Ok(value)
    }
    fn set_cooling(&self, camera: Handle, set_point: i32) -> DeviceResult<()> {
        Self::argument("set the temperature", self.set_cooling, camera, set_point)
    }
    fn warm_up(&self, camera: Handle) -> DeviceResult<()> {
        // SAFETY: the handle is open.
        check("warm the sensor up", unsafe { (self.warm_up)(raw(camera)) })
    }
    fn set_window_heater(&self, camera: Handle, power: i32) -> DeviceResult<()> {
        Self::argument("set the window heater", self.heater, camera, power)
    }
    fn has_option(&self, camera: Handle, option: u16) -> bool {
        // SAFETY: the handle is open; the option id is a 16-bit enum.
        unsafe { (self.has_option)(raw(camera), option) != 0 }
    }
    fn get_option(&self, camera: Handle, option: u16, data: &mut [u8]) -> DeviceResult<()> {
        let length = i32::try_from(data.len()).map_err(|_| DeviceError::invalid("option size"))?;
        let mut actual = 0;
        // SAFETY: data is writable for the length passed.
        check("read a camera option", unsafe {
            (self.get_option)(
                raw(camera),
                option,
                data.as_mut_ptr(),
                length,
                &raw mut actual,
            )
        })
    }
    fn set_option(&self, camera: Handle, option: u16, data: &[u8]) -> DeviceResult<()> {
        let mut copy = data.to_vec();
        let length = i32::try_from(copy.len()).map_err(|_| DeviceError::invalid("option size"))?;
        // SAFETY: the copy is readable (and writable) for the length passed.
        check("write a camera option", unsafe {
            (self.set_option)(raw(camera), option, copy.as_mut_ptr(), length)
        })
    }
    fn internal_wheel(&self, camera: Handle) -> DeviceResult<InternalWheel> {
        let [mut slots, mut moving, mut position, mut target] = [0; 4];
        // SAFETY: four int outputs.
        check("read the filter wheel", unsafe {
            (self.wheel_info)(
                raw(camera),
                &raw mut slots,
                &raw mut moving,
                &raw mut position,
                &raw mut target,
            )
        })?;
        Ok(InternalWheel {
            slots,
            moving: moving != 0,
            position,
        })
    }
    fn move_internal_wheel(&self, camera: Handle, position: i32) -> DeviceResult<()> {
        Self::argument("move the filter wheel", self.wheel_move, camera, position)
    }
    fn efw_present(&self, index: i32) -> bool {
        // SAFETY: takes a device index; any value is answered.
        unsafe { (self.efw_present)(index) != 0 }
    }
    fn efw_device(&self, index: i32) -> DeviceResult<(i32, String)> {
        let mut kind = 0;
        let mut serial = [0u8; TEXT_LEN];
        // SAFETY: one int and a text buffer; the source declares one char, a longer serial
        // string also fits.
        check("read the filter wheel details", unsafe {
            (self.efw_device)(index, &raw mut kind, serial.as_mut_ptr())
        })?;
        Ok((kind, text(&serial)))
    }
    fn efw_details(&self, wheel: Handle) -> DeviceResult<(i32, String)> {
        let mut kind = 0;
        let mut serial = [0u8; TEXT_LEN];
        // SAFETY: as in efw_device, for an open handle.
        check("read the filter wheel details", unsafe {
            (self.efw_details)(raw(wheel), &raw mut kind, serial.as_mut_ptr())
        })?;
        Ok((kind, text(&serial)))
    }
    fn efw_connect(&self, index: i32) -> DeviceResult<Handle> {
        // SAFETY: takes a device index and returns a handle or null.
        Self::opened(unsafe { (self.efw_connect)(index) }, "filter wheel")
    }
    fn efw_disconnect(&self, wheel: Handle) {
        // SAFETY: the handle came from ArtemisEFWConnect.
        let code = unsafe { (self.efw_disconnect)(raw(wheel)) };
        if let Err(error) = check("close the filter wheel", code) {
            tracing::debug!(%error, "Atik EFW close failed");
        }
    }
    fn efw_is_connected(&self, wheel: Handle) -> bool {
        // SAFETY: the handle came from this library.
        unsafe { (self.efw_is_connected)(raw(wheel)) != 0 }
    }
    fn efw_slots(&self, wheel: Handle) -> DeviceResult<i32> {
        let mut slots = 0;
        // SAFETY: one int output.
        check("read the slot count", unsafe {
            (self.efw_slots)(raw(wheel), &raw mut slots)
        })?;
        Ok(slots)
    }
    fn efw_position(&self, wheel: Handle) -> DeviceResult<(i32, bool)> {
        // `moving` is a C bool; a zeroed int holds it whether one or four bytes are written.
        let [mut position, mut moving] = [0; 2];
        // SAFETY: an int and storage large enough for a bool or BOOL.
        check("read the filter wheel position", unsafe {
            (self.efw_position)(raw(wheel), &raw mut position, &raw mut moving)
        })?;
        Ok((position, moving != 0))
    }
    fn efw_move(&self, wheel: Handle, position: i32) -> DeviceResult<()> {
        Self::argument("move the filter wheel", self.efw_move, wheel, position)
    }
}

#[cfg(test)]
mod tests {
    use std::mem::{offset_of, size_of};

    use super::*;

    #[test]
    fn properties_layout_matches_the_binding() {
        assert_eq!(size_of::<Properties>(), 188);
        assert_eq!(offset_of!(Properties, pixel_x_um), 12);
        assert_eq!(offset_of!(Properties, camera_flags), 24);
        assert_eq!(offset_of!(Properties, description), 28);
        assert_eq!(offset_of!(Properties, manufacturer), 68);
    }

    #[test]
    fn error_codes_map_to_kinds() {
        assert!(check("x", 0).is_ok());
        assert_eq!(check("x", 2).unwrap_err().kind, ErrorKind::Disconnected);
        assert_eq!(check("x", 4).unwrap_err().kind, ErrorKind::Timeout);
        assert_eq!(check("x", 99).unwrap_err().kind, ErrorKind::Driver);
    }
}
