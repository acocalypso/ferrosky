// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016-2026 the N.I.N.A. contributors
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/SDK/CameraSDKs/ASISDK/ASICameraDll.cs

//! The SDK ABI and checked wrappers around the resolved native symbols.

#![allow(unsafe_code)] // All SDK ABI calls and pointer conversions are confined to this module.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{c_int, c_long, c_uchar};
use std::mem::MaybeUninit;
use std::path::Path;
use std::sync::Mutex;

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_sdk_zwo::Library;

pub(crate) const GAIN: i32 = 0;
pub(crate) const EXPOSURE: i32 = 1;
pub(crate) const OFFSET: i32 = 5;
pub(crate) const USB_LIMIT: i32 = 6;
pub(crate) const TEMPERATURE: i32 = 8;
pub(crate) const COOLER_POWER: i32 = 15;
pub(crate) const TARGET_TEMPERATURE: i32 = 16;
pub(crate) const COOLER: i32 = 17;
pub(crate) const MONO_BIN: i32 = 18;
pub(crate) const DEW_HEATER: i32 = 21;
pub(crate) const RAW16: i32 = 2;

// Multiple handles to one installed library share the SDK's native process state.
static CALLS: Mutex<Shared> = Mutex::new(Shared {
    opened: BTreeSet::new(),
    serials: BTreeMap::new(),
});

struct Shared {
    /// The cameras this process has open.
    opened: BTreeSet<i32>,
    /// The serial numbers read so far; `None` for a camera without one.
    serials: BTreeMap<i32, Option<String>>,
}

/// How a stored device id names its camera.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CameraKey {
    /// The number the SDK gave it. It changes when the cameras are plugged in another way.
    Number(i32),
    /// The serial number, used where several cameras are the same model.
    Serial(String),
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct CameraInfo {
    name: [u8; 64],
    pub(crate) id: c_int,
    pub(crate) max_height: c_long,
    pub(crate) max_width: c_long,
    pub(crate) color: c_int,
    pub(crate) bayer: c_int,
    pub(crate) bins: [c_int; 16],
    formats: [c_int; 8],
    pub(crate) pixel_size: f64,
    pub(crate) shutter: c_int,
    guide_port: c_int,
    cooler: c_int,
    usb3_host: c_int,
    usb3_camera: c_int,
    pub(crate) electrons_per_adu: f32,
    pub(crate) bit_depth: c_int,
    trigger: c_int,
    unused: [u8; 16],
}

impl CameraInfo {
    pub(crate) fn name(&self) -> String {
        let end = self
            .name
            .iter()
            .position(|byte| *byte == 0)
            .unwrap_or(self.name.len());
        String::from_utf8_lossy(&self.name[..end]).trim().to_owned()
    }

    pub(crate) fn supports_raw16(&self) -> bool {
        self.formats
            .iter()
            .take_while(|format| **format != -1)
            .any(|format| *format == RAW16)
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct ControlCaps {
    name: [u8; 64],
    description: [u8; 128],
    pub(crate) max: c_long,
    pub(crate) min: c_long,
    pub(crate) default: c_long,
    auto: c_int,
    pub(crate) writable: c_int,
    pub(crate) control: c_int,
    unused: [u8; 32],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Roi {
    pub(crate) x: i32,
    pub(crate) y: i32,
    pub(crate) width: i32,
    pub(crate) height: i32,
    pub(crate) bin: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExposureState {
    Idle,
    Working,
    Ready,
    Failed,
}

macro_rules! api {
    ($($field:ident: $signature:ty = $symbol:literal),+ $(,)?) => {
        pub(crate) struct Sdk {
            $($field: $signature,)+
            /// Missing in old libraries.
            dropped: Option<unsafe extern "C" fn(c_int, *mut c_int) -> c_int>,
            /// Missing in old libraries.
            serial: Option<unsafe extern "C" fn(c_int, *mut [u8; 64]) -> c_int>,
            _library: Option<Library>,
        }

        impl Sdk {
            pub(crate) fn load(path: &Path) -> DeviceResult<Self> {
                let library = Library::load(path)?;
                Ok(Self {
                    $($field: {
                        // SAFETY: each symbol name is paired with its documented API signature.
                        // The function pointers cannot escape Sdk, which owns the library.
                        unsafe { library.resolve::<$signature>($symbol)? }
                    },)+
                    // SAFETY: as above; the export is optional.
                    dropped: unsafe { library.resolve(c"ASIGetDroppedFrames") }.ok(),
                    // SAFETY: as above. The function writes eight bytes.
                    serial: unsafe { library.resolve(c"ASIGetSerialNumber") }.ok(),
                    _library: Some(library),
                })
            }
        }
    };
}

api! {
    camera_count: unsafe extern "C" fn() -> c_int = c"ASIGetNumOfConnectedCameras",
    camera_info: unsafe extern "C" fn(*mut CameraInfo, c_int) -> c_int = c"ASIGetCameraProperty",
    open_camera: unsafe extern "C" fn(c_int) -> c_int = c"ASIOpenCamera",
    init_camera: unsafe extern "C" fn(c_int) -> c_int = c"ASIInitCamera",
    close_camera: unsafe extern "C" fn(c_int) -> c_int = c"ASICloseCamera",
    control_count: unsafe extern "C" fn(c_int, *mut c_int) -> c_int = c"ASIGetNumOfControls",
    control_caps: unsafe extern "C" fn(c_int, c_int, *mut ControlCaps) -> c_int = c"ASIGetControlCaps",
    control_get: unsafe extern "C" fn(c_int, c_int, *mut c_long, *mut c_int) -> c_int = c"ASIGetControlValue",
    control_set: unsafe extern "C" fn(c_int, c_int, c_long, c_int) -> c_int = c"ASISetControlValue",
    format_set: unsafe extern "C" fn(c_int, c_int, c_int, c_int, c_int) -> c_int = c"ASISetROIFormat",
    format_get: unsafe extern "C" fn(c_int, *mut c_int, *mut c_int, *mut c_int, *mut c_int) -> c_int = c"ASIGetROIFormat",
    origin_set: unsafe extern "C" fn(c_int, c_int, c_int) -> c_int = c"ASISetStartPos",
    origin_get: unsafe extern "C" fn(c_int, *mut c_int, *mut c_int) -> c_int = c"ASIGetStartPos",
    exp_start: unsafe extern "C" fn(c_int, c_int) -> c_int = c"ASIStartExposure",
    exp_stop: unsafe extern "C" fn(c_int) -> c_int = c"ASIStopExposure",
    exp_status: unsafe extern "C" fn(c_int, *mut c_int) -> c_int = c"ASIGetExpStatus",
    exp_data: unsafe extern "C" fn(c_int, *mut c_uchar, c_long) -> c_int = c"ASIGetDataAfterExp",
    video_start: unsafe extern "C" fn(c_int) -> c_int = c"ASIStartVideoCapture",
    video_stop: unsafe extern "C" fn(c_int) -> c_int = c"ASIStopVideoCapture",
    video_data: unsafe extern "C" fn(c_int, *mut c_uchar, c_long, c_int) -> c_int = c"ASIGetVideoData",
}

impl Sdk {
    /// The connected cameras. The SDK knows a camera only after this ran in the same process.
    pub(crate) fn cameras(&self) -> DeviceResult<Vec<CameraInfo>> {
        let mut shared = guard()?;
        // SAFETY: the library is live and the count function has no pointer arguments.
        let count = unsafe { (self.camera_count)() };
        if !(0..=128).contains(&count) {
            return Err(driver_error("invalid ASI camera count"));
        }
        let mut cameras = Vec::new();
        for index in 0..count {
            let mut result = MaybeUninit::<CameraInfo>::zeroed();
            // SAFETY: the SDK gets writable storage of the exact native CameraInfo size.
            let status = check(
                unsafe { (self.camera_info)(result.as_mut_ptr(), index) },
                "ASIGetCameraProperty",
            );
            if status.as_ref().is_err_and(|error| {
                matches!(error.kind, ErrorKind::NotFound | ErrorKind::Disconnected)
            }) {
                continue;
            }
            status?;
            // SAFETY: the object is zero-initialized and its fields accept all bit patterns.
            cameras.push(unsafe { result.assume_init() });
        }
        // Another camera can get the number of one that was unplugged.
        shared
            .serials
            .retain(|id, _| cameras.iter().any(|camera: &CameraInfo| camera.id == *id));
        Ok(cameras)
    }

    /// The connected cameras, with the serial numbers where several are the same model.
    pub(crate) fn inventory(&self) -> DeviceResult<Vec<(CameraInfo, Option<String>)>> {
        let cameras = self.cameras()?;
        let twins = |name: &str| cameras.iter().filter(|c| c.name() == name).count() > 1;
        cameras
            .iter()
            .map(|camera| {
                let serial = if twins(&camera.name()) {
                    self.serial(camera.id)?
                } else {
                    None
                };
                Ok((*camera, serial))
            })
            .collect()
    }

    /// The camera with `key`, as the SDK lists it now.
    pub(crate) fn find(&self, key: &CameraKey) -> DeviceResult<CameraInfo> {
        for camera in self.cameras()? {
            let found = match key {
                CameraKey::Number(id) => camera.id == *id,
                CameraKey::Serial(serial) => self.serial(camera.id)?.as_ref() == Some(serial),
            };
            if found {
                return Ok(camera);
            }
        }
        Err(
            DeviceError::new(ErrorKind::Disconnected, "the ASI camera is not plugged in")
                .with_reason("device-not-plugged-in"),
        )
    }

    /// The serial number of a camera; `None` if it has none or another program uses it.
    fn serial(&self, id: i32) -> DeviceResult<Option<String>> {
        let mut shared = guard()?;
        if let Some(serial) = shared.serials.get(&id) {
            return Ok(serial.clone());
        }
        let Some(read) = self.serial else {
            return Ok(None);
        };
        let open = shared.opened.contains(&id);
        // SAFETY: the calls take the scalar camera ID, and the buffer is larger than the eight
        // bytes of a serial number. A camera that was closed before is closed again.
        let bytes = unsafe {
            if !open && (self.open_camera)(id) != 0 {
                return Ok(None);
            }
            let mut bytes = [0; 64];
            let code = read(id, &raw mut bytes);
            if !open {
                (self.close_camera)(id);
            }
            (code == 0).then_some(bytes)
        };
        let serial = bytes
            .as_ref()
            .and_then(|bytes| bytes.first_chunk())
            .map(|bytes| u64::from_be_bytes(*bytes))
            .filter(|serial| *serial != 0)
            .map(|serial| format!("{serial:016x}"));
        shared.serials.insert(id, serial);
        Ok(shared.serials.get(&id).cloned().flatten())
    }

    pub(crate) fn open(&self, id: i32) -> DeviceResult<()> {
        let opened = &mut guard()?.opened;
        if opened.contains(&id) {
            return Err(DeviceError::busy(
                "ASI camera is already open in this process",
            ));
        }
        // SAFETY: all three calls take the SDK's scalar camera ID and the library is live.
        unsafe {
            check((self.open_camera)(id), "ASIOpenCamera")?;
            if let Err(error) = check((self.init_camera)(id), "ASIInitCamera") {
                (self.close_camera)(id);
                return Err(error);
            }
        }
        opened.insert(id);
        Ok(())
    }

    pub(crate) fn close(&self, id: i32) -> DeviceResult<()> {
        let opened = &mut guard()?.opened;
        // SAFETY: the handle is live and this method is called for a camera owned by the worker.
        let result = check(unsafe { (self.close_camera)(id) }, "ASICloseCamera");
        if result.is_ok()
            || result
                .as_ref()
                .is_err_and(|error| error.kind == ErrorKind::Disconnected)
        {
            opened.remove(&id);
        }
        result
    }

    pub(crate) fn controls(&self, id: i32) -> DeviceResult<Vec<ControlCaps>> {
        let _guard = guard()?;
        let mut count = 0;
        // SAFETY: count is writable and has the native integer width.
        check(
            unsafe { (self.control_count)(id, &raw mut count) },
            "ASIGetNumOfControls",
        )?;
        if !(0..=512).contains(&count) {
            return Err(driver_error("invalid ASI control count"));
        }
        (0..count)
            .map(|index| {
                let mut result = MaybeUninit::<ControlCaps>::zeroed();
                // SAFETY: the SDK gets writable storage of the exact native ControlCaps size.
                check(
                    unsafe { (self.control_caps)(id, index, result.as_mut_ptr()) },
                    "ASIGetControlCaps",
                )?;
                // SAFETY: the object is zero-initialized and its fields accept all bit patterns.
                Ok(unsafe { result.assume_init() })
            })
            .collect()
    }

    pub(crate) fn get(&self, id: i32, control: i32) -> DeviceResult<i64> {
        let _guard = guard()?;
        let (mut value, mut auto) = (0, 0);
        // SAFETY: both outputs are writable with the widths in the SDK signature.
        check(
            unsafe { (self.control_get)(id, control, &raw mut value, &raw mut auto) },
            "ASIGetControlValue",
        )?;
        Ok(long_value(value))
    }

    pub(crate) fn set(&self, id: i32, control: i32, value: i64) -> DeviceResult<()> {
        let _guard = guard()?;
        #[cfg(any(windows, target_pointer_width = "32"))]
        let value = c_long::try_from(value)
            .map_err(|_| DeviceError::invalid("ASI control exceeds native value range"))?;
        // SAFETY: the scalar inputs match the native signature. Zero disables auto control.
        check(
            unsafe { (self.control_set)(id, control, value, 0) },
            "ASISetControlValue",
        )
    }

    pub(crate) fn set_roi(&self, id: i32, roi: Roi) -> DeviceResult<()> {
        let _guard = guard()?;
        // SAFETY: scalar inputs match the SDK signature. Validation of the ROI is done upstream.
        unsafe {
            check(
                (self.format_set)(id, roi.width, roi.height, roi.bin, RAW16),
                "ASISetROIFormat",
            )?;
            check((self.origin_set)(id, roi.x, roi.y), "ASISetStartPos")
        }
    }

    pub(crate) fn roi(&self, id: i32) -> DeviceResult<Roi> {
        let _guard = guard()?;
        self.read_roi(id)
    }

    fn read_roi(&self, id: i32) -> DeviceResult<Roi> {
        let (mut width, mut height, mut bin, mut format, mut x, mut y) = (0, 0, 0, -1, 0, 0);
        // SAFETY: all SDK out-parameters point to writable native integers.
        unsafe {
            check(
                (self.format_get)(
                    id,
                    &raw mut width,
                    &raw mut height,
                    &raw mut bin,
                    &raw mut format,
                ),
                "ASIGetROIFormat",
            )?;
            check(
                (self.origin_get)(id, &raw mut x, &raw mut y),
                "ASIGetStartPos",
            )?;
        }
        if format != RAW16 {
            return Err(driver_error(
                "ASI camera selected a format other than RAW16",
            ));
        }
        Ok(Roi {
            x,
            y,
            width,
            height,
            bin,
        })
    }

    pub(crate) fn start(&self, id: i32, light: bool) -> DeviceResult<()> {
        let _guard = guard()?;
        // SAFETY: the scalar inputs are the camera ID and an ASI_BOOL (dark when nonzero).
        check(
            unsafe { (self.exp_start)(id, i32::from(!light)) },
            "ASIStartExposure",
        )
    }

    pub(crate) fn abort(&self, id: i32) -> DeviceResult<()> {
        let _guard = guard()?;
        // SAFETY: the scalar camera ID is accepted by the live library.
        check(unsafe { (self.exp_stop)(id) }, "ASIStopExposure")
    }

    pub(crate) fn exposure_state(&self, id: i32) -> DeviceResult<ExposureState> {
        let _guard = guard()?;
        let mut status = -1;
        // SAFETY: status is writable and has the width of the native enumeration.
        check(
            unsafe { (self.exp_status)(id, &raw mut status) },
            "ASIGetExpStatus",
        )?;
        match status {
            0 => Ok(ExposureState::Idle),
            1 => Ok(ExposureState::Working),
            2 => Ok(ExposureState::Ready),
            3 => Ok(ExposureState::Failed),
            _ => Err(driver_error("unknown ASI exposure status")),
        }
    }

    pub(crate) fn download(&self, id: i32, expected: Roi, pixels: &mut [u16]) -> DeviceResult<()> {
        let _guard = guard()?;
        let len = self.frame_bytes(id, expected, pixels.len())?;
        // SAFETY: RAW16 format and live pixel dimensions were verified while holding the call
        // lock. The output slice is writable for exactly the supplied byte count.
        check(
            unsafe { (self.exp_data)(id, pixels.as_mut_ptr().cast(), len) },
            "ASIGetDataAfterExp",
        )
    }
}

impl Sdk {
    /// Bytes of a frame of `pixels`, after a check that the camera still reads `expected`.
    fn frame_bytes(&self, id: i32, expected: Roi, pixels: usize) -> DeviceResult<c_long> {
        let actual = self.read_roi(id)?;
        if actual != expected {
            return Err(driver_error("ASI image geometry changed before download"));
        }
        usize::try_from(actual.width)
            .ok()
            .zip(usize::try_from(actual.height).ok())
            .and_then(|(width, height)| width.checked_mul(height))
            .filter(|count| *count != 0 && *count == pixels)
            .and_then(|count| count.checked_mul(size_of::<u16>()))
            .and_then(|bytes| c_long::try_from(bytes).ok())
            .ok_or_else(|| driver_error("ASI frame buffer does not match the native geometry"))
    }

    pub(crate) fn start_video(&self, id: i32) -> DeviceResult<()> {
        let _guard = guard()?;
        // SAFETY: the scalar camera ID is accepted by the live library.
        check(unsafe { (self.video_start)(id) }, "ASIStartVideoCapture")
    }

    pub(crate) fn stop_video(&self, id: i32) -> DeviceResult<()> {
        let _guard = guard()?;
        // SAFETY: the scalar camera ID is accepted by the live library.
        check(unsafe { (self.video_stop)(id) }, "ASIStopVideoCapture")
    }

    /// Copy the next video frame into `pixels`; `false` while there is none. It does not wait,
    /// so that the call lock stays free for other cameras.
    pub(crate) fn video_frame(
        &self,
        id: i32,
        expected: Roi,
        pixels: &mut [u16],
    ) -> DeviceResult<bool> {
        let _guard = guard()?;
        let len = self.frame_bytes(id, expected, pixels.len())?;
        // SAFETY: RAW16 format and dimensions were verified under the call lock, and the slice
        // is writable for exactly the supplied byte count.
        let code = unsafe { (self.video_data)(id, pixels.as_mut_ptr().cast(), len, 0) };
        if code == 11 {
            return Ok(false);
        }
        check(code, "ASIGetVideoData")?;
        Ok(true)
    }

    /// Frames the SDK dropped since the video mode started.
    pub(crate) fn dropped_frames(&self, id: i32) -> DeviceResult<u64> {
        let Some(dropped) = self.dropped else {
            return Ok(0);
        };
        let _guard = guard()?;
        let mut count = 0;
        // SAFETY: the output points to one writable C integer.
        check(
            unsafe { dropped(id, &raw mut count) },
            "ASIGetDroppedFrames",
        )?;
        Ok(u64::try_from(count).unwrap_or(0))
    }
}

pub(crate) fn long_value(value: c_long) -> i64 {
    #[cfg(any(windows, target_pointer_width = "32"))]
    {
        i64::from(value)
    }
    #[cfg(not(any(windows, target_pointer_width = "32")))]
    {
        value
    }
}

fn guard() -> DeviceResult<std::sync::MutexGuard<'static, Shared>> {
    CALLS
        .lock()
        .map_err(|_| DeviceError::new(ErrorKind::Internal, "ASI library call lock was poisoned"))
}

fn check(code: i32, operation: &'static str) -> DeviceResult<()> {
    let kind = match code {
        0 => return Ok(()),
        1 => ErrorKind::NotFound,
        2 | 4 | 5 => ErrorKind::Disconnected,
        3 | 9 | 17 => ErrorKind::NotSupported,
        8 | 10 => ErrorKind::InvalidArgument,
        11 => ErrorKind::Timeout,
        12 | 14 | 15 => ErrorKind::Busy,
        _ => ErrorKind::Driver,
    };
    Err(DeviceError::new(
        kind,
        format!("{operation} returned ASI error {code}"),
    ))
}

fn driver_error(message: &str) -> DeviceError {
    DeviceError::new(ErrorKind::Driver, message)
}

/// The SDK functions, answered by the calling thread.
#[cfg(test)]
pub(crate) mod fake {
    use std::cell::Cell;

    use super::*;

    thread_local! {
        pub(crate) static REMOVED: Cell<bool> = const { Cell::new(false) };
        /// The serial numbers of the connected cameras; camera `n` is entry `n`.
        pub(crate) static PLUGGED: Cell<&'static [u8]> = const { Cell::new(&[]) };
        static COUNTED: Cell<bool> = const { Cell::new(false) };
        static OPEN: Cell<i32> = const { Cell::new(-1) };
        static POLLS: Cell<u32> = const { Cell::new(0) };
        static ROI: Cell<[i32; 5]> = const { Cell::new([0; 5]) };
    }

    impl ControlCaps {
        pub(crate) fn writable(control: i32, min: c_long, max: c_long) -> Self {
            Self {
                name: [0; 64],
                description: [0; 128],
                max,
                min,
                default: min,
                auto: 0,
                writable: 1,
                control,
                unused: [0; 32],
            }
        }
    }

    unsafe extern "C" fn count() -> c_int {
        COUNTED.set(true);
        c_int::try_from(PLUGGED.get().len()).unwrap()
    }
    unsafe extern "C" fn info(info: *mut CameraInfo, index: c_int) -> c_int {
        // SAFETY: the caller passes writable storage for one camera.
        let info = unsafe { &mut *info };
        info.id = index;
        info.name[..6].copy_from_slice(b"ASI533");
        info.formats = [RAW16, -1, 0, 0, 0, 0, 0, 0];
        info.bins[0] = 1;
        (info.max_width, info.max_height, info.bit_depth) = (64, 32, 14);
        info.pixel_size = 3.76;
        0
    }
    /// Like the real library: a camera is unknown until the cameras were counted.
    unsafe extern "C" fn open(id: c_int) -> c_int {
        if !COUNTED.get() || usize::try_from(id).unwrap() >= PLUGGED.get().len() {
            return 2;
        }
        OPEN.set(id);
        0
    }
    unsafe extern "C" fn close(_: c_int) -> c_int {
        OPEN.set(-1);
        0
    }
    unsafe extern "C" fn serial(id: c_int, bytes: *mut [u8; 64]) -> c_int {
        if OPEN.get() != id {
            return 4;
        }
        // SAFETY: the caller passes a writable buffer.
        unsafe { (*bytes)[7] = PLUGGED.get()[usize::try_from(id).unwrap()] };
        0
    }
    unsafe extern "C" fn ok(_: c_int) -> c_int {
        0
    }
    unsafe extern "C" fn integer(_: c_int, value: *mut c_int) -> c_int {
        // SAFETY: the caller passes a writable integer.
        unsafe { *value = 4 };
        0
    }
    unsafe extern "C" fn control_caps(_: c_int, _: c_int, caps: *mut ControlCaps) -> c_int {
        // SAFETY: the caller passes writable storage for one control.
        unsafe { *caps = ControlCaps::writable(EXPOSURE, 1, 1_000_000) };
        0
    }
    unsafe extern "C" fn control_get(_: c_int, _: c_int, _: *mut c_long, _: *mut c_int) -> c_int {
        3
    }
    unsafe extern "C" fn control_set(_: c_int, _: c_int, _: c_long, _: c_int) -> c_int {
        0
    }
    unsafe extern "C" fn format_set(_: c_int, w: c_int, h: c_int, bin: c_int, _: c_int) -> c_int {
        let [x, y, ..] = ROI.get();
        ROI.set([x, y, w, h, bin]);
        0
    }
    unsafe extern "C" fn format_get(
        _: c_int,
        w: *mut c_int,
        h: *mut c_int,
        bin: *mut c_int,
        format: *mut c_int,
    ) -> c_int {
        let [_, _, width, height, binning] = ROI.get();
        // SAFETY: the caller passes four writable integers.
        unsafe { [*w, *h, *bin, *format] = [width, height, binning, RAW16] };
        0
    }
    unsafe extern "C" fn origin_set(_: c_int, x: c_int, y: c_int) -> c_int {
        let [_, _, w, h, bin] = ROI.get();
        ROI.set([x, y, w, h, bin]);
        0
    }
    unsafe extern "C" fn origin_get(_: c_int, x: *mut c_int, y: *mut c_int) -> c_int {
        let [left, top, ..] = ROI.get();
        // SAFETY: the caller passes two writable integers.
        unsafe { [*x, *y] = [left, top] };
        0
    }
    unsafe extern "C" fn exp_start(_: c_int, _: c_int) -> c_int {
        0
    }
    unsafe extern "C" fn exp_data(_: c_int, _: *mut c_uchar, _: c_long) -> c_int {
        0
    }
    unsafe extern "C" fn video_data(_: c_int, _: *mut c_uchar, _: c_long, _: c_int) -> c_int {
        if REMOVED.get() {
            return 5;
        }
        POLLS.set(POLLS.get() + 1);
        if POLLS.get() == 1 { 11 } else { 0 }
    }

    pub(crate) fn sdk() -> Sdk {
        Sdk {
            camera_count: count,
            camera_info: info,
            open_camera: open,
            init_camera: ok,
            close_camera: close,
            control_count: integer,
            control_caps,
            control_get,
            control_set,
            format_set,
            format_get,
            origin_set,
            origin_get,
            exp_start,
            exp_stop: ok,
            exp_status: integer,
            exp_data,
            video_start: ok,
            video_stop: ok,
            video_data,
            dropped: Some(integer),
            serial: Some(serial),
            _library: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::mem::{offset_of, size_of};

    use super::*;

    #[test]
    fn native_layout_selects_c_long_width() {
        if size_of::<c_long>() == 8 {
            assert_eq!(size_of::<CameraInfo>(), 248);
            assert_eq!(offset_of!(CameraInfo, max_height), 72);
            assert_eq!(offset_of!(CameraInfo, pixel_size), 192);
            assert_eq!(size_of::<ControlCaps>(), 264);
            assert_eq!(offset_of!(ControlCaps, control), 224);
        } else {
            assert_eq!(offset_of!(CameraInfo, max_height), 68);
            assert_eq!(size_of::<ControlCaps>(), 248);
            assert_eq!(offset_of!(ControlCaps, control), 212);
            if align_of::<f64>() == 8 {
                assert_eq!(size_of::<CameraInfo>(), 240);
                assert_eq!(offset_of!(CameraInfo, pixel_size), 184);
            }
        }
    }
}
