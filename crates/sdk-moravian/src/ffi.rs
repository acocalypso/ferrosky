// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016-2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/SDK/CameraSDKs/MoravianSDK/Cxusb.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/SDK/CameraSDKs/MoravianSDK/Gxusb.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/SDK/CameraSDKs/MoravianSDK/Gxeth.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/SDK/CameraSDKs/MoravianSDK/IMoravianCameraSDK.cs

//! The Moravian camera driver C ABI. All unsafe code of this crate lives here.

#![allow(
    unsafe_code,
    reason = "Vendor ABI declarations and the calls through them."
)]

use std::cell::RefCell;
use std::path::Path;

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_sdk_zwo::Library;

use crate::Variant;

pub(crate) const BOOL_CONNECTED: u32 = 0;
pub(crate) const BOOL_SUBFRAME: u32 = 1;
pub(crate) const BOOL_READ_MODES: u32 = 2;
pub(crate) const BOOL_SHUTTER: u32 = 3;
pub(crate) const BOOL_COOLER: u32 = 4;
pub(crate) const BOOL_FILTERS: u32 = 6;
pub(crate) const BOOL_WINDOW_HEATING: u32 = 8;
pub(crate) const BOOL_GAIN: u32 = 13;
pub(crate) const BOOL_RGB: u32 = 128;
pub(crate) const BOOL_CMY: u32 = 129;
pub(crate) const BOOL_CMYG: u32 = 130;
pub(crate) const BOOL_DEBAYER_X_ODD: u32 = 131;
pub(crate) const BOOL_DEBAYER_Y_ODD: u32 = 132;

pub(crate) const INT_CHIP_W: u32 = 1;
pub(crate) const INT_CHIP_D: u32 = 2;
pub(crate) const INT_PIXEL_W: u32 = 3;
pub(crate) const INT_MAX_BINNING_X: u32 = 5;
pub(crate) const INT_MAX_BINNING_Y: u32 = 6;
pub(crate) const INT_FILTERS: u32 = 8;
/// Microseconds.
pub(crate) const INT_MIN_EXPOSURE: u32 = 9;
/// Milliseconds.
pub(crate) const INT_MAX_EXPOSURE: u32 = 10;
pub(crate) const INT_MAX_GAIN: u32 = 16;
pub(crate) const INT_MAX_PIXEL_VALUE: u32 = 17;

pub(crate) const STR_DESCRIPTION: u32 = 0;
pub(crate) const STR_SERIAL: u32 = 2;

pub(crate) const VALUE_CHIP_TEMPERATURE: u32 = 0;
pub(crate) const VALUE_POWER: u32 = 11;

/// Highest index of the text buffers handed to the library, as in the source.
const TEXT_HIGH: i32 = 255;
/// Twice the announced size, so a library that counts differently stays inside.
const TEXT_LEN: usize = 512;

/// A camera instance returned by `Initialize`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Handle(pub(crate) usize);

/// A sub-frame in binned pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Area {
    pub(crate) x: i32,
    pub(crate) y: i32,
    pub(crate) width: i32,
    pub(crate) height: i32,
}

/// The calls of one driver library. `false` results become errors with the library's text.
pub(crate) trait Api {
    fn enumerate(&self) -> Vec<u32>;
    fn initialize(&self, id: u32) -> Option<Handle>;
    fn release(&self, camera: Handle);
    fn boolean(&self, camera: Handle, index: u32) -> Option<bool>;
    fn integer(&self, camera: Handle, index: u32) -> Option<i32>;
    fn string(&self, camera: Handle, index: u32) -> Option<String>;
    fn value(&self, camera: Handle, index: u32) -> Option<f32>;
    fn read_mode(&self, camera: Handle, index: i32) -> Option<String>;
    fn filter(&self, camera: Handle, index: u32) -> Option<String>;
    fn set_read_mode(&self, camera: Handle, mode: i32) -> DeviceResult<()>;
    fn set_binning(&self, camera: Handle, bin: u32) -> DeviceResult<()>;
    fn set_gain(&self, camera: Handle, gain: u32);
    fn set_filter(&self, camera: Handle, index: u32) -> DeviceResult<()>;
    fn reinit_filter_wheel(&self, camera: Handle) -> DeviceResult<()>;
    fn set_temperature(&self, camera: Handle, celsius: f32);
    fn set_window_heating(&self, camera: Handle, on: bool) -> DeviceResult<()>;
    /// Camera-timed libraries (Cx USB, Gx Ethernet) only.
    fn start_exposure(
        &self,
        camera: Handle,
        seconds: f64,
        shutter: bool,
        area: Area,
    ) -> DeviceResult<()>;
    /// Camera-timed libraries only; `None` when the call fails.
    fn image_ready(&self, camera: Handle) -> Option<bool>;
    /// Camera-timed libraries only.
    fn read_image(&self, camera: Handle, out: &mut [u16]) -> DeviceResult<()>;
    /// Camera-timed libraries only.
    fn abort_exposure(&self, camera: Handle) -> DeviceResult<()>;
    /// Host-timed library (Gx USB) only.
    fn begin_exposure(&self, camera: Handle, shutter: bool) -> DeviceResult<()>;
    /// Host-timed library only; `discard` throws the image away.
    fn end_exposure(&self, camera: Handle, shutter: bool, discard: bool) -> DeviceResult<()>;
    /// Host-timed library only.
    fn get_image(&self, camera: Handle, area: Area, out: &mut [u16]) -> DeviceResult<()>;
}

type EnumCallback = unsafe extern "C" fn(u32);
type Enumerate = unsafe extern "C" fn(EnumCallback);
type Initialize = unsafe extern "C" fn(u32) -> usize;
type Release = unsafe extern "C" fn(usize);
/// Vendor `BOOLEAN` outputs are one byte; four zeroed bytes are offered in case one is wider.
type GetBoolean = unsafe extern "C" fn(usize, u32, *mut u32) -> u8;
type GetInteger = unsafe extern "C" fn(usize, u32, *mut i32) -> u8;
type GetString = unsafe extern "C" fn(usize, u32, i32, *mut u8) -> u8;
type GetValue = unsafe extern "C" fn(usize, u32, *mut f32) -> u8;
type ReadModes = unsafe extern "C" fn(usize, i32, i32, *mut u8) -> u8;
type Filters = unsafe extern "C" fn(usize, u32, i32, *mut u8, *mut u32) -> u8;
type SetInt = unsafe extern "C" fn(usize, i32) -> u8;
type SetBinning = unsafe extern "C" fn(usize, u32, u32) -> u8;
type SetGain = unsafe extern "C" fn(usize, u32);
type SetFilter = unsafe extern "C" fn(usize, u32) -> u8;
type Command = unsafe extern "C" fn(usize) -> u8;
type SetTemperature = unsafe extern "C" fn(usize, f32);
type SetBool = unsafe extern "C" fn(usize, u8) -> u8;
type LastError = unsafe extern "C" fn(usize, i32, *mut u8);
type StartExposure = unsafe extern "C" fn(usize, f64, u8, i32, i32, i32, i32) -> u8;
type ImageReady = unsafe extern "C" fn(usize, *mut u32) -> u8;
type ReadImage = unsafe extern "C" fn(usize, u32, *mut u16) -> u8;
type BeginExposure = unsafe extern "C" fn(usize, u8) -> u8;
type EndExposure = unsafe extern "C" fn(usize, u8, u8) -> u8;
type GetImage = unsafe extern "C" fn(usize, i32, i32, i32, i32, u32, *mut u16) -> u8;

/// The exposure exports, which differ between the libraries.
enum Exposing {
    Camera {
        start: StartExposure,
        ready: ImageReady,
        read: ReadImage,
        abort: SetBool,
    },
    Host {
        begin: BeginExposure,
        end: EndExposure,
        image: GetImage,
    },
}

pub(crate) struct Sdk {
    _library: Library,
    enumerate: Enumerate,
    initialize: Initialize,
    release: Release,
    get_boolean: GetBoolean,
    get_integer: GetInteger,
    get_string: GetString,
    get_value: GetValue,
    read_modes: ReadModes,
    filters: Filters,
    set_read_mode: SetInt,
    set_binning: SetBinning,
    set_gain: SetGain,
    set_filter: SetFilter,
    reinit_filter_wheel: Command,
    set_temperature: SetTemperature,
    set_window_heating: SetBool,
    last_error: LastError,
    exposing: Exposing,
}

thread_local! {
    /// Ids reported by the running `Enumerate` call of this thread.
    static FOUND: RefCell<Vec<u32>> = const { RefCell::new(Vec::new()) };
}

unsafe extern "C" fn collect(id: u32) {
    FOUND.with_borrow_mut(|found| {
        // Zero is no camera, as in the source.
        if id != 0 && found.len() < 64 && !found.contains(&id) {
            found.push(id);
        }
    });
}

/// Cuts a buffer at its first NUL.
pub(crate) fn text(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end])
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn byte_length(out: &[u16]) -> DeviceResult<u32> {
    u32::try_from(std::mem::size_of_val(out))
        .map_err(|_| DeviceError::invalid("Moravian frame too large"))
}

fn wrong_library() -> DeviceError {
    DeviceError::not_supported("this exposure call of the Moravian library")
}

impl Sdk {
    pub(crate) fn load(path: &Path, variant: Variant) -> DeviceResult<Self> {
        let library = Library::load(path)?;
        macro_rules! symbol {
            ($name:literal) => {
                // SAFETY: the field type is the export's signature as declared in the source,
                // and `_library` keeps the code loaded as long as the pointer lives.
                unsafe { library.resolve($name)? }
            };
        }
        let exposing = if variant.host_timed() {
            Exposing::Host {
                begin: symbol!(c"BeginExposure"),
                end: symbol!(c"EndExposure"),
                image: symbol!(c"GetImage"),
            }
        } else {
            Exposing::Camera {
                start: symbol!(c"StartExposure"),
                ready: symbol!(c"ImageReady"),
                read: symbol!(c"ReadImage"),
                abort: symbol!(c"AbortExposure"),
            }
        };
        Ok(Self {
            enumerate: symbol!(c"Enumerate"),
            initialize: symbol!(c"Initialize"),
            release: symbol!(c"Release"),
            get_boolean: symbol!(c"GetBooleanParameter"),
            get_integer: symbol!(c"GetIntegerParameter"),
            get_string: symbol!(c"GetStringParameter"),
            get_value: symbol!(c"GetValue"),
            read_modes: symbol!(c"EnumerateReadModes"),
            filters: symbol!(c"EnumerateFilters"),
            set_read_mode: symbol!(c"SetReadMode"),
            set_binning: symbol!(c"SetBinning"),
            set_gain: symbol!(c"SetGain"),
            set_filter: symbol!(c"SetFilter"),
            reinit_filter_wheel: symbol!(c"ReinitFilterWheel"),
            set_temperature: symbol!(c"SetTemperature"),
            set_window_heating: symbol!(c"SetWindowHeating"),
            last_error: symbol!(c"GetLastErrorString"),
            exposing,
            _library: library,
        })
    }

    /// Turns a vendor `BOOLEAN` result into an error with the library's last message.
    fn check(&self, camera: Handle, action: &str, ok: u8) -> DeviceResult<()> {
        if ok != 0 {
            return Ok(());
        }
        let mut buffer = [0; TEXT_LEN];
        // SAFETY: the buffer is writable and larger than the announced highest index.
        unsafe { (self.last_error)(camera.0, TEXT_HIGH, buffer.as_mut_ptr()) };
        let message = text(&buffer);
        Err(DeviceError::new(
            ErrorKind::Driver,
            if message.is_empty() {
                format!("Moravian driver could not {action}")
            } else {
                format!("Moravian driver could not {action}: {message}")
            },
        ))
    }

    fn filled(ok: u8, buffer: &[u8]) -> Option<String> {
        (ok != 0).then(|| text(buffer))
    }
}

// SAFETY (all calls below): every pointer is the export resolved with its declared signature,
// `camera` came from `Initialize` and has not been released (the hub owns that), output
// pointers refer to locals or to slices whose byte length is passed along.
impl Api for Sdk {
    fn enumerate(&self) -> Vec<u32> {
        FOUND.with_borrow_mut(Vec::clear);
        // SAFETY: the callback matches the vendor type and only touches this thread's list.
        unsafe { (self.enumerate)(collect) };
        FOUND.with_borrow_mut(std::mem::take)
    }

    fn initialize(&self, id: u32) -> Option<Handle> {
        // SAFETY: see above.
        let handle = unsafe { (self.initialize)(id) };
        (handle != 0).then_some(Handle(handle))
    }

    fn release(&self, camera: Handle) {
        // SAFETY: see above.
        unsafe { (self.release)(camera.0) }
    }

    fn boolean(&self, camera: Handle, index: u32) -> Option<bool> {
        let mut value = 0;
        // SAFETY: see above.
        let ok = unsafe { (self.get_boolean)(camera.0, index, &raw mut value) };
        (ok != 0).then_some(value != 0)
    }

    fn integer(&self, camera: Handle, index: u32) -> Option<i32> {
        let mut value = 0;
        // SAFETY: see above.
        let ok = unsafe { (self.get_integer)(camera.0, index, &raw mut value) };
        (ok != 0).then_some(value)
    }

    fn string(&self, camera: Handle, index: u32) -> Option<String> {
        let mut buffer = [0; TEXT_LEN];
        // SAFETY: see above.
        let ok = unsafe { (self.get_string)(camera.0, index, TEXT_HIGH, buffer.as_mut_ptr()) };
        Self::filled(ok, &buffer)
    }

    fn value(&self, camera: Handle, index: u32) -> Option<f32> {
        let mut value = 0.0;
        // SAFETY: see above.
        let ok = unsafe { (self.get_value)(camera.0, index, &raw mut value) };
        (ok != 0 && value.is_finite()).then_some(value)
    }

    fn read_mode(&self, camera: Handle, index: i32) -> Option<String> {
        let mut buffer = [0; TEXT_LEN];
        // SAFETY: see above.
        let ok = unsafe { (self.read_modes)(camera.0, index, TEXT_HIGH, buffer.as_mut_ptr()) };
        Self::filled(ok, &buffer)
    }

    fn filter(&self, camera: Handle, index: u32) -> Option<String> {
        let mut buffer = [0; TEXT_LEN];
        let mut colour = 0;
        // SAFETY: see above.
        let ok = unsafe {
            (self.filters)(
                camera.0,
                index,
                TEXT_HIGH,
                buffer.as_mut_ptr(),
                &raw mut colour,
            )
        };
        Self::filled(ok, &buffer)
    }

    fn set_read_mode(&self, camera: Handle, mode: i32) -> DeviceResult<()> {
        // SAFETY: see above.
        let ok = unsafe { (self.set_read_mode)(camera.0, mode) };
        self.check(camera, "set the read mode", ok)
    }

    fn set_binning(&self, camera: Handle, bin: u32) -> DeviceResult<()> {
        // SAFETY: see above.
        let ok = unsafe { (self.set_binning)(camera.0, bin, bin) };
        self.check(camera, "set the binning", ok)
    }

    fn set_gain(&self, camera: Handle, gain: u32) {
        // SAFETY: see above.
        unsafe { (self.set_gain)(camera.0, gain) }
    }

    fn set_filter(&self, camera: Handle, index: u32) -> DeviceResult<()> {
        // SAFETY: see above.
        let ok = unsafe { (self.set_filter)(camera.0, index) };
        self.check(camera, "set the filter", ok)
    }

    fn reinit_filter_wheel(&self, camera: Handle) -> DeviceResult<()> {
        // SAFETY: see above.
        let ok = unsafe { (self.reinit_filter_wheel)(camera.0) };
        self.check(camera, "initialize the filter wheel", ok)
    }

    fn set_temperature(&self, camera: Handle, celsius: f32) {
        // SAFETY: see above.
        unsafe { (self.set_temperature)(camera.0, celsius) }
    }

    fn set_window_heating(&self, camera: Handle, on: bool) -> DeviceResult<()> {
        // SAFETY: see above.
        let ok = unsafe { (self.set_window_heating)(camera.0, u8::from(on)) };
        self.check(camera, "switch the window heating", ok)
    }

    fn start_exposure(
        &self,
        camera: Handle,
        seconds: f64,
        shutter: bool,
        area: Area,
    ) -> DeviceResult<()> {
        let Exposing::Camera { start, .. } = &self.exposing else {
            return Err(wrong_library());
        };
        // SAFETY: see above.
        let ok = unsafe {
            start(
                camera.0,
                seconds,
                u8::from(shutter),
                area.x,
                area.y,
                area.width,
                area.height,
            )
        };
        self.check(camera, "start the exposure", ok)
    }

    fn image_ready(&self, camera: Handle) -> Option<bool> {
        let Exposing::Camera { ready, .. } = &self.exposing else {
            return None;
        };
        let mut value = 0;
        // SAFETY: see above.
        let ok = unsafe { ready(camera.0, &raw mut value) };
        (ok != 0).then_some(value != 0)
    }

    fn read_image(&self, camera: Handle, out: &mut [u16]) -> DeviceResult<()> {
        let Exposing::Camera { read, .. } = &self.exposing else {
            return Err(wrong_library());
        };
        let bytes = byte_length(out)?;
        // SAFETY: see above.
        let ok = unsafe { read(camera.0, bytes, out.as_mut_ptr()) };
        self.check(camera, "read the image", ok)
    }

    fn abort_exposure(&self, camera: Handle) -> DeviceResult<()> {
        let Exposing::Camera { abort, .. } = &self.exposing else {
            return Err(wrong_library());
        };
        // SAFETY: see above. The argument is the download flag: nothing is kept.
        let ok = unsafe { abort(camera.0, 0) };
        self.check(camera, "abort the exposure", ok)
    }

    fn begin_exposure(&self, camera: Handle, shutter: bool) -> DeviceResult<()> {
        let Exposing::Host { begin, .. } = &self.exposing else {
            return Err(wrong_library());
        };
        // SAFETY: see above.
        let ok = unsafe { begin(camera.0, u8::from(shutter)) };
        self.check(camera, "begin the exposure", ok)
    }

    fn end_exposure(&self, camera: Handle, shutter: bool, discard: bool) -> DeviceResult<()> {
        let Exposing::Host { end, .. } = &self.exposing else {
            return Err(wrong_library());
        };
        // SAFETY: see above.
        let ok = unsafe { end(camera.0, u8::from(shutter), u8::from(discard)) };
        self.check(camera, "end the exposure", ok)
    }

    fn get_image(&self, camera: Handle, area: Area, out: &mut [u16]) -> DeviceResult<()> {
        let Exposing::Host { image, .. } = &self.exposing else {
            return Err(wrong_library());
        };
        let bytes = byte_length(out)?;
        // SAFETY: see above.
        let ok = unsafe {
            image(
                camera.0,
                area.x,
                area.y,
                area.width,
                area.height,
                bytes,
                out.as_mut_ptr(),
            )
        };
        self.check(camera, "read the image", ok)
    }
}
