// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/SDK/CameraSDKs/PlayerOneSDK/PlayerOnePInvoke.cs

//! Player One C ABI and camera ownership on dedicated worker threads.

#![allow(unsafe_code)] // All native symbols and native buffer access are isolated here.

use std::ffi::c_long;
use std::mem::MaybeUninit;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use ferrosky_core::clock::Clock;
use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_core::frame::{FramePool, PixelsMut, RawFrame, SensorType};
use ferrosky_equipment::{
    CameraCaps, CameraStatus, ExposureRequest, RangeCaps, StreamRequest, SubFrame,
};
use ferrosky_sdk_zwo::Library;

const RAW16: i32 = 1;
const EXPOSURE: i32 = 0;
const GAIN: i32 = 1;
const OFFSET: i32 = 7;
const MAX_PIXELS: usize = 128 * 1024 * 1024;
const SINGLE_FRAME: i32 = 1;
const VIDEO: i32 = 0;
/// The nap between two polls of the video mode while no frame is ready.
const VIDEO_POLL: Duration = Duration::from_millis(1);

#[repr(C)]
#[derive(Clone)]
pub(super) struct Properties {
    camera_name: [u8; 256],
    custom_id: [u8; 16],
    id: i32,
    width: i32,
    height: i32,
    bit_depth: i32,
    color: i32,
    st4: i32,
    cooler: i32,
    usb3: i32,
    bayer: i32,
    pixel_size: f64,
    serial: [u8; 64],
    sensor: [u8; 32],
    local_path: [u8; 256],
    bins: [i32; 8],
    formats: [i32; 8],
    reserved: [u8; 256],
}

#[repr(C)]
#[derive(Clone, Copy)]
union ConfigValue {
    integer: c_long,
    floating: f64,
}

#[repr(C)]
struct Attributes {
    auto: i32,
    writable: i32,
    readable: i32,
    property: i32,
    value_type: i32,
    max: ConfigValue,
    min: ConfigValue,
    default: ConfigValue,
    name: [u8; 64],
    description: [u8; 128],
    reserved: [u8; 64],
}

type StatusFn = unsafe extern "C" fn(i32) -> i32;
type IntegerFn = unsafe extern "C" fn(i32, i32) -> i32;
type PairFn = unsafe extern "C" fn(i32, i32, i32) -> i32;
type ReadPairFn = unsafe extern "C" fn(i32, *mut i32, *mut i32) -> i32;

pub(super) struct Sdk {
    _library: Option<Library>,
    count: unsafe extern "C" fn() -> i32,
    properties: unsafe extern "C" fn(i32, *mut Properties) -> i32,
    open: StatusFn,
    init: StatusFn,
    close: StatusFn,
    config: unsafe extern "C" fn(i32, i32, ConfigValue, i32) -> i32,
    attributes: unsafe extern "C" fn(i32, i32, *mut Attributes) -> i32,
    get_config: unsafe extern "C" fn(i32, i32, *mut ConfigValue, *mut i32) -> i32,
    bin: IntegerFn,
    format: IntegerFn,
    size: PairFn,
    position: PairFn,
    read_size: ReadPairFn,
    start: IntegerFn,
    stop: StatusFn,
    ready: unsafe extern "C" fn(i32, *mut i32) -> i32,
    image: unsafe extern "C" fn(i32, *mut u16, i32, i32) -> i32,
    dropped: Option<unsafe extern "C" fn(i32, *mut i32) -> i32>,
}

impl Sdk {
    pub(super) fn load(path: &Path) -> DeviceResult<Self> {
        let library = Library::load(path)?;
        // SAFETY: the types above match Player One's published ABI. The owning library
        // remains alive with every resolved entry point, all confined to this thread.
        unsafe {
            Ok(Self {
                count: library.resolve(c"POAGetCameraCount")?,
                properties: library.resolve(c"POAGetCameraProperties")?,
                open: library.resolve(c"POAOpenCamera")?,
                init: library.resolve(c"POAInitCamera")?,
                close: library.resolve(c"POACloseCamera")?,
                config: library.resolve(c"POASetConfig")?,
                attributes: library.resolve(c"POAGetConfigAttributesByConfigID")?,
                get_config: library.resolve(c"POAGetConfig")?,
                bin: library.resolve(c"POASetImageBin")?,
                format: library.resolve(c"POASetImageFormat")?,
                size: library.resolve(c"POASetImageSize")?,
                position: library.resolve(c"POASetImageStartPos")?,
                read_size: library.resolve(c"POAGetImageSize")?,
                start: library.resolve(c"POAStartExposure")?,
                stop: library.resolve(c"POAStopExposure")?,
                ready: library.resolve(c"POAImageReady")?,
                image: library.resolve(c"POAGetImageData")?,
                dropped: library.resolve(c"POAGetDroppedImagesCount").ok(),
                _library: Some(library),
            })
        }
    }

    pub(super) fn inventory(&self) -> DeviceResult<Vec<Properties>> {
        // SAFETY: the live SDK owns its enumeration table.
        let count = unsafe { (self.count)() };
        if !(0..=256).contains(&count) {
            return Err(DeviceError::new(
                ErrorKind::Driver,
                "invalid Player One camera count",
            ));
        }
        (0..count)
            .filter_map(|index| {
                let mut properties = MaybeUninit::<Properties>::zeroed();
                // SAFETY: the output struct has the vendor's C layout and is fully zero initialized.
                let result = unsafe { (self.properties)(index, properties.as_mut_ptr()) };
                if result == 6 {
                    return None;
                }
                Some(check("POAGetCameraProperties", result).map(|()| {
                    // SAFETY: on success the SDK wrote a valid value; all fields admit zero.
                    unsafe { properties.assume_init() }
                }))
            })
            .collect()
    }
}

impl Properties {
    pub(super) fn identity(&self) -> String {
        let serial = text(&self.serial);
        if serial.is_empty() {
            format!("id-{}", self.id)
        } else {
            format!("sn-{serial}")
        }
    }

    pub(super) fn name(&self) -> String {
        text(&self.camera_name)
    }

    fn capabilities(&self) -> DeviceResult<CameraCaps> {
        let width = as_dimension(self.width)?;
        let height = as_dimension(self.height)?;
        pixel_count(width, height)?;
        if !self
            .formats
            .iter()
            .take_while(|format| **format >= 0)
            .any(|format| *format == RAW16)
        {
            return Err(DeviceError::not_supported("Player One RAW16 capture"));
        }
        let sensor_type = if self.color == 0 {
            SensorType::Monochrome
        } else {
            match self.bayer {
                0 => SensorType::Rggb,
                1 => SensorType::Bggr,
                2 => SensorType::Grbg,
                3 => SensorType::Gbrg,
                _ => {
                    return Err(DeviceError::new(
                        ErrorKind::Driver,
                        "invalid Player One Bayer pattern",
                    ));
                }
            }
        };
        let binning_modes = self
            .bins
            .iter()
            .take_while(|bin| **bin > 0)
            .filter_map(|bin| u8::try_from(*bin).ok())
            .collect::<Vec<_>>();
        if !binning_modes.contains(&1) {
            return Err(DeviceError::new(
                ErrorKind::Driver,
                "Player One camera did not advertise unbinned capture",
            ));
        }
        Ok(CameraCaps {
            width,
            height,
            bit_depth: u8::try_from(self.bit_depth)
                .ok()
                .filter(|depth| (1..=16).contains(depth))
                .unwrap_or(16),
            pixel_size_um: self.pixel_size,
            sensor_type,
            max_bin: binning_modes.iter().copied().max().unwrap_or(1),
            binning_modes,
            sensor_name: text(&self.sensor),
            can_subframe: true,
            ..CameraCaps::default()
        })
    }
}

struct Exposure {
    roi: SubFrame,
    started: jiff::Timestamp,
    duration: Duration,
}

pub(super) struct Camera {
    sdk: Sdk,
    identity: String,
    id: Option<i32>,
    caps: CameraCaps,
    clock: Arc<dyn Clock>,
    bin: u8,
    exposure: Option<Exposure>,
    /// The exposure that repeats while the video mode runs.
    video: Option<Exposure>,
}

impl Camera {
    pub(super) fn new(path: &Path, identity: String, clock: Arc<dyn Clock>) -> DeviceResult<Self> {
        Ok(Self {
            sdk: Sdk::load(path)?,
            identity,
            id: None,
            caps: CameraCaps::default(),
            clock,
            bin: 1,
            exposure: None,
            video: None,
        })
    }

    pub(super) fn connect(&mut self) -> DeviceResult<()> {
        if self.id.is_some() {
            return Ok(());
        }
        let camera = self
            .sdk
            .inventory()?
            .into_iter()
            .find(|camera| camera.identity() == self.identity)
            .ok_or_else(|| {
                DeviceError::new(ErrorKind::NotFound, "Player One camera no longer present")
            })?;
        let mut caps = camera.capabilities()?;
        let id = camera.id;
        // SAFETY: id came from the same loaded SDK through its device inventory.
        check("POAOpenCamera", unsafe { (self.sdk.open)(id) })?;
        self.id = Some(id);
        // SAFETY: this camera was just opened successfully.
        if let Err(error) = check("POAInitCamera", unsafe { (self.sdk.init)(id) }) {
            let _ = self.disconnect();
            return Err(error);
        }
        if let Some((min, max, _)) = self.integer_limits(EXPOSURE) {
            caps.exposure_min_s = host_integer(min.max(0)) as f64 / 1_000_000.0;
            caps.exposure_max_s = host_integer(max.max(min)) as f64 / 1_000_000.0;
        }
        caps.gain = range(self.integer_limits(GAIN));
        caps.offset = range(self.integer_limits(OFFSET));
        self.caps = caps;
        self.bin = 1;
        Ok(())
    }

    fn id(&self) -> DeviceResult<i32> {
        self.id.ok_or_else(DeviceError::not_connected)
    }

    pub(super) fn disconnect(&mut self) -> DeviceResult<()> {
        let Some(id) = self.id else { return Ok(()) };
        let _ = self.stop_video();
        if self.exposure.take().is_some() {
            // SAFETY: the camera was opened by this worker.
            let _ = unsafe { (self.sdk.stop)(id) };
        }
        // SAFETY: closes only the handle opened by this worker.
        check("POACloseCamera", unsafe { (self.sdk.close)(id) })?;
        self.id = None;
        Ok(())
    }

    pub(super) fn capabilities(&self) -> DeviceResult<CameraCaps> {
        self.id()?;
        Ok(self.caps.clone())
    }

    pub(super) fn status(&self) -> DeviceResult<CameraStatus> {
        self.id()?;
        Ok(CameraStatus {
            gain: self
                .get_integer(GAIN)
                .and_then(|value| i32::try_from(host_integer(value)).ok()),
            offset: self
                .get_integer(OFFSET)
                .and_then(|value| i32::try_from(host_integer(value)).ok()),
            binning: self.bin,
            ..CameraStatus::default()
        })
    }

    pub(super) fn set_binning(&mut self, bin: u8) -> DeviceResult<()> {
        self.id()?;
        if self.busy() {
            return Err(DeviceError::busy("Player One exposure is in progress"));
        }
        if !self.caps.binning_modes.contains(&bin) {
            return Err(DeviceError::invalid("unsupported Player One binning"));
        }
        self.bin = bin;
        Ok(())
    }

    pub(super) fn set_gain(&self, value: i32) -> DeviceResult<()> {
        self.set_integer(GAIN, vendor_integer(value))
    }

    pub(super) fn set_offset(&self, value: i32) -> DeviceResult<()> {
        self.set_integer(OFFSET, vendor_integer(value))
    }

    fn busy(&self) -> bool {
        self.exposure.is_some() || self.video.is_some()
    }

    pub(super) fn start(&mut self, request: ExposureRequest) -> DeviceResult<()> {
        self.id()?;
        if self.busy() {
            return Err(DeviceError::busy("Player One exposure is in progress"));
        }
        let request = request.at_least(self.caps.exposure_min_s);
        self.exposure = Some(self.begin(request.subframe, request.duration, SINGLE_FRAME)?);
        Ok(())
    }

    pub(super) fn start_video(&mut self, request: StreamRequest) -> DeviceResult<()> {
        self.id()?;
        if self.busy() {
            return Err(DeviceError::busy("Player One exposure is in progress"));
        }
        self.video = Some(self.begin(request.subframe, request.duration, VIDEO)?);
        Ok(())
    }

    /// Set exposure and region, then start one frame or the video mode.
    fn begin(
        &self,
        subframe: Option<SubFrame>,
        duration: Duration,
        mode: i32,
    ) -> DeviceResult<Exposure> {
        let id = self.id()?;
        let roi = roi(&self.caps, self.bin, subframe)?;
        let micros = c_long::try_from(duration.as_micros())
            .map_err(|_| DeviceError::invalid("Player One exposure duration is too large"))?;
        if micros == 0 {
            return Err(DeviceError::invalid(
                "Player One exposure must be at least one microsecond",
            ));
        }
        self.set_integer(EXPOSURE, micros)?;
        let [width, height, x, y] = [roi.width, roi.height, roi.x, roi.y]
            .map(|value| i32::try_from(value).unwrap_or(i32::MAX));
        let started = self.clock.now();
        // SAFETY: all inputs fit the advertised geometry and the camera belongs to this thread.
        unsafe {
            check("POASetImageBin", (self.sdk.bin)(id, i32::from(self.bin)))?;
            check("POASetImageFormat", (self.sdk.format)(id, RAW16))?;
            check("POASetImageStartPos", (self.sdk.position)(id, 0, 0))?;
            check("POASetImageSize", (self.sdk.size)(id, width, height))?;
            check("POASetImageStartPos", (self.sdk.position)(id, x, y))?;
            let (mut actual_width, mut actual_height) = (0, 0);
            check(
                "POAGetImageSize",
                (self.sdk.read_size)(id, &raw mut actual_width, &raw mut actual_height),
            )?;
            if (width, height) != (actual_width, actual_height) {
                return Err(DeviceError::new(
                    ErrorKind::Driver,
                    "Player One camera changed the requested image size",
                ));
            }
            check("POAStartExposure", (self.sdk.start)(id, mode))?;
        }
        Ok(Exposure {
            roi,
            started,
            duration,
        })
    }

    pub(super) fn poll_video(&mut self, pool: &FramePool) -> DeviceResult<Option<RawFrame>> {
        let Some(video) = &self.video else {
            return Err(DeviceError::new(
                ErrorKind::Conflict,
                "no Player One stream is running",
            ));
        };
        let (roi, duration) = (video.roi, video.duration);
        if !self.image_waits()? {
            // This is the camera's own thread: a short nap keeps the poll from spinning.
            std::thread::sleep(VIDEO_POLL);
            return Ok(None);
        }
        let pixels = self.read_image(roi, pool)?;
        let now = self.clock.now();
        let started = now.checked_sub(duration).unwrap_or(now);
        Ok(Some(self.raw_frame(
            &Exposure {
                roi,
                started,
                duration,
            },
            pixels,
        )))
    }

    pub(super) fn video_lost(&self) -> DeviceResult<u64> {
        let id = self.id()?;
        let Some(dropped) = self.sdk.dropped.filter(|_| self.video.is_some()) else {
            return Ok(0);
        };
        let mut count = 0;
        // SAFETY: the camera is open and the output is one C int.
        check("POAGetDroppedImagesCount", unsafe {
            dropped(id, &raw mut count)
        })?;
        Ok(u64::try_from(count).unwrap_or(0))
    }

    pub(super) fn stop_video(&mut self) -> DeviceResult<()> {
        if self.video.take().is_none() {
            return Ok(());
        }
        // SAFETY: the open camera is owned by this worker.
        check("POAStopExposure", unsafe { (self.sdk.stop)(self.id()?) })
    }

    fn image_waits(&self) -> DeviceResult<bool> {
        let mut ready = 0;
        // SAFETY: the ID is owned and the SDK writes one POABool (C int).
        check("POAImageReady", unsafe {
            (self.sdk.ready)(self.id()?, &raw mut ready)
        })?;
        Ok(ready != 0)
    }

    fn read_image(&self, roi: SubFrame, pool: &FramePool) -> DeviceResult<PixelsMut> {
        let len = pixel_count(roi.width, roi.height)?;
        let capacity = i32::try_from(len * 2)
            .map_err(|_| DeviceError::invalid("Player One buffer is too large"))?;
        let mut pixels = pool.acquire(len);
        // SAFETY: the SDK receives the full checked RAW16 buffer and its byte length.
        check("POAGetImageData", unsafe {
            (self.sdk.image)(
                self.id()?,
                pixels.as_mut_slice().as_mut_ptr(),
                capacity,
                1000,
            )
        })?;
        Ok(pixels)
    }

    fn raw_frame(&self, exposure: &Exposure, pixels: PixelsMut) -> RawFrame {
        let sensor_type = if self.bin == 1 {
            self.caps.sensor_type
        } else {
            SensorType::Monochrome
        };
        RawFrame {
            width: exposure.roi.width,
            height: exposure.roi.height,
            bit_depth: self.caps.bit_depth,
            pixels: pixels.freeze(),
            sensor_type,
            bayer_offset: ((exposure.roi.x % 2) as u8, (exposure.roi.y % 2) as u8),
            exposure_start: exposure.started,
            exposure_duration: exposure.duration,
        }
    }

    pub(super) fn ready(&self) -> DeviceResult<bool> {
        self.id()?;
        if self.exposure.is_none() {
            return Ok(false);
        }
        self.image_waits()
    }

    pub(super) fn download(&mut self, pool: &FramePool) -> DeviceResult<RawFrame> {
        if !self.ready()? {
            return Err(DeviceError::busy("Player One image is not ready"));
        }
        let exposure = self
            .exposure
            .take()
            .ok_or_else(|| DeviceError::busy("no Player One exposure"))?;
        let pixels = self.read_image(exposure.roi, pool)?;
        Ok(self.raw_frame(&exposure, pixels))
    }

    pub(super) fn abort(&mut self) -> DeviceResult<()> {
        let id = self.id()?;
        if self.exposure.is_none() {
            return Ok(());
        }
        // SAFETY: the open camera is owned by this worker.
        check("POAStopExposure", unsafe { (self.sdk.stop)(id) })?;
        self.exposure = None;
        Ok(())
    }

    fn set_integer(&self, property: i32, integer: c_long) -> DeviceResult<()> {
        let id = self.id()?;
        let mut value = ConfigValue { floating: 0.0 };
        value.integer = integer;
        // SAFETY: the caller uses documented integer properties and id is open.
        check("POASetConfig", unsafe {
            (self.sdk.config)(id, property, value, 0)
        })
    }

    fn get_integer(&self, property: i32) -> Option<c_long> {
        let id = self.id?;
        let mut value = ConfigValue { floating: 0.0 };
        let mut auto = 0;
        // SAFETY: the property is an integer config and output storage has the C ABI layout.
        if unsafe { (self.sdk.get_config)(id, property, &raw mut value, &raw mut auto) } == 0 {
            // SAFETY: the buffer is initialized and the requested configuration is an integer.
            Some(unsafe { value.integer })
        } else {
            None
        }
    }

    fn integer_limits(&self, property: i32) -> Option<(c_long, c_long, c_long)> {
        let mut attrs = MaybeUninit::<Attributes>::zeroed();
        // SAFETY: the output buffer has the ABI's layout and the ID is open.
        if unsafe { (self.sdk.attributes)(self.id?, property, attrs.as_mut_ptr()) } != 0 {
            return None;
        }
        // SAFETY: output was initialized and only contains C scalar and fixed-array fields.
        let attrs = unsafe { attrs.assume_init() };
        if attrs.writable == 0 || attrs.value_type != 0 {
            return None;
        }
        // SAFETY: the SDK reported VAL_INT for the union fields.
        Some(unsafe { (attrs.min.integer, attrs.max.integer, attrs.default.integer) })
    }
}

impl Drop for Camera {
    fn drop(&mut self) {
        let _ = self.disconnect();
    }
}

fn as_dimension(value: i32) -> DeviceResult<u32> {
    u32::try_from(value)
        .ok()
        .filter(|value| *value > 0)
        .ok_or_else(|| DeviceError::invalid("invalid Player One sensor dimensions"))
}

fn pixel_count(width: u32, height: u32) -> DeviceResult<usize> {
    usize::try_from(u64::from(width) * u64::from(height))
        .ok()
        .filter(|count| (1..=MAX_PIXELS).contains(count))
        .ok_or_else(|| DeviceError::invalid("invalid Player One image size"))
}

fn roi(caps: &CameraCaps, bin: u8, requested: Option<SubFrame>) -> DeviceResult<SubFrame> {
    let width = caps.width / u32::from(bin);
    let height = caps.height / u32::from(bin);
    let roi = requested.unwrap_or(SubFrame {
        x: 0,
        y: 0,
        width,
        height,
    });
    if roi
        .x
        .checked_add(roi.width)
        .is_none_or(|right| right > width)
        || roi
            .y
            .checked_add(roi.height)
            .is_none_or(|bottom| bottom > height)
    {
        return Err(DeviceError::invalid(
            "Player One ROI is outside the binned sensor",
        ));
    }
    pixel_count(roi.width, roi.height)?;
    Ok(roi)
}

fn range(limits: Option<(c_long, c_long, c_long)>) -> RangeCaps {
    let Some((min, max, default)) = limits else {
        return RangeCaps::default();
    };
    let (Ok(min), Ok(max), Ok(default)) = (
        i32::try_from(host_integer(min)),
        i32::try_from(host_integer(max)),
        i32::try_from(host_integer(default)),
    ) else {
        return RangeCaps::default();
    };
    RangeCaps {
        can_set: true,
        min,
        max,
        default,
        ..RangeCaps::default()
    }
}

fn host_integer(value: impl Into<i64>) -> i64 {
    value.into()
}

fn vendor_integer<T: From<i32>>(value: i32) -> T {
    T::from(value)
}

fn text(bytes: &[u8]) -> String {
    let end = bytes
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).trim().to_owned()
}

fn check(operation: &str, code: i32) -> DeviceResult<()> {
    if code == 0 {
        return Ok(());
    }
    let kind = match code {
        5 | 6 => ErrorKind::Disconnected,
        4 | 7 => ErrorKind::InvalidArgument,
        9 => ErrorKind::Timeout,
        11 => ErrorKind::Busy,
        _ => ErrorKind::Driver,
    };
    Err(DeviceError::new(
        kind,
        format!("{operation} failed with Player One SDK code {code}"),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn video_delivers_frames_and_returns_to_single_exposures() {
        let pool = FramePool::new(1);
        let mut camera = fake::camera();
        let request = StreamRequest {
            duration: Duration::from_millis(5),
            subframe: Some(SubFrame {
                x: 2,
                y: 4,
                width: 8,
                height: 2,
            }),
            gain: None,
            offset: None,
            usb_limit: None,
            binning: None,
        };
        camera.start_video(request).unwrap();
        assert_eq!(fake::MODE.get(), VIDEO);
        assert!(
            camera
                .start(ExposureRequest::light(Duration::from_millis(5)))
                .is_err()
        );
        assert!(camera.poll_video(&pool).unwrap().is_none());
        let frame = camera.poll_video(&pool).unwrap().unwrap();
        assert_eq!((frame.width, frame.height), (8, 2));
        assert_eq!(camera.video_lost().unwrap(), 5);
        camera.stop_video().unwrap();
        assert!(camera.poll_video(&pool).is_err());
        camera
            .start(ExposureRequest::light(Duration::from_millis(5)))
            .unwrap();
        assert_eq!(fake::MODE.get(), SINGLE_FRAME);

        camera.abort().unwrap();
        camera.start_video(request).unwrap();
        fake::REMOVED.set(true);
        let error = camera.poll_video(&pool).unwrap_err();
        assert_eq!(error.kind, ErrorKind::Disconnected);
    }

    /// The SDK functions, answered by this thread.
    mod fake {
        use super::*;
        use ferrosky_core::clock::SystemClock;
        use std::cell::Cell;

        thread_local! {
            pub(super) static MODE: Cell<i32> = const { Cell::new(-1) };
            pub(super) static REMOVED: Cell<bool> = const { Cell::new(false) };
            static POLLS: Cell<u32> = const { Cell::new(0) };
            static SIZE: Cell<(i32, i32)> = const { Cell::new((0, 0)) };
        }

        unsafe extern "C" fn count() -> i32 {
            0
        }
        unsafe extern "C" fn properties(_: i32, _: *mut Properties) -> i32 {
            6
        }
        unsafe extern "C" fn ok(_: i32) -> i32 {
            0
        }
        unsafe extern "C" fn config(_: i32, _: i32, _: ConfigValue, _: i32) -> i32 {
            0
        }
        unsafe extern "C" fn attributes(_: i32, _: i32, _: *mut Attributes) -> i32 {
            3
        }
        unsafe extern "C" fn get_config(_: i32, _: i32, _: *mut ConfigValue, _: *mut i32) -> i32 {
            3
        }
        unsafe extern "C" fn integer(_: i32, _: i32) -> i32 {
            0
        }
        unsafe extern "C" fn size(_: i32, width: i32, height: i32) -> i32 {
            SIZE.set((width, height));
            0
        }
        unsafe extern "C" fn position(_: i32, _: i32, _: i32) -> i32 {
            0
        }
        unsafe extern "C" fn read_size(_: i32, width: *mut i32, height: *mut i32) -> i32 {
            // SAFETY: the caller passes two writable integers.
            unsafe { (*width, *height) = SIZE.get() };
            0
        }
        unsafe extern "C" fn start(_: i32, mode: i32) -> i32 {
            MODE.set(mode);
            0
        }
        unsafe extern "C" fn ready(_: i32, ready: *mut i32) -> i32 {
            if REMOVED.get() {
                return 6;
            }
            POLLS.set(POLLS.get() + 1);
            // SAFETY: the caller passes a writable integer.
            unsafe { *ready = i32::from(POLLS.get() > 1) };
            0
        }
        unsafe extern "C" fn image(_: i32, _: *mut u16, _: i32, _: i32) -> i32 {
            0
        }
        unsafe extern "C" fn dropped(_: i32, count: *mut i32) -> i32 {
            // SAFETY: the caller passes a writable integer.
            unsafe { *count = 5 };
            0
        }

        pub(super) fn camera() -> Camera {
            let sdk = Sdk {
                _library: None,
                count,
                properties,
                open: ok,
                init: ok,
                close: ok,
                config,
                attributes,
                get_config,
                bin: integer,
                format: integer,
                size,
                position,
                read_size,
                start,
                stop: ok,
                ready,
                image,
                dropped: Some(dropped),
            };
            Camera {
                sdk,
                identity: String::new(),
                id: Some(0),
                caps: CameraCaps {
                    width: 64,
                    height: 32,
                    bit_depth: 12,
                    ..CameraCaps::default()
                },
                clock: Arc::new(SystemClock),
                bin: 1,
                exposure: None,
                video: None,
            }
        }
    }

    #[test]
    fn matches_camera_and_configuration_abi_layouts() {
        assert_eq!(std::mem::size_of::<Properties>(), 992);
        assert_eq!(std::mem::offset_of!(Properties, serial), 320);
        assert_eq!(std::mem::size_of::<ConfigValue>(), 8);
        assert_eq!(std::mem::size_of::<Attributes>(), 304);
    }

    #[test]
    fn validates_roi_in_binned_pixels_before_native_calls() {
        let caps = CameraCaps {
            width: 400,
            height: 300,
            ..CameraCaps::default()
        };
        assert_eq!(
            roi(&caps, 2, None).unwrap(),
            SubFrame {
                x: 0,
                y: 0,
                width: 200,
                height: 150
            }
        );
        assert!(
            roi(
                &caps,
                1,
                Some(SubFrame {
                    x: u32::MAX,
                    y: 0,
                    width: 10,
                    height: 2
                })
            )
            .is_err()
        );
        assert!(pixel_count(u32::MAX, u32::MAX).is_err());
    }
}
