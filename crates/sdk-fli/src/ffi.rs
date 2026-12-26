// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016-2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/SDK/CameraSDKs/FLISDK/FLICameraSDK.cs

//! The `libfli` C ABI. All unsafe code of this crate lives here.
//!
//! `flidev_t`, `flidomain_t`, the enums and every return code are a C `long`: 32 bits on
//! Windows, 64 on Linux and macOS. The source declares them as 32-bit, which holds only on
//! Windows. The `stdcall` of the Windows headers only differs on 32-bit, which is no target.

#![allow(
    unsafe_code,
    reason = "Vendor ABI declarations and the calls through them."
)]

use std::ffi::{CStr, CString, c_char, c_long};
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_sdk_zwo::Library;

/// `FLIDOMAIN_USB | FLIDEVICE_CAMERA`.
pub(crate) const DOMAIN_CAMERA: i32 = 0x102;
/// `FLIDOMAIN_USB | FLIDEVICE_FILTERWHEEL`.
pub(crate) const DOMAIN_WHEEL: i32 = 0x202;

/// Camera status bits.
pub(crate) const STATUS_MASK: u32 = 0x3;
pub(crate) const STATUS_UNKNOWN: u32 = 0xFFFF_FFFF;
pub(crate) const STATUS_DATA_READY: u32 = 0x8000_0000;

/// Devices read from one list.
const MAX_LIST: usize = 64;
const TEXT_LEN: usize = 256;

/// The library keeps one unguarded table of open devices, while the camera and the wheel thread
/// both open devices: listing, opening and closing take turns.
static TABLE: Mutex<()> = Mutex::new(());

fn table() -> MutexGuard<'static, ()> {
    TABLE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// An open device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Handle(pub(crate) i64);

/// A rectangle as upper left and lower right corner.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Area {
    pub(crate) ul_x: i64,
    pub(crate) ul_y: i64,
    pub(crate) lr_x: i64,
    pub(crate) lr_y: i64,
}

/// The calls of the vendor library.
pub(crate) trait Api {
    /// Entries `filename;model`.
    fn list(&self, domain: i32) -> DeviceResult<Vec<String>>;
    fn open(&self, file: &str, domain: i32) -> DeviceResult<Handle>;
    fn close(&self, device: Handle) -> DeviceResult<()>;
    fn serial(&self, device: Handle) -> DeviceResult<String>;
    /// Pixel size in metres.
    fn pixel_size(&self, device: Handle) -> DeviceResult<(f64, f64)>;
    fn visible_area(&self, device: Handle) -> DeviceResult<Area>;
    fn set_exposure_ms(&self, device: Handle, milliseconds: i64) -> DeviceResult<()>;
    fn set_image_area(&self, device: Handle, area: Area) -> DeviceResult<()>;
    fn set_bin(&self, device: Handle, bin: i32) -> DeviceResult<()>;
    fn set_dark(&self, device: Handle, dark: bool) -> DeviceResult<()>;
    fn disable_tdi(&self, device: Handle) -> DeviceResult<()>;
    fn set_flushes(&self, device: Handle, count: i32) -> DeviceResult<()>;
    fn close_shutter(&self, device: Handle) -> DeviceResult<()>;
    fn expose(&self, device: Handle) -> DeviceResult<()>;
    fn cancel(&self, device: Handle) -> DeviceResult<()>;
    /// Remaining exposure time in milliseconds.
    fn time_left_ms(&self, device: Handle) -> DeviceResult<i64>;
    fn device_status(&self, device: Handle) -> DeviceResult<u32>;
    /// Reads the next row of the frame.
    fn grab_row(&self, device: Handle, row: &mut [u16]) -> DeviceResult<()>;
    fn set_temperature(&self, device: Handle, celsius: f64) -> DeviceResult<()>;
    fn temperature(&self, device: Handle) -> DeviceResult<f64>;
    fn cooler_power(&self, device: Handle) -> DeviceResult<f64>;
    /// `None` past the last readout mode.
    fn mode_name(&self, device: Handle, index: i32) -> Option<String>;
    fn set_mode(&self, device: Handle, index: i32) -> DeviceResult<()>;

    fn filter_count(&self, device: Handle) -> DeviceResult<i64>;
    fn filter_position(&self, device: Handle) -> DeviceResult<i64>;
    fn set_filter_position(&self, device: Handle, position: i32) -> DeviceResult<()>;
    fn filter_name(&self, device: Handle, position: i32) -> DeviceResult<String>;
}

/// Maps a return code: zero, or a negated `errno`.
pub(crate) fn check(action: &str, code: i64) -> DeviceResult<()> {
    let kind = match code {
        0 => return Ok(()),
        // EIO, ENXIO, ENODEV
        -5 | -6 | -19 => ErrorKind::Disconnected,
        // EBUSY
        -16 => ErrorKind::Busy,
        // EINVAL
        -22 => ErrorKind::InvalidArgument,
        _ => ErrorKind::Driver,
    };
    Err(DeviceError::new(
        kind,
        format!("FLI library could not {action} (code {code})"),
    ))
}

pub(crate) fn text(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).trim().to_owned()
}

type Dev = c_long;
type Command = unsafe extern "C" fn(Dev) -> c_long;
type Argument = unsafe extern "C" fn(Dev, c_long) -> c_long;
type Arguments = unsafe extern "C" fn(Dev, c_long, c_long) -> c_long;
type ReadLong = unsafe extern "C" fn(Dev, *mut c_long) -> c_long;
type ReadFour =
    unsafe extern "C" fn(Dev, *mut c_long, *mut c_long, *mut c_long, *mut c_long) -> c_long;
type ReadDouble = unsafe extern "C" fn(Dev, *mut f64) -> c_long;
type ReadText = unsafe extern "C" fn(Dev, *mut u8, usize) -> c_long;
type ReadIndexed = unsafe extern "C" fn(Dev, c_long, *mut u8, usize) -> c_long;

/// Converts to the platform's C `long`.
fn long(value: i64) -> DeviceResult<c_long> {
    c_long::try_from(value).map_err(|_| DeviceError::invalid("value exceeds the FLI library"))
}

/// Widens a C `long`, which already is 64 bits wide on some platforms.
fn wide(value: impl Into<i64>) -> i64 {
    value.into()
}

/// The loaded vendor library.
pub(crate) struct Sdk {
    _library: Library,
    list: unsafe extern "C" fn(c_long, *mut *mut *mut c_char) -> c_long,
    free_list: unsafe extern "C" fn(*mut *mut c_char) -> c_long,
    open: unsafe extern "C" fn(*mut Dev, *const c_char, c_long) -> c_long,
    close: Command,
    serial: ReadText,
    pixel_size: unsafe extern "C" fn(Dev, *mut f64, *mut f64) -> c_long,
    visible_area: ReadFour,
    exposure_time: Argument,
    image_area: unsafe extern "C" fn(Dev, c_long, c_long, c_long, c_long) -> c_long,
    hbin: Argument,
    vbin: Argument,
    frame_type: Argument,
    /// Missing in some versions of the library.
    tdi: Option<Arguments>,
    flushes: Argument,
    shutter: Argument,
    expose: Command,
    cancel: Command,
    exposure_status: ReadLong,
    device_status: ReadLong,
    grab_row: unsafe extern "C" fn(Dev, *mut u16, usize) -> c_long,
    set_temperature: unsafe extern "C" fn(Dev, f64) -> c_long,
    read_temperature: unsafe extern "C" fn(Dev, c_long, *mut f64) -> c_long,
    cooler_power: ReadDouble,
    mode_name: ReadIndexed,
    set_mode: Argument,
    filter_count: ReadLong,
    filter_position: ReadLong,
    set_filter_position: Argument,
    filter_name: ReadIndexed,
}

impl Sdk {
    pub(crate) fn load(path: &Path) -> DeviceResult<Self> {
        let library = Library::load(path)?;
        // SAFETY: every export is resolved with its libfli signature, and the library
        // outlives the pointers in this struct.
        unsafe {
            Ok(Self {
                list: library.resolve(c"FLIList")?,
                free_list: library.resolve(c"FLIFreeList")?,
                open: library.resolve(c"FLIOpen")?,
                close: library.resolve(c"FLIClose")?,
                serial: library.resolve(c"FLIGetSerialString")?,
                pixel_size: library.resolve(c"FLIGetPixelSize")?,
                visible_area: library.resolve(c"FLIGetVisibleArea")?,
                exposure_time: library.resolve(c"FLISetExposureTime")?,
                image_area: library.resolve(c"FLISetImageArea")?,
                hbin: library.resolve(c"FLISetHBin")?,
                vbin: library.resolve(c"FLISetVBin")?,
                frame_type: library.resolve(c"FLISetFrameType")?,
                tdi: library.resolve(c"FLISetTDI").ok(),
                flushes: library.resolve(c"FLISetNFlushes")?,
                shutter: library.resolve(c"FLIControlShutter")?,
                expose: library.resolve(c"FLIExposeFrame")?,
                cancel: library.resolve(c"FLICancelExposure")?,
                exposure_status: library.resolve(c"FLIGetExposureStatus")?,
                device_status: library.resolve(c"FLIGetDeviceStatus")?,
                grab_row: library.resolve(c"FLIGrabRow")?,
                set_temperature: library.resolve(c"FLISetTemperature")?,
                read_temperature: library.resolve(c"FLIReadTemperature")?,
                cooler_power: library.resolve(c"FLIGetCoolerPower")?,
                mode_name: library.resolve(c"FLIGetCameraModeString")?,
                set_mode: library.resolve(c"FLISetCameraMode")?,
                filter_count: library.resolve(c"FLIGetFilterCount")?,
                filter_position: library.resolve(c"FLIGetFilterPos")?,
                set_filter_position: library.resolve(c"FLISetFilterPos")?,
                filter_name: library.resolve(c"FLIGetFilterName")?,
                _library: library,
            })
        }
    }

    fn command(action: &str, function: Command, device: Handle) -> DeviceResult<()> {
        let device = long(device.0)?;
        // SAFETY: the export takes only the device.
        check(action, wide(unsafe { function(device) }))
    }

    fn argument(action: &str, function: Argument, device: Handle, value: i64) -> DeviceResult<()> {
        let (device, value) = (long(device.0)?, long(value)?);
        // SAFETY: the export takes the device and one long.
        check(action, wide(unsafe { function(device, value) }))
    }

    fn read_long(action: &str, function: ReadLong, device: Handle) -> DeviceResult<i64> {
        let device = long(device.0)?;
        let mut value = 0;
        // SAFETY: one long output.
        check(action, wide(unsafe { function(device, &raw mut value) }))?;
        Ok(wide(value))
    }

    fn read_double(action: &str, function: ReadDouble, device: Handle) -> DeviceResult<f64> {
        let device = long(device.0)?;
        let mut value = 0.0;
        // SAFETY: one double output.
        check(action, wide(unsafe { function(device, &raw mut value) }))?;
        Ok(value)
    }

    fn read_indexed(
        action: &str,
        function: ReadIndexed,
        device: Handle,
        index: i32,
    ) -> DeviceResult<String> {
        let device = long(device.0)?;
        let mut buffer = [0u8; TEXT_LEN];
        // SAFETY: the buffer is writable for the length passed.
        check(
            action,
            wide(unsafe { function(device, c_long::from(index), buffer.as_mut_ptr(), TEXT_LEN) }),
        )?;
        Ok(text(&buffer))
    }
}

impl Api for Sdk {
    fn list(&self, domain: i32) -> DeviceResult<Vec<String>> {
        let _table = table();
        let mut names: *mut *mut c_char = std::ptr::null_mut();
        // SAFETY: one output pointer; the library allocates the list.
        let code = unsafe { (self.list)(c_long::from(domain), &raw mut names) };
        check("list devices", wide(code))?;
        if names.is_null() {
            return Ok(Vec::new());
        }
        let mut entries = Vec::new();
        for index in 0..MAX_LIST {
            // SAFETY: the list is a NULL-terminated array, and no index past its NULL is read.
            let entry = unsafe { *names.add(index) };
            if entry.is_null() {
                break;
            }
            // SAFETY: a non-NULL entry is a NUL-terminated string owned by the list.
            let entry = unsafe { CStr::from_ptr(entry) }
                .to_string_lossy()
                .into_owned();
            if entry.is_empty() {
                break;
            }
            entries.push(entry);
        }
        // SAFETY: frees the list returned above, once; all strings were copied.
        unsafe { (self.free_list)(names) };
        Ok(entries)
    }
    fn open(&self, file: &str, domain: i32) -> DeviceResult<Handle> {
        let file = CString::new(file).map_err(|_| DeviceError::invalid("NUL in FLI file name"))?;
        let _table = table();
        let mut device = -1;
        // SAFETY: an output long and a NUL-terminated name.
        check(
            "open the device",
            wide(unsafe { (self.open)(&raw mut device, file.as_ptr(), c_long::from(domain)) }),
        )?;
        Ok(Handle(wide(device)))
    }
    fn close(&self, device: Handle) -> DeviceResult<()> {
        let _table = table();
        Self::command("close the device", self.close, device)
    }
    fn serial(&self, device: Handle) -> DeviceResult<String> {
        let device = long(device.0)?;
        let mut buffer = [0u8; TEXT_LEN];
        // SAFETY: the buffer is writable for the length passed.
        check(
            "read the serial number",
            wide(unsafe { (self.serial)(device, buffer.as_mut_ptr(), TEXT_LEN) }),
        )?;
        Ok(text(&buffer))
    }
    fn pixel_size(&self, device: Handle) -> DeviceResult<(f64, f64)> {
        let device = long(device.0)?;
        let (mut x, mut y) = (0.0, 0.0);
        // SAFETY: two double outputs.
        check(
            "read the pixel size",
            wide(unsafe { (self.pixel_size)(device, &raw mut x, &raw mut y) }),
        )?;
        Ok((x, y))
    }
    fn visible_area(&self, device: Handle) -> DeviceResult<Area> {
        let device = long(device.0)?;
        let [mut ul_x, mut ul_y, mut lr_x, mut lr_y]: [c_long; 4] = [0; 4];
        // SAFETY: four long outputs.
        check(
            "read the visible area",
            wide(unsafe {
                (self.visible_area)(
                    device,
                    &raw mut ul_x,
                    &raw mut ul_y,
                    &raw mut lr_x,
                    &raw mut lr_y,
                )
            }),
        )?;
        Ok(Area {
            ul_x: wide(ul_x),
            ul_y: wide(ul_y),
            lr_x: wide(lr_x),
            lr_y: wide(lr_y),
        })
    }
    fn set_exposure_ms(&self, device: Handle, milliseconds: i64) -> DeviceResult<()> {
        Self::argument(
            "set the exposure time",
            self.exposure_time,
            device,
            milliseconds,
        )
    }
    fn set_image_area(&self, device: Handle, area: Area) -> DeviceResult<()> {
        let device = long(device.0)?;
        let (ul_x, ul_y) = (long(area.ul_x)?, long(area.ul_y)?);
        let (lr_x, lr_y) = (long(area.lr_x)?, long(area.lr_y)?);
        // SAFETY: the device and four longs.
        check(
            "set the image area",
            wide(unsafe { (self.image_area)(device, ul_x, ul_y, lr_x, lr_y) }),
        )
    }
    fn set_bin(&self, device: Handle, bin: i32) -> DeviceResult<()> {
        Self::argument("set the binning", self.hbin, device, bin.into())?;
        Self::argument("set the binning", self.vbin, device, bin.into())
    }
    fn set_dark(&self, device: Handle, dark: bool) -> DeviceResult<()> {
        Self::argument("set the frame type", self.frame_type, device, dark.into())
    }
    fn disable_tdi(&self, device: Handle) -> DeviceResult<()> {
        let Some(set_tdi) = self.tdi else {
            // A library without it cannot have turned TDI on.
            return Ok(());
        };
        let device = long(device.0)?;
        // SAFETY: the device and two longs.
        check("disable TDI", wide(unsafe { set_tdi(device, 0, 0) }))
    }
    fn set_flushes(&self, device: Handle, count: i32) -> DeviceResult<()> {
        Self::argument("set the flush count", self.flushes, device, count.into())
    }
    fn close_shutter(&self, device: Handle) -> DeviceResult<()> {
        Self::argument("close the shutter", self.shutter, device, 0)
    }
    fn expose(&self, device: Handle) -> DeviceResult<()> {
        Self::command("start the exposure", self.expose, device)
    }
    fn cancel(&self, device: Handle) -> DeviceResult<()> {
        Self::command("cancel the exposure", self.cancel, device)
    }
    fn time_left_ms(&self, device: Handle) -> DeviceResult<i64> {
        Self::read_long("read the exposure status", self.exposure_status, device)
    }
    fn device_status(&self, device: Handle) -> DeviceResult<u32> {
        let status = Self::read_long("read the camera status", self.device_status, device)?;
        // The flags are the low 32 bits; a 64-bit long may sign-extend them.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        Ok(status as u32)
    }
    fn grab_row(&self, device: Handle, row: &mut [u16]) -> DeviceResult<()> {
        let device = long(device.0)?;
        // SAFETY: the buffer holds exactly the number of 16-bit pixels passed as width, which
        // is the width of the image area set before the exposure.
        check(
            "read a row",
            wide(unsafe { (self.grab_row)(device, row.as_mut_ptr(), row.len()) }),
        )
    }
    fn set_temperature(&self, device: Handle, celsius: f64) -> DeviceResult<()> {
        let device = long(device.0)?;
        // SAFETY: the device and one double.
        check(
            "set the temperature",
            wide(unsafe { (self.set_temperature)(device, celsius) }),
        )
    }
    fn temperature(&self, device: Handle) -> DeviceResult<f64> {
        let device = long(device.0)?;
        let mut value = 0.0;
        // SAFETY: channel 0 (CCD) and one double output.
        check(
            "read the temperature",
            wide(unsafe { (self.read_temperature)(device, 0, &raw mut value) }),
        )?;
        Ok(value)
    }
    fn cooler_power(&self, device: Handle) -> DeviceResult<f64> {
        Self::read_double("read the cooler power", self.cooler_power, device)
    }
    fn mode_name(&self, device: Handle, index: i32) -> Option<String> {
        Self::read_indexed("read a readout mode", self.mode_name, device, index).ok()
    }
    fn set_mode(&self, device: Handle, index: i32) -> DeviceResult<()> {
        Self::argument("set the readout mode", self.set_mode, device, index.into())
    }
    fn filter_count(&self, device: Handle) -> DeviceResult<i64> {
        Self::read_long("read the filter count", self.filter_count, device)
    }
    fn filter_position(&self, device: Handle) -> DeviceResult<i64> {
        Self::read_long("read the filter position", self.filter_position, device)
    }
    fn set_filter_position(&self, device: Handle, position: i32) -> DeviceResult<()> {
        Self::argument(
            "move the filter wheel",
            self.set_filter_position,
            device,
            position.into(),
        )
    }
    fn filter_name(&self, device: Handle, position: i32) -> DeviceResult<String> {
        Self::read_indexed("read a filter name", self.filter_name, device, position)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn c_long_follows_the_platform() {
        let expected = if cfg!(windows) { 4 } else { 8 };
        assert_eq!(std::mem::size_of::<c_long>(), expected);
        assert_eq!(long(1 << 40).is_ok(), expected == 8);
    }

    #[test]
    fn errno_codes_map_to_kinds() {
        assert!(check("x", 0).is_ok());
        assert_eq!(check("x", -19).unwrap_err().kind, ErrorKind::Disconnected);
        assert_eq!(
            check("x", -22).unwrap_err().kind,
            ErrorKind::InvalidArgument
        );
        assert_eq!(check("x", -1).unwrap_err().kind, ErrorKind::Driver);
    }
}
