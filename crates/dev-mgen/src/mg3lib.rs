// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016-2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.MGEN/MGEN3/MG3SDK.cs

//! Run-time binding of the user's `MG3lib` (Lacerta MGEN-3 API). Nothing of it is bundled.
//!
//! The signatures are those the source declares, checked against the API manual 1.04. C `int`
//! flags are passed as `int`.

#![allow(unsafe_code)] // All vendor function-pointer casts and calls are isolated here.

use std::ffi::{c_char, c_int, c_void};
use std::path::Path;
use std::ptr::{NonNull, null};

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_sdk_zwo::Library;

use crate::mgen3::{CalibData, DitherParams, FrameData, Mg3Api};

#[repr(C)]
struct StarSearch {
    str_size: u32,
    min_gain: f32,
    max_gain: f32,
    min_expo: f32,
    max_expo: f32,
    prefer_long_expo: f32,
}

#[repr(C)]
struct CalFunction {
    str_size: u32,
    tries_max: c_int,
    retry_rate: f32,
}

type Handle = *mut c_void;
type Plain = unsafe extern "C" fn(Handle) -> c_int;
type WithInt = unsafe extern "C" fn(Handle, c_int) -> c_int;
type OutInt = unsafe extern "C" fn(Handle, *mut c_int) -> c_int;

struct Api {
    create: unsafe extern "C" fn() -> Handle,
    release: Plain,
    poll: Plain,
    open: Plain,
    close: unsafe extern "C" fn(Handle),
    esc: unsafe extern "C" fn(Handle, c_int, *const c_char, c_int) -> c_int,
    button: unsafe extern "C" fn(Handle, c_int, c_int) -> c_int,
    display: unsafe extern "C" fn(Handle, *mut u16, *mut u8, c_int) -> c_int,
    read_imaging: unsafe extern "C" fn(Handle, *mut c_int, *mut c_int) -> c_int,
    set_imaging: unsafe extern "C" fn(Handle, c_int, c_int) -> c_int,
    read_dither: unsafe extern "C" fn(Handle, *mut DitherParams) -> c_int,
    last_frame: unsafe extern "C" fn(Handle, *mut FrameData) -> c_int,
    read_calibration: unsafe extern "C" fn(Handle, *mut CalibData) -> c_int,
    set_calibration: unsafe extern "C" fn(Handle, *mut CalibData) -> c_int,
    dither_state: OutInt,
    dither_control: WithInt,
    function_state: OutInt,
    cancel: Plain,
    star_search: unsafe extern "C" fn(Handle, *mut StarSearch) -> c_int,
    calibrate: unsafe extern "C" fn(Handle, *mut CalFunction) -> c_int,
    ag_start: WithInt,
    ag_stop: Plain,
}

/// The loaded library and its one handle. Stays on the thread that created it.
pub(crate) struct Mg3Lib {
    api: Api,
    handle: NonNull<c_void>,
    /// Dropped last: the entry points live in it.
    _library: Library,
}

impl Mg3Lib {
    /// Load the library at `path` (`MG3lib.dll`, the FTDI D2XX driver must be installed).
    pub(crate) fn load(path: &Path) -> DeviceResult<Self> {
        if !path.is_file() {
            return Err(DeviceError::new(
                ErrorKind::NotFound,
                format!(
                    "the MGEN-3 library was not found at {}; get MG3lib from Lacerta",
                    path.display()
                ),
            ));
        }
        let library = Library::load(path)?;
        macro_rules! entry {
            ($name:literal) => {
                // SAFETY: the field's type is the declared signature of this export.
                unsafe { library.resolve($name) }?
            };
        }
        let api = Api {
            create: entry!(c"Create_MG3_Handle"),
            release: entry!(c"Release_MG3_Handle"),
            poll: entry!(c"MG3_PollDevice"),
            open: entry!(c"MG3_Open"),
            close: entry!(c"MG3_Close"),
            esc: entry!(c"MG3_ESC_control"),
            button: entry!(c"MG3cmd_InsertButtonEvent"),
            display: entry!(c"MG3cmd_UpdateDisplay"),
            read_imaging: entry!(c"MG3cmd_ReadImagingPrms"),
            set_imaging: entry!(c"MG3cmd_SetImagingPrms"),
            read_dither: entry!(c"MG3cmd_ReadDitheringPrms"),
            last_frame: entry!(c"MG3cmd_ReadLastFrameData"),
            read_calibration: entry!(c"MG3cmd_ReadCalibration"),
            set_calibration: entry!(c"MG3cmd_SetCalibration"),
            dither_state: entry!(c"MG3cmd_ReadDitheringState"),
            dither_control: entry!(c"MG3cmd_DitheringControl"),
            function_state: entry!(c"MG3cmd_ReadFunctionState"),
            cancel: entry!(c"MG3cmd_CancelFunction"),
            star_search: entry!(c"MG3cmd_Function_StarSearch"),
            calibrate: entry!(c"MG3cmd_Function_Calibrate"),
            ag_start: entry!(c"MG3cmd_Function_AGStart"),
            ag_stop: entry!(c"MG3cmd_Function_AGStop"),
        };
        // SAFETY: no arguments; returns a new handle or null.
        let handle = NonNull::new(unsafe { (api.create)() }).ok_or_else(|| {
            DeviceError::new(ErrorKind::Driver, "MG3lib could not create a handle")
        })?;
        Ok(Self {
            api,
            handle,
            _library: library,
        })
    }

    fn handle(&self) -> Handle {
        self.handle.as_ptr()
    }
}

impl Drop for Mg3Lib {
    fn drop(&mut self) {
        // SAFETY: the handle is live and released exactly once.
        unsafe { (self.api.release)(self.handle()) };
    }
}

// SAFETY of every call below: the handle is live, the library is loaded, and each pointer
// refers to a buffer of the size the manual requires for the duration of the call.
impl Mg3Api for Mg3Lib {
    fn poll_device(&mut self) -> i32 {
        unsafe { (self.api.poll)(self.handle()) }
    }
    fn open(&mut self) -> i32 {
        unsafe { (self.api.open)(self.handle()) }
    }
    fn close(&mut self) {
        unsafe { (self.api.close)(self.handle()) }
    }
    fn pulse_esc(&mut self, ms: i32) -> i32 {
        // The source passes a server address and port too; a cdecl callee may ignore them.
        unsafe { (self.api.esc)(self.handle(), ms, null(), 0) }
    }
    fn update_display(&mut self, frame: &mut [u16], leds: &mut [u8; 12], full: bool) -> i32 {
        if frame.len() < crate::mgen3::DISPLAY_WIDTH * crate::mgen3::DISPLAY_HEIGHT {
            return -1;
        }
        unsafe {
            (self.api.display)(
                self.handle(),
                frame.as_mut_ptr(),
                leds.as_mut_ptr(),
                c_int::from(full),
            )
        }
    }
    fn button(&mut self, code: i32, up: bool) -> i32 {
        unsafe { (self.api.button)(self.handle(), code, c_int::from(up)) }
    }
    fn dither(&mut self) -> i32 {
        unsafe { (self.api.dither_control)(self.handle(), 1) }
    }
    fn dither_state(&mut self, state: &mut i32) -> i32 {
        unsafe { (self.api.dither_state)(self.handle(), state) }
    }
    fn read_dither_params(&mut self, params: &mut DitherParams) -> i32 {
        unsafe { (self.api.read_dither)(self.handle(), params) }
    }
    fn read_imaging(&mut self, gain: &mut i32, exposure_ms: &mut i32) -> i32 {
        unsafe { (self.api.read_imaging)(self.handle(), gain, exposure_ms) }
    }
    fn set_imaging(&mut self, gain: i32, exposure_ms: i32) -> i32 {
        unsafe { (self.api.set_imaging)(self.handle(), gain, exposure_ms) }
    }
    fn read_calibration(&mut self, data: &mut CalibData) -> i32 {
        unsafe { (self.api.read_calibration)(self.handle(), data) }
    }
    fn set_calibration(&mut self, data: &mut CalibData) -> i32 {
        unsafe { (self.api.set_calibration)(self.handle(), data) }
    }
    fn start_star_search(&mut self) -> i32 {
        // -1: use the limits stored on the MGEN.
        let mut search = StarSearch {
            str_size: 24,
            min_gain: -1.0,
            max_gain: -1.0,
            min_expo: -1.0,
            max_expo: -1.0,
            prefer_long_expo: 0.0,
        };
        unsafe { (self.api.star_search)(self.handle(), &raw mut search) }
    }
    fn start_calibration(&mut self) -> i32 {
        let mut function = CalFunction {
            str_size: 12,
            tries_max: 20,
            retry_rate: 2.0,
        };
        unsafe { (self.api.calibrate)(self.handle(), &raw mut function) }
    }
    fn start_guiding(&mut self) -> i32 {
        unsafe { (self.api.ag_start)(self.handle(), 0) }
    }
    fn stop_guiding(&mut self) -> i32 {
        unsafe { (self.api.ag_stop)(self.handle()) }
    }
    fn cancel_function(&mut self) -> i32 {
        unsafe { (self.api.cancel)(self.handle()) }
    }
    fn function_state(&mut self, result: &mut i32) -> i32 {
        unsafe { (self.api.function_state)(self.handle(), result) }
    }
    fn last_frame(&mut self, data: &mut FrameData) -> i32 {
        unsafe { (self.api.last_frame)(self.handle(), data) }
    }
}
