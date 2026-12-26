// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016-2026 Stefan Berg <isbeorn86+NINA@googlemail.com> and the N.I.N.A. contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/SDK/CameraSDKs/QHYSDK/QhyccdSdk.cs

//! QHY SDK ABI declarations and owned handles. All calls occur on the SDK worker.

#![allow(unsafe_code, reason = "The QHY SDK ABI is confined to this module.")]

use std::ffi::{CStr, CString, c_char, c_void};
use std::path::Path;
use std::ptr::NonNull;

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_sdk_zwo::Library;
use thiserror::Error;

pub(crate) const ERROR: u32 = u32::MAX;
const MAX_CAMERAS: u32 = 256;
const SDK_STR_BYTES: usize = 256;
const QHY_SLEEP_AFTER_BIN: u32 = 0x2000;
const QHY_READ_DIRECTLY: u32 = 0x2001;

type Ptr = *mut c_void;
type Global = unsafe extern "system" fn() -> u32;
type Single = unsafe extern "system" fn(Ptr) -> u32;
type ReadId = unsafe extern "system" fn(u32, *mut c_char) -> u32;
type ReadModel = unsafe extern "system" fn(*const c_char, *mut c_char) -> u32;
type Open = unsafe extern "system" fn(*const c_char) -> Ptr;
type ByteValue = unsafe extern "system" fn(Ptr, u8) -> u32;
type UIntValue = unsafe extern "system" fn(Ptr, u32) -> u32;
type DoubleValue = unsafe extern "system" fn(Ptr, f64) -> u32;
type Bin = unsafe extern "system" fn(Ptr, u32, u32) -> u32;
type RegionWrite = unsafe extern "system" fn(Ptr, u32, u32, u32, u32) -> u32;
type RegionRead = unsafe extern "system" fn(Ptr, *mut u32, *mut u32, *mut u32, *mut u32) -> u32;
type Chip = unsafe extern "system" fn(
    Ptr,
    *mut f64,
    *mut f64,
    *mut u32,
    *mut u32,
    *mut f64,
    *mut f64,
    *mut u32,
) -> u32;
type ReadParam = unsafe extern "system" fn(Ptr, u32) -> f64;
type WriteParam = unsafe extern "system" fn(Ptr, u32, f64) -> u32;
type ParamRange = unsafe extern "system" fn(Ptr, u32, *mut f64, *mut f64, *mut f64) -> u32;
type Frame = unsafe extern "system" fn(Ptr, *mut u32, *mut u32, *mut u32, *mut u32, *mut u8) -> u32;
type WheelStatus = unsafe extern "system" fn(Ptr, *mut u8) -> u32;
type WheelSend = unsafe extern "system" fn(Ptr, *const c_char, i32) -> u32;
type Debayer = unsafe extern "system" fn(Ptr, bool) -> u32;

/// The video mode; old libraries lack some of it.
#[derive(Clone, Copy)]
struct Live {
    begin: Single,
    frame: Frame,
    stop: Single,
}

pub(crate) struct Sdk {
    _library: Option<Library>,
    live: Option<Live>,
    release: Global,
    scan: Global,
    id: ReadId,
    model: Option<ReadModel>,
    open: Open,
    close: Single,
    initialize_camera: Single,
    stream: ByteValue,
    bits: UIntValue,
    debayer: Option<Debayer>,
    binning: Bin,
    resolution: RegionWrite,
    effective: Option<RegionRead>,
    chip: Chip,
    control: UIntValue,
    get: ReadParam,
    set: WriteParam,
    range: ParamRange,
    shutter: Option<ByteValue>,
    cooler: Option<DoubleValue>,
    start: Single,
    remaining: Single,
    memory: Single,
    single_frame: Frame,
    abort: Single,
    wheel_plugged: Option<Single>,
    wheel_status: Option<WheelStatus>,
    wheel_send: Option<WheelSend>,
}

pub(crate) struct Handle(NonNull<c_void>, Single);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the worker drops each independently owned handle exactly once, before
        // releasing the SDK library that supplied its close function.
        unsafe { (self.1)(self.0.as_ptr()) };
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Region {
    pub(crate) x: u32,
    pub(crate) y: u32,
    pub(crate) width: u32,
    pub(crate) height: u32,
}

pub(crate) struct Sensor {
    pub(crate) area: Region,
    pub(crate) pixel_um: f64,
    pub(crate) bit_depth: u8,
}

pub(crate) struct Readout {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) bits: u32,
    pub(crate) channels: u32,
}

impl Sdk {
    pub(crate) fn load(path: &Path) -> DeviceResult<Self> {
        let library = Library::load(path)?;
        // SAFETY: these function types reproduce the checked-in declarations by symbol.
        // The typed pointers are private to this worker and no call outlives the library.
        macro_rules! required {
            ($symbol:literal, $ty:ty) => {
                unsafe { library.resolve::<$ty>($symbol) }?
            };
        }
        macro_rules! optional {
            ($symbol:literal, $ty:ty) => {
                unsafe { library.resolve::<$ty>($symbol) }.ok()
            };
        }
        let initialize = required!(c"InitQHYCCDResource", Global);
        let mut sdk = Self {
            release: required!(c"ReleaseQHYCCDResource", Global),
            scan: required!(c"ScanQHYCCD", Global),
            id: required!(c"GetQHYCCDId", ReadId),
            model: optional!(c"GetQHYCCDModel", ReadModel),
            open: required!(c"OpenQHYCCD", Open),
            close: required!(c"CloseQHYCCD", Single),
            initialize_camera: required!(c"InitQHYCCD", Single),
            stream: required!(c"SetQHYCCDStreamMode", ByteValue),
            bits: required!(c"SetQHYCCDBitsMode", UIntValue),
            debayer: optional!(c"SetQHYCCDDebayerOnOff", Debayer),
            binning: required!(c"SetQHYCCDBinMode", Bin),
            resolution: required!(c"SetQHYCCDResolution", RegionWrite),
            effective: optional!(c"GetQHYCCDEffectiveArea", RegionRead),
            chip: required!(c"GetQHYCCDChipInfo", Chip),
            control: required!(c"IsQHYCCDControlAvailable", UIntValue),
            get: required!(c"GetQHYCCDParam", ReadParam),
            set: required!(c"SetQHYCCDParam", WriteParam),
            range: required!(c"GetQHYCCDParamMinMaxStep", ParamRange),
            shutter: optional!(c"ControlQHYCCDShutter", ByteValue),
            cooler: optional!(c"ControlQHYCCDTemp", DoubleValue),
            start: required!(c"ExpQHYCCDSingleFrame", Single),
            remaining: required!(c"GetQHYCCDExposureRemaining", Single),
            memory: required!(c"GetQHYCCDMemLength", Single),
            single_frame: required!(c"GetQHYCCDSingleFrame", Frame),
            abort: required!(c"CancelQHYCCDExposingAndReadout", Single),
            wheel_plugged: optional!(c"IsQHYCCDCFWPlugged", Single),
            wheel_status: optional!(c"GetQHYCCDCFWStatus", WheelStatus),
            wheel_send: optional!(c"SendOrder2QHYCCDCFW", WheelSend),
            live: optional!(c"BeginQHYCCDLive", Single)
                .zip(optional!(c"GetQHYCCDLiveFrame", Frame))
                .zip(optional!(c"StopQHYCCDLive", Single))
                .map(|((begin, frame), stop)| Live { begin, frame, stop }),
            _library: Some(library),
        };
        // SAFETY: SDK entry point takes no arguments. The owned library is live.
        if let Err(error) = check("initialize QHY resources", unsafe { initialize() }) {
            // A failed initialization does not acquire a resource to release.
            sdk.release = noop_release;
            return Err(error);
        }
        Ok(sdk)
    }

    pub(crate) fn cameras(&self) -> DeviceResult<Vec<String>> {
        // SAFETY: the SDK resource is initialized and only this worker calls it.
        let count = unsafe { (self.scan)() };
        if count > MAX_CAMERAS {
            return Err(native_error("scan QHY devices", count));
        }
        (0..count)
            .map(|index| {
                let mut id = [0; SDK_STR_BYTES];
                // SAFETY: index is within the SDK scan count; the fixed buffer is larger than the SDK ID capacity.
                check("read QHY device ID", unsafe {
                    (self.id)(index, id.as_mut_ptr().cast())
                })?;
                sdk_string(&id).ok_or_else(|| invalid("QHY returned an invalid device identifier"))
            })
            .collect()
    }

    pub(crate) fn model(&self, id: &str) -> Option<String> {
        let model = self.model?;
        let id = CString::new(id).ok()?;
        let mut buffer = [0; SDK_STR_BYTES];
        // SAFETY: both pointers are valid for the ABI, including the SDK model buffer size.
        (unsafe { model(id.as_ptr(), buffer.as_mut_ptr().cast()) } == 0)
            .then(|| sdk_string(&buffer))
            .flatten()
    }

    pub(crate) fn open(&self, id: &str) -> DeviceResult<Handle> {
        let id =
            CString::new(id).map_err(|_| DeviceError::invalid("QHY device ID contains a NUL"))?;
        // SAFETY: the identifier is NUL-terminated, and the library owns the SDK resource.
        NonNull::new(unsafe { (self.open)(id.as_ptr()) })
            .map(|pointer| Handle(pointer, self.close))
            .ok_or_else(|| DeviceError::new(ErrorKind::Disconnected, "could not open QHY camera"))
    }

    /// Initialize an opened camera for single frames, or with `live` for the video mode.
    pub(crate) fn initialize(&self, handle: &Handle, live: bool) -> DeviceResult<()> {
        // SAFETY: the worker owns this open handle and the SDK.
        unsafe {
            check(
                "set QHY stream mode",
                (self.stream)(handle.0.as_ptr(), u8::from(live)),
            )?;
            check(
                "initialize QHY camera",
                (self.initialize_camera)(handle.0.as_ptr()),
            )
        }
    }

    pub(crate) fn prepare_pixels(&self, handle: &Handle) -> DeviceResult<()> {
        // SAFETY: the worker exclusively owns the handle; 16-bit raw is the supported transfer mode here.
        unsafe {
            check(
                "set QHY 16-bit transfer mode",
                (self.bits)(handle.0.as_ptr(), 16),
            )?;
            if let Some(debayer) = self.debayer {
                check("disable QHY debayering", debayer(handle.0.as_ptr(), false))?;
            }
        }
        Ok(())
    }

    pub(crate) fn sensor(&self, handle: &Handle) -> DeviceResult<Sensor> {
        let (mut chip_w, mut chip_h, mut pixel_w, mut pixel_h) = (0., 0., 0., 0.);
        let (mut width, mut height, mut bits) = (0, 0, 0);
        // SAFETY: outputs are aligned scalar references and the handle is live.
        check("read QHY sensor size", unsafe {
            (self.chip)(
                handle.0.as_ptr(),
                &raw mut chip_w,
                &raw mut chip_h,
                &raw mut width,
                &raw mut height,
                &raw mut pixel_w,
                &raw mut pixel_h,
                &raw mut bits,
            )
        })?;
        if width == 0 || height == 0 || !pixel_w.is_finite() || pixel_w <= 0.0 {
            return Err(invalid("QHY did not report usable sensor dimensions"));
        }
        let (mut x, mut y, mut w, mut h) = (0, 0, 0, 0);
        let mut area = Region {
            x: 0,
            y: 0,
            width,
            height,
        };
        if let Some(effective) = self.effective
            // SAFETY: the outputs have exactly the declared scalar types and the handle remains open.
            && unsafe { effective(handle.0.as_ptr(), &raw mut x, &raw mut y, &raw mut w, &raw mut h) } == 0
            && w != 0 && h != 0
            && x.checked_add(w).is_some_and(|end| end <= width)
            && y.checked_add(h).is_some_and(|end| end <= height)
        {
            area = Region {
                x,
                y,
                width: w,
                height: h,
            };
        }
        Ok(Sensor {
            area,
            pixel_um: pixel_w,
            bit_depth: u8::try_from(bits)
                .ok()
                .filter(|bits| (1..=16).contains(bits))
                .unwrap_or(16),
        })
    }

    pub(crate) fn control_flag(&self, handle: &Handle, id: u32) -> u32 {
        // SAFETY: scalar arguments on an initialized camera; the returned code is interpreted by control.
        unsafe { (self.control)(handle.0.as_ptr(), id) }
    }

    pub(crate) fn get(&self, handle: &Handle, id: u32) -> Option<f64> {
        if self.control_flag(handle, id) != 0 {
            return None;
        }
        // SAFETY: this parameter is advertised by the live handle.
        let value = unsafe { (self.get)(handle.0.as_ptr(), id) };
        (value.is_finite() && value < f64::from(ERROR)).then_some(value)
    }

    pub(crate) fn set(&self, handle: &Handle, id: u32, value: f64) -> DeviceResult<()> {
        // SAFETY: the worker owns the live handle; the caller validates the control and value.
        check("set QHY parameter", unsafe {
            (self.set)(handle.0.as_ptr(), id, value)
        })
    }

    pub(crate) fn range(&self, handle: &Handle, id: u32) -> Option<(f64, f64)> {
        if self.control_flag(handle, id) != 0 {
            return None;
        }
        let (mut min, mut max, mut step) = (0., 0., 0.);
        // SAFETY: handle is open and each output points to one writable double.
        let code = unsafe {
            (self.range)(
                handle.0.as_ptr(),
                id,
                &raw mut min,
                &raw mut max,
                &raw mut step,
            )
        };
        (code == 0 && min.is_finite() && max.is_finite() && min <= max).then_some((min, max))
    }

    pub(crate) fn has_shutter(&self, handle: &Handle) -> bool {
        self.shutter.is_some() && self.control_flag(handle, 25) == 0
    }

    pub(crate) fn set_shutter(&self, handle: &Handle, light: bool) -> DeviceResult<()> {
        if let Some(shutter) = self.shutter.filter(|_| self.has_shutter(handle)) {
            // SAFETY: the current camera supports this shutter command and handle is live.
            check("set QHY shutter", unsafe {
                shutter(handle.0.as_ptr(), u8::from(!light))
            })?;
        }
        Ok(())
    }

    pub(crate) fn can_cool(&self, handle: &Handle) -> bool {
        self.cooler.is_some() && self.control_flag(handle, 18) == 0
    }

    pub(crate) fn set_temperature(&self, handle: &Handle, celsius: f64) -> DeviceResult<()> {
        let cooler = self
            .cooler
            .filter(|_| self.can_cool(handle))
            .ok_or_else(|| DeviceError::not_supported("QHY cooling"))?;
        // SAFETY: live handle with advertised cooler control, and the caller validates the temperature.
        check("set QHY cooler set point", unsafe {
            cooler(handle.0.as_ptr(), celsius)
        })
    }

    pub(crate) fn set_region(&self, handle: &Handle, bin: u8, region: Region) -> DeviceResult<()> {
        let bin = u32::from(bin);
        // SAFETY: the worker owns the handle; frame geometry has been validated by the caller.
        let result = unsafe { (self.binning)(handle.0.as_ptr(), bin, bin) };
        if result == QHY_SLEEP_AFTER_BIN {
            std::thread::sleep(std::time::Duration::from_millis(200));
        } else {
            check("set QHY binning", result)?;
        }
        // SAFETY: the binned coordinates have been checked against sensor dimensions.
        check("set QHY acquisition region", unsafe {
            (self.resolution)(
                handle.0.as_ptr(),
                region.x,
                region.y,
                region.width,
                region.height,
            )
        })
    }

    pub(crate) fn start(&self, handle: &Handle) -> DeviceResult<bool> {
        // SAFETY: the worker exclusively owns the initialized and configured camera.
        let code = unsafe { (self.start)(handle.0.as_ptr()) };
        match code {
            QHY_READ_DIRECTLY => Ok(true),
            0 | QHY_SLEEP_AFTER_BIN => Ok(false),
            _ => Err(native_error("start QHY exposure", code)),
        }
    }

    pub(crate) fn remaining(&self, handle: &Handle) -> DeviceResult<u32> {
        // SAFETY: the worker owns the handle and its active single-frame exposure.
        let time = unsafe { (self.remaining)(handle.0.as_ptr()) };
        if time == ERROR {
            Err(native_error("read QHY exposure progress", time))
        } else {
            Ok(time)
        }
    }

    pub(crate) fn memory_bytes(&self, handle: &Handle) -> DeviceResult<usize> {
        // SAFETY: the SDK is initialized for this live handle and its configured ROI.
        let bytes = unsafe { (self.memory)(handle.0.as_ptr()) };
        if bytes == ERROR {
            Err(native_error("compute QHY frame size", bytes))
        } else {
            Ok(bytes as usize)
        }
    }

    pub(crate) fn read_frame(&self, handle: &Handle, output: &mut [u16]) -> DeviceResult<Readout> {
        let bytes = output
            .len()
            .checked_mul(2)
            .ok_or_else(|| invalid("QHY frame buffer is too large"))?;
        if self.memory_bytes(handle)? > bytes || output.is_empty() {
            return Err(invalid("QHY frame buffer is too short"));
        }
        let mut frame = Readout {
            width: 0,
            height: 0,
            bits: 0,
            channels: 0,
        };
        // SAFETY: the validated buffer meets GetQHYCCDMemLength on this same handle, exclusively
        // borrowed by the worker. This vendor ABI does not take a separate length argument.
        check("download QHY frame", unsafe {
            (self.single_frame)(
                handle.0.as_ptr(),
                &raw mut frame.width,
                &raw mut frame.height,
                &raw mut frame.bits,
                &raw mut frame.channels,
                output.as_mut_ptr().cast(),
            )
        })?;
        Ok(frame)
    }

    pub(crate) fn has_live(&self) -> bool {
        self.live.is_some()
    }

    pub(crate) fn start_live(&self, handle: &Handle) -> DeviceResult<()> {
        let live = self.live()?;
        // SAFETY: the camera was initialized for the video mode and is configured.
        check("start QHY video mode", unsafe {
            (live.begin)(handle.0.as_ptr())
        })
    }

    pub(crate) fn stop_live(&self, handle: &Handle) -> DeviceResult<()> {
        let live = self.live()?;
        // SAFETY: the worker owns the handle of the running video mode.
        check("stop QHY video mode", unsafe {
            (live.stop)(handle.0.as_ptr())
        })
    }

    /// Copy the next video frame into `output`; `None` while there is none.
    pub(crate) fn live_frame(
        &self,
        handle: &Handle,
        output: &mut [u16],
    ) -> DeviceResult<Option<Readout>> {
        let live = self.live()?;
        let bytes = output
            .len()
            .checked_mul(2)
            .ok_or_else(|| invalid("QHY frame buffer is too large"))?;
        if self.memory_bytes(handle)? > bytes || output.is_empty() {
            return Err(invalid("QHY frame buffer is too short"));
        }
        let mut frame = Readout {
            width: 0,
            height: 0,
            bits: 0,
            channels: 0,
        };
        // SAFETY: the buffer meets GetQHYCCDMemLength on this handle, as for single frames.
        let code = unsafe {
            (live.frame)(
                handle.0.as_ptr(),
                &raw mut frame.width,
                &raw mut frame.height,
                &raw mut frame.bits,
                &raw mut frame.channels,
                output.as_mut_ptr().cast(),
            )
        };
        // The SDK answers with its general error while no frame is ready.
        if code == ERROR {
            return Ok(None);
        }
        check("read QHY video frame", code)?;
        Ok(Some(frame))
    }

    fn live(&self) -> DeviceResult<Live> {
        self.live
            .ok_or_else(|| DeviceError::not_supported("QHY video mode"))
    }

    pub(crate) fn abort(&self, handle: &Handle) -> DeviceResult<()> {
        // SAFETY: the worker owns the handle and the camera's current exposure state.
        check("abort QHY exposure", unsafe {
            (self.abort)(handle.0.as_ptr())
        })
    }

    pub(crate) fn wheel_slots(&self, handle: &Handle) -> Option<u16> {
        let plugged = self.wheel_plugged?;
        self.wheel_status?;
        self.wheel_send?;
        // SAFETY: the wheel probe observes the currently open camera handle.
        if unsafe { plugged(handle.0.as_ptr()) } != 0 {
            return None;
        }
        self.get(handle, 44)
            .filter(|slots| (1.0..=16.0).contains(slots))
            .map(slot_count)
    }

    pub(crate) fn wheel_position(&self, handle: &Handle) -> DeviceResult<Option<u16>> {
        let status = self
            .wheel_status
            .ok_or_else(|| DeviceError::not_supported("QHY wheel status"))?;
        let mut buffer = [0; SDK_STR_BYTES];
        // SAFETY: the status buffer exceeds the length used by the SDK status API.
        check("read QHY wheel status", unsafe {
            status(handle.0.as_ptr(), buffer.as_mut_ptr())
        })?;
        let code =
            sdk_string(&buffer).ok_or_else(|| invalid("QHY did not report a filter position"))?;
        parse_wheel_position(&code)
    }

    pub(crate) fn move_wheel(&self, handle: &Handle, index: u16) -> DeviceResult<()> {
        let move_to = self
            .wheel_send
            .ok_or_else(|| DeviceError::not_supported("QHY wheel movement"))?;
        let slot = CString::new(format!("{index:X}"))
            .map_err(|_| DeviceError::invalid("invalid QHY filter slot"))?;
        // SAFETY: caller validates a single hexadecimal slot digit; the buffer remains live.
        check("move QHY filter wheel", unsafe {
            move_to(handle.0.as_ptr(), slot.as_ptr(), 1)
        })
    }
}

impl Drop for Sdk {
    fn drop(&mut self) {
        // SAFETY: worker handles are closed before the initialized SDK resource is released.
        unsafe { (self.release)() };
    }
}

unsafe extern "system" fn noop_release() -> u32 {
    0
}

#[allow(
    clippy::cast_sign_loss,
    reason = "The SDK slot count is checked against 1 through 16."
)]
fn slot_count(slots: f64) -> u16 {
    slots as u16
}

fn parse_wheel_position(code: &str) -> DeviceResult<Option<u16>> {
    match code {
        "N" | "/" => Ok(None),
        code => u16::from_str_radix(code, 16)
            .map(Some)
            .map_err(|_| invalid("QHY returned an invalid filter position")),
    }
}

fn sdk_string(buffer: &[u8]) -> Option<String> {
    CStr::from_bytes_until_nul(buffer)
        .ok()?
        .to_str()
        .ok()
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

fn invalid(message: &str) -> DeviceError {
    DeviceError::new(ErrorKind::Driver, message)
}

#[derive(Debug, Error)]
#[error("native status 0x{0:08x}")]
struct NativeStatus(u32);

fn native_error(action: &str, code: u32) -> DeviceError {
    DeviceError::new(
        ErrorKind::Driver,
        format!("could not {action} (0x{code:08x})"),
    )
    .with_source(NativeStatus(code))
}

fn check(action: &str, code: u32) -> DeviceResult<()> {
    if code == 0 {
        Ok(())
    } else {
        Err(native_error(action, code))
    }
}

/// The SDK functions of one color camera, answered by the calling thread.
#[cfg(test)]
pub(crate) mod fake {
    use std::cell::{Cell, RefCell};

    use super::*;

    thread_local! {
        /// Stream mode of the last initialization.
        pub(crate) static MODE: Cell<u8> = const { Cell::new(9) };
        /// Values by control id.
        pub(crate) static PARAMS: RefCell<[f64; 100]> = const { RefCell::new([0.0; 100]) };
        static REGION: Cell<(u32, u32)> = const { Cell::new((0, 0)) };
        static POLLS: Cell<u32> = const { Cell::new(0) };
    }

    unsafe extern "system" fn global() -> u32 {
        0
    }
    unsafe extern "system" fn single(_: Ptr) -> u32 {
        0
    }
    unsafe extern "system" fn read_id(_: u32, _: *mut c_char) -> u32 {
        ERROR
    }
    unsafe extern "system" fn open(_: *const c_char) -> Ptr {
        NonNull::<u64>::dangling().as_ptr().cast()
    }
    unsafe extern "system" fn stream(_: Ptr, mode: u8) -> u32 {
        MODE.set(mode);
        // A real camera forgets its settings when it is opened again.
        PARAMS.with_borrow_mut(|params| *params = [0.0; 100]);
        0
    }
    unsafe extern "system" fn value(_: Ptr, _: u32) -> u32 {
        0
    }
    unsafe extern "system" fn bin(_: Ptr, _: u32, _: u32) -> u32 {
        0
    }
    unsafe extern "system" fn region(_: Ptr, _: u32, _: u32, width: u32, height: u32) -> u32 {
        REGION.set((width, height));
        0
    }
    unsafe extern "system" fn chip(
        _: Ptr,
        _: *mut f64,
        _: *mut f64,
        _: *mut u32,
        _: *mut u32,
        _: *mut f64,
        _: *mut f64,
        _: *mut u32,
    ) -> u32 {
        ERROR
    }
    unsafe extern "system" fn get(_: Ptr, id: u32) -> f64 {
        PARAMS.with_borrow(|params| params[id as usize])
    }
    unsafe extern "system" fn set(_: Ptr, id: u32, value: f64) -> u32 {
        PARAMS.with_borrow_mut(|params| params[id as usize] = value);
        0
    }
    unsafe extern "system" fn range(_: Ptr, _: u32, _: *mut f64, _: *mut f64, _: *mut f64) -> u32 {
        ERROR
    }
    unsafe extern "system" fn memory(_: Ptr) -> u32 {
        let (width, height) = REGION.get();
        width * height * 2
    }
    unsafe extern "system" fn frame(
        _: Ptr,
        width: *mut u32,
        height: *mut u32,
        bits: *mut u32,
        channels: *mut u32,
        _: *mut u8,
    ) -> u32 {
        POLLS.set(POLLS.get() + 1);
        if POLLS.get() == 1 {
            return ERROR;
        }
        let (w, h) = REGION.get();
        // SAFETY: the caller passes four writable integers.
        unsafe { (*width, *height, *bits, *channels) = (w, h, 16, 1) };
        0
    }

    pub(crate) fn sdk() -> Sdk {
        Sdk {
            _library: None,
            live: Some(Live {
                begin: single,
                frame,
                stop: single,
            }),
            release: global,
            scan: global,
            id: read_id,
            model: None,
            open,
            close: single,
            initialize_camera: single,
            stream,
            bits: value,
            debayer: None,
            binning: bin,
            resolution: region,
            effective: None,
            chip,
            control: value,
            get,
            set,
            range,
            shutter: None,
            cooler: None,
            start: single,
            remaining: single,
            memory,
            single_frame: frame,
            abort: single,
            wheel_plugged: None,
            wheel_status: None,
            wheel_send: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_hexadecimal_slots_and_wheel_motion_markers() {
        assert_eq!(parse_wheel_position("A").unwrap(), Some(10));
        assert_eq!(parse_wheel_position("N").unwrap(), None);
        assert_eq!(parse_wheel_position("/").unwrap(), None);
        assert!(parse_wheel_position("busy").is_err());
    }
}
