// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016-2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/SDK/CameraSDKs/SVBonySDK/SVBonyPInvoke.cs

//! Checked `SVBony` SDK calls on the device worker.

#![allow(unsafe_code)] // The native camera ABI and image buffer pointers stay in this module.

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

const GAIN: i32 = 0;
const EXPOSURE: i32 = 1;
const OFFSET: i32 = 13;
const RAW16: i32 = 4;
const MONO16: i32 = 9;
const TIMEOUT: i32 = 11;
const NORMAL_MODE: i32 = 0;
const SOFT_TRIGGER_MODE: i32 = 1;
/// How long one poll of the video mode waits, so that other calls get through in between.
const VIDEO_WAIT_MS: i32 = 50;

#[repr(C)]
pub(super) struct CameraInfo {
    name: [u8; 32],
    serial: [u8; 32],
    port: [u8; 32],
    device: u32,
    id: i32,
}

#[repr(C)]
struct Properties {
    height: c_long,
    width: c_long,
    color: i32,
    bayer: i32,
    bins: [i32; 16],
    formats: [i32; 8],
    bits: i32,
    trigger: i32,
}

#[repr(C)]
struct Control {
    name: [u8; 64],
    description: [u8; 128],
    max: c_long,
    min: c_long,
    default: c_long,
    auto: i32,
    writable: i32,
    kind: i32,
    reserved: [u8; 32],
}

type Action = unsafe extern "C" fn(i32) -> i32;
type Mode = unsafe extern "C" fn(i32, i32) -> i32;
type ReadInt = unsafe extern "C" fn(i32, *mut i32) -> i32;
type SetRoi = unsafe extern "C" fn(i32, i32, i32, i32, i32, i32) -> i32;
type ReadRoi = unsafe extern "C" fn(i32, *mut i32, *mut i32, *mut i32, *mut i32, *mut i32) -> i32;

pub(super) struct Sdk {
    _library: Option<Library>,
    count: unsafe extern "C" fn() -> i32,
    info: unsafe extern "C" fn(*mut CameraInfo, i32) -> i32,
    properties: unsafe extern "C" fn(i32, *mut Properties) -> i32,
    open: Action,
    close: Action,
    mode: Mode,
    image_type: Mode,
    set_roi: SetRoi,
    read_roi: ReadRoi,
    control_count: ReadInt,
    control_caps: unsafe extern "C" fn(i32, i32, *mut Control) -> i32,
    set_control: unsafe extern "C" fn(i32, i32, c_long, i32) -> i32,
    get_control: unsafe extern "C" fn(i32, i32, *mut c_long, *mut i32) -> i32,
    pixel_size: unsafe extern "C" fn(i32, *mut f32) -> i32,
    start: Action,
    trigger: Action,
    stop: Action,
    video: unsafe extern "C" fn(i32, *mut u16, i32, i32) -> i32,
    dropped: Option<ReadInt>,
}

impl Sdk {
    pub(super) fn load(path: &Path) -> DeviceResult<Self> {
        let library = Library::load(path)?;
        // SAFETY: each symbol is resolved with its declared C function signature and the
        // owning library stays alive. No function pointer leaves the device worker.
        unsafe {
            Ok(Self {
                count: library.resolve(c"SVBGetNumOfConnectedCameras")?,
                info: library.resolve(c"SVBGetCameraInfo")?,
                properties: library.resolve(c"SVBGetCameraProperty")?,
                open: library.resolve(c"SVBOpenCamera")?,
                close: library.resolve(c"SVBCloseCamera")?,
                mode: library.resolve(c"SVBSetCameraMode")?,
                image_type: library.resolve(c"SVBSetOutputImageType")?,
                set_roi: library.resolve(c"SVBSetROIFormat")?,
                read_roi: library.resolve(c"SVBGetROIFormat")?,
                control_count: library.resolve(c"SVBGetNumOfControls")?,
                control_caps: library.resolve(c"SVBGetControlCaps")?,
                set_control: library.resolve(c"SVBSetControlValue")?,
                get_control: library.resolve(c"SVBGetControlValue")?,
                pixel_size: library.resolve(c"SVBGetSensorPixelSize")?,
                start: library.resolve(c"SVBStartVideoCapture")?,
                trigger: library.resolve(c"SVBSendSoftTrigger")?,
                stop: library.resolve(c"SVBStopVideoCapture")?,
                video: library.resolve(c"SVBGetVideoData")?,
                dropped: library.resolve(c"SVBGetDroppedFrames").ok(),
                _library: Some(library),
            })
        }
    }

    pub(super) fn inventory(&self) -> DeviceResult<Vec<CameraInfo>> {
        // SAFETY: the live SDK owns its device inventory.
        let count = unsafe { (self.count)() };
        if !(0..=256).contains(&count) {
            return Err(DeviceError::new(
                ErrorKind::Driver,
                "invalid SVBony camera count",
            ));
        }
        (0..count)
            .filter_map(|index| {
                let mut info = MaybeUninit::<CameraInfo>::zeroed();
                // SAFETY: the output memory matches the native struct layout.
                let status = unsafe { (self.info)(info.as_mut_ptr(), index) };
                if status == 5 {
                    return None;
                }
                Some(check("SVBGetCameraInfo", status).map(|()| {
                    // SAFETY: the SDK completed the write and all fields admit zero.
                    unsafe { info.assume_init() }
                }))
            })
            .collect()
    }
}

impl CameraInfo {
    pub(super) fn identity(&self) -> String {
        let serial = text(&self.serial);
        if serial.is_empty() {
            format!("id-{}", self.id)
        } else {
            format!("sn-{serial}")
        }
    }

    pub(super) fn name(&self) -> String {
        text(&self.name)
    }
}

struct Exposure {
    roi: SubFrame,
    pixels: PixelsMut,
    byte_count: i32,
    start: jiff::Timestamp,
    duration: Duration,
}

struct Video {
    roi: SubFrame,
    /// Kept while the SDK has no frame for it yet.
    pixels: Option<PixelsMut>,
    count: usize,
    byte_count: i32,
    duration: Duration,
}

pub(super) struct Camera {
    sdk: Sdk,
    identity: String,
    clock: Arc<dyn Clock>,
    pool: FramePool,
    id: Option<i32>,
    caps: CameraCaps,
    format: i32,
    bin: u8,
    pending: Option<Exposure>,
    frame: Option<RawFrame>,
    video: Option<Video>,
}

impl Camera {
    pub(super) fn new(
        path: &Path,
        identity: String,
        clock: Arc<dyn Clock>,
        pool: FramePool,
    ) -> DeviceResult<Self> {
        Ok(Self {
            sdk: Sdk::load(path)?,
            identity,
            clock,
            pool,
            id: None,
            caps: CameraCaps::default(),
            format: RAW16,
            bin: 1,
            pending: None,
            frame: None,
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
                DeviceError::new(ErrorKind::NotFound, "SVBony camera no longer present")
            })?;
        // SAFETY: the ID belongs to the inventory of this live SDK.
        check("SVBOpenCamera", unsafe { (self.sdk.open)(camera.id) })?;
        self.id = Some(camera.id);
        match self.configure(camera.id) {
            Ok(()) => Ok(()),
            Err(error) => {
                let _ = self.disconnect();
                Err(error)
            }
        }
    }

    fn configure(&mut self, id: i32) -> DeviceResult<()> {
        let mut properties = MaybeUninit::<Properties>::zeroed();
        // SAFETY: the ID is open and the output storage has the native layout.
        check("SVBGetCameraProperty", unsafe {
            (self.sdk.properties)(id, properties.as_mut_ptr())
        })?;
        // SAFETY: complete on success and all fields admit zero.
        let properties = unsafe { properties.assume_init() };
        if properties.trigger == 0 {
            return Err(DeviceError::not_supported(
                "SVBony software-triggered capture",
            ));
        }
        let formats = properties
            .formats
            .iter()
            .copied()
            .take_while(|format| *format >= 0)
            .collect::<Vec<_>>();
        self.format = if formats.contains(&RAW16) {
            RAW16
        } else if properties.color == 0 && formats.contains(&MONO16) {
            MONO16
        } else {
            return Err(DeviceError::not_supported("SVBony 16-bit capture"));
        };
        let width = u32::try_from(properties.width)
            .map_err(|_| DeviceError::invalid("invalid SVBony sensor width"))?;
        let height = u32::try_from(properties.height)
            .map_err(|_| DeviceError::invalid("invalid SVBony sensor height"))?;
        geometry(width, height)?;
        let binning_modes = properties
            .bins
            .iter()
            .copied()
            .take_while(|bin| *bin > 0)
            .filter_map(|bin| u8::try_from(bin).ok())
            .collect::<Vec<_>>();
        if !binning_modes.contains(&1) {
            return Err(DeviceError::new(
                ErrorKind::Driver,
                "SVBony camera did not advertise bin 1",
            ));
        }
        let sensor_type = match (properties.color, properties.bayer) {
            (0, _) => SensorType::Monochrome,
            (_, 0) => SensorType::Rggb,
            (_, 1) => SensorType::Bggr,
            (_, 2) => SensorType::Grbg,
            (_, 3) => SensorType::Gbrg,
            _ => {
                return Err(DeviceError::new(
                    ErrorKind::Driver,
                    "unknown SVBony Bayer pattern",
                ));
            }
        };
        let mut pixel_size = 0.0;
        // SAFETY: the SDK writes one floating point pixel size and accepts soft-trigger mode 1.
        unsafe {
            check(
                "SVBGetSensorPixelSize",
                (self.sdk.pixel_size)(id, &raw mut pixel_size),
            )?;
            check("SVBSetCameraMode", (self.sdk.mode)(id, 1))?;
        }
        self.caps = CameraCaps {
            width,
            height,
            pixel_size_um: f64::from(pixel_size),
            bit_depth: u8::try_from(properties.bits)
                .ok()
                .filter(|bits| (1..=16).contains(bits))
                .unwrap_or(16),
            max_bin: binning_modes.iter().copied().max().unwrap_or(1),
            binning_modes,
            sensor_type,
            can_subframe: true,
            ..CameraCaps::default()
        };
        let controls = self.controls(id)?;
        self.caps.gain = range(&controls, GAIN);
        self.caps.offset = range(&controls, OFFSET);
        if let Some(control) = controls.iter().find(|control| control.kind == EXPOSURE) {
            self.caps.exposure_min_s = host_integer(control.min) as f64 / 1_000_000.0;
            self.caps.exposure_max_s = host_integer(control.max) as f64 / 1_000_000.0;
        }
        self.bin = 1;
        Ok(())
    }

    fn controls(&self, id: i32) -> DeviceResult<Vec<Control>> {
        let mut count = 0;
        // SAFETY: the ID is open, and the output is one C int.
        check("SVBGetNumOfControls", unsafe {
            (self.sdk.control_count)(id, &raw mut count)
        })?;
        if !(0..=256).contains(&count) {
            return Err(DeviceError::new(
                ErrorKind::Driver,
                "invalid SVBony control count",
            ));
        }
        (0..count)
            .map(|index| {
                let mut control = MaybeUninit::<Control>::zeroed();
                // SAFETY: the output struct matches the C layout at this supported index.
                check("SVBGetControlCaps", unsafe {
                    (self.sdk.control_caps)(id, index, control.as_mut_ptr())
                })?;
                // SAFETY: on success the buffer is initialized and contains C scalars.
                Ok(unsafe { control.assume_init() })
            })
            .collect()
    }

    fn id(&self) -> DeviceResult<i32> {
        self.id.ok_or_else(DeviceError::not_connected)
    }

    pub(super) fn disconnect(&mut self) -> DeviceResult<()> {
        let Some(id) = self.id else { return Ok(()) };
        let _ = self.stop_video();
        let _ = self.abort();
        // SAFETY: closes only the camera owned by this worker.
        check("SVBCloseCamera", unsafe { (self.sdk.close)(id) })?;
        self.id = None;
        Ok(())
    }

    pub(super) fn capabilities(&self) -> DeviceResult<CameraCaps> {
        self.id()?;
        Ok(self.caps.clone())
    }

    pub(super) fn status(&self) -> DeviceResult<CameraStatus> {
        let id = self.id()?;
        Ok(CameraStatus {
            binning: self.bin,
            gain: self.control(id, GAIN),
            offset: self.control(id, OFFSET),
            ..CameraStatus::default()
        })
    }

    fn control(&self, id: i32, kind: i32) -> Option<i32> {
        let mut value = 0;
        let mut auto = 0;
        // SAFETY: the ID is open and outputs hold one native long and one C bool enum.
        if unsafe { (self.sdk.get_control)(id, kind, &raw mut value, &raw mut auto) } == 0 {
            i32::try_from(host_integer(value)).ok()
        } else {
            None
        }
    }

    pub(super) fn set_binning(&mut self, bin: u8) -> DeviceResult<()> {
        self.id()?;
        if self.busy() {
            return Err(DeviceError::busy("SVBony exposure is in progress"));
        }
        if !self.caps.binning_modes.contains(&bin) {
            return Err(DeviceError::invalid("unsupported SVBony binning"));
        }
        self.bin = bin;
        Ok(())
    }

    pub(super) fn set_gain(&self, value: i32) -> DeviceResult<()> {
        self.set_control(GAIN, vendor_integer(value))
    }

    pub(super) fn set_offset(&self, value: i32) -> DeviceResult<()> {
        self.set_control(OFFSET, vendor_integer(value))
    }

    fn set_control(&self, kind: i32, value: c_long) -> DeviceResult<()> {
        let id = self.id()?;
        // SAFETY: SDK writes are dispatched only to this worker's open camera.
        check("SVBSetControlValue", unsafe {
            (self.sdk.set_control)(id, kind, value, 0)
        })
    }

    pub(super) fn start(&mut self, request: ExposureRequest) -> DeviceResult<()> {
        let id = self.id()?;
        if self.busy() {
            return Err(DeviceError::busy("an SVBony exposure is pending"));
        }
        let request = request.at_least(self.caps.exposure_min_s);
        let (roi, count, byte_count) = self.prepare(id, request.subframe, request.duration)?;
        let pixels = self.pool.acquire(count);
        // SAFETY: device, ROI and format have been configured through this loaded SDK.
        check("SVBStartVideoCapture", unsafe { (self.sdk.start)(id) })?;
        let start = self.clock.now();
        // SAFETY: capture is active in software-trigger mode for the owned ID.
        if let Err(error) = check("SVBSendSoftTrigger", unsafe { (self.sdk.trigger)(id) }) {
            // SAFETY: balances the successful start on this ID.
            let _ = unsafe { (self.sdk.stop)(id) };
            return Err(error);
        }
        self.pending = Some(Exposure {
            roi,
            pixels,
            byte_count,
            start,
            duration: request.duration,
        });
        Ok(())
    }

    fn busy(&self) -> bool {
        self.pending.is_some() || self.frame.is_some() || self.video.is_some()
    }

    /// Set exposure and region; returns the region with its size in pixels and bytes.
    fn prepare(
        &self,
        id: i32,
        subframe: Option<SubFrame>,
        duration: Duration,
    ) -> DeviceResult<(SubFrame, usize, i32)> {
        let roi = area(&self.caps, self.bin, subframe)?;
        let (count, byte_count) = geometry(roi.width, roi.height)?;
        let micros = c_long::try_from(duration.as_micros())
            .map_err(|_| DeviceError::invalid("SVBony exposure exceeds the SDK limit"))?;
        if micros == 0 {
            return Err(DeviceError::invalid(
                "SVBony exposure must be at least one microsecond",
            ));
        }
        self.set_control(EXPOSURE, micros)?;
        self.configure_roi(id, roi)?;
        Ok((roi, count, byte_count))
    }

    pub(super) fn start_video(&mut self, request: StreamRequest) -> DeviceResult<()> {
        let id = self.id()?;
        if self.busy() {
            return Err(DeviceError::busy("an SVBony exposure is pending"));
        }
        let (roi, count, byte_count) = self.prepare(id, request.subframe, request.duration)?;
        // SAFETY: the ID is open and no capture runs, so the camera mode can change.
        check("SVBSetCameraMode", unsafe {
            (self.sdk.mode)(id, NORMAL_MODE)
        })?;
        // SAFETY: the device, region and format are configured.
        if let Err(error) = check("SVBStartVideoCapture", unsafe { (self.sdk.start)(id) }) {
            // SAFETY: restores the mode single exposures use.
            let _ = unsafe { (self.sdk.mode)(id, SOFT_TRIGGER_MODE) };
            return Err(error);
        }
        self.video = Some(Video {
            roi,
            pixels: None,
            count,
            byte_count,
            duration: request.duration,
        });
        Ok(())
    }

    pub(super) fn poll_video(&mut self) -> DeviceResult<Option<RawFrame>> {
        let id = self.id()?;
        let video = self.video.as_mut().ok_or_else(no_stream)?;
        let mut pixels = video
            .pixels
            .take()
            .unwrap_or_else(|| self.pool.acquire(video.count));
        // SAFETY: the buffer holds the checked region in the selected 16-bit format.
        let result = unsafe {
            (self.sdk.video)(
                id,
                pixels.as_mut_slice().as_mut_ptr(),
                video.byte_count,
                VIDEO_WAIT_MS,
            )
        };
        if result == TIMEOUT {
            video.pixels = Some(pixels);
            return Ok(None);
        }
        check("SVBGetVideoData", result)?;
        let (roi, duration) = (video.roi, video.duration);
        let now = self.clock.now();
        let start = now.checked_sub(duration).unwrap_or(now);
        Ok(Some(self.raw_frame(roi, pixels, start, duration)))
    }

    pub(super) fn video_lost(&self) -> DeviceResult<u64> {
        let id = self.id()?;
        let Some(dropped) = self.sdk.dropped.filter(|_| self.video.is_some()) else {
            return Ok(0);
        };
        let mut count = 0;
        // SAFETY: the ID is open and the output is one C int.
        check("SVBGetDroppedFrames", unsafe {
            dropped(id, &raw mut count)
        })?;
        Ok(u64::try_from(count).unwrap_or(0))
    }

    /// End the video mode and return to the mode of single exposures.
    pub(super) fn stop_video(&mut self) -> DeviceResult<()> {
        if self.video.take().is_none() {
            return Ok(());
        }
        let id = self.id()?;
        // SAFETY: stops the capture this worker started on its own camera.
        let stopped = check("SVBStopVideoCapture", unsafe { (self.sdk.stop)(id) });
        // SAFETY: the ID is open.
        let restored = check("SVBSetCameraMode", unsafe {
            (self.sdk.mode)(id, SOFT_TRIGGER_MODE)
        });
        stopped.and(restored)
    }

    fn raw_frame(
        &self,
        roi: SubFrame,
        pixels: PixelsMut,
        start: jiff::Timestamp,
        duration: Duration,
    ) -> RawFrame {
        RawFrame {
            width: roi.width,
            height: roi.height,
            bit_depth: self.caps.bit_depth,
            pixels: pixels.freeze(),
            sensor_type: if self.bin == 1 {
                self.caps.sensor_type
            } else {
                SensorType::Monochrome
            },
            bayer_offset: ((roi.x % 2) as u8, (roi.y % 2) as u8),
            exposure_start: start,
            exposure_duration: duration,
        }
    }

    fn configure_roi(&self, id: i32, roi: SubFrame) -> DeviceResult<()> {
        let expected = [roi.x, roi.y, roi.width, roi.height]
            .map(|value| i32::try_from(value).unwrap_or(i32::MAX));
        let [x, y, width, height] = expected;
        let [mut ax, mut ay, mut aw, mut ah, mut bin] = [0; 5];
        // SAFETY: geometry was bounded, format is advertised, and each output is one C int.
        unsafe {
            check(
                "SVBSetOutputImageType",
                (self.sdk.image_type)(id, self.format),
            )?;
            check(
                "SVBSetROIFormat",
                (self.sdk.set_roi)(id, x, y, width, height, i32::from(self.bin)),
            )?;
            check(
                "SVBGetROIFormat",
                (self.sdk.read_roi)(
                    id,
                    &raw mut ax,
                    &raw mut ay,
                    &raw mut aw,
                    &raw mut ah,
                    &raw mut bin,
                ),
            )?;
        }
        if [ax, ay, aw, ah] != expected || bin != i32::from(self.bin) {
            return Err(DeviceError::new(
                ErrorKind::Driver,
                "SVBony camera adjusted the requested capture geometry",
            ));
        }
        Ok(())
    }

    pub(super) fn ready(&mut self) -> DeviceResult<bool> {
        let id = self.id()?;
        if self.frame.is_some() {
            return Ok(true);
        }
        let Some(exposure) = &mut self.pending else {
            return Ok(false);
        };
        // SAFETY: the allocated buffer matches checked ROI and selected 16-bit format.
        let result = unsafe {
            (self.sdk.video)(
                id,
                exposure.pixels.as_mut_slice().as_mut_ptr(),
                exposure.byte_count,
                1,
            )
        };
        if result == TIMEOUT {
            return Ok(false);
        }
        check("SVBGetVideoData", result)?;
        // SAFETY: balances the stream start after receiving its only requested image.
        check("SVBStopVideoCapture", unsafe { (self.sdk.stop)(id) })?;
        let exposure = self
            .pending
            .take()
            .ok_or_else(|| DeviceError::busy("no SVBony exposure"))?;
        self.frame = Some(self.raw_frame(
            exposure.roi,
            exposure.pixels,
            exposure.start,
            exposure.duration,
        ));
        Ok(true)
    }

    pub(super) fn download(&mut self) -> DeviceResult<RawFrame> {
        self.frame
            .take()
            .ok_or_else(|| DeviceError::busy("SVBony frame is not ready"))
    }

    pub(super) fn abort(&mut self) -> DeviceResult<()> {
        self.frame = None;
        if self.pending.is_some() {
            // SAFETY: stops the active stream on the ID owned by this worker.
            check("SVBStopVideoCapture", unsafe {
                (self.sdk.stop)(self.id()?)
            })?;
            self.pending = None;
        }
        Ok(())
    }
}

impl Drop for Camera {
    fn drop(&mut self) {
        let _ = self.disconnect();
    }
}

fn area(caps: &CameraCaps, bin: u8, subframe: Option<SubFrame>) -> DeviceResult<SubFrame> {
    let (width, height) = (caps.width / u32::from(bin), caps.height / u32::from(bin));
    let roi = subframe.unwrap_or(SubFrame {
        x: 0,
        y: 0,
        width,
        height,
    });
    if roi.x.checked_add(roi.width).is_none_or(|end| end > width)
        || roi.y.checked_add(roi.height).is_none_or(|end| end > height)
    {
        return Err(DeviceError::invalid("SVBony ROI outside the binned sensor"));
    }
    Ok(roi)
}

fn geometry(width: u32, height: u32) -> DeviceResult<(usize, i32)> {
    let pixels = u64::from(width) * u64::from(height);
    if !(1..=128 * 1024 * 1024).contains(&pixels) {
        return Err(DeviceError::invalid("invalid SVBony image size"));
    }
    Ok((
        pixels as usize,
        i32::try_from(pixels * 2).map_err(|_| DeviceError::invalid("invalid SVBony image size"))?,
    ))
}

fn host_integer(value: impl Into<i64>) -> i64 {
    value.into()
}

fn vendor_integer<T: From<i32>>(value: i32) -> T {
    T::from(value)
}

fn range(controls: &[Control], kind: i32) -> RangeCaps {
    let Some(control) = controls.iter().find(|control| control.kind == kind) else {
        return RangeCaps::default();
    };
    let [Some(min), Some(max), Some(default)] = [control.min, control.max, control.default]
        .map(|value| i32::try_from(host_integer(value)).ok())
    else {
        return RangeCaps::default();
    };
    RangeCaps {
        can_set: control.writable != 0,
        min,
        max,
        default,
        ..RangeCaps::default()
    }
}

fn text(bytes: &[u8]) -> String {
    let end = bytes
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).trim().to_owned()
}

fn no_stream() -> DeviceError {
    DeviceError::new(ErrorKind::Conflict, "no SVBony stream is running")
}

fn check(operation: &str, result: i32) -> DeviceResult<()> {
    if result == 0 {
        return Ok(());
    }
    let kind = match result {
        4 | 5 => ErrorKind::Disconnected,
        8..=10 => ErrorKind::InvalidArgument,
        TIMEOUT => ErrorKind::Timeout,
        14 | 15 => ErrorKind::Busy,
        _ => ErrorKind::Driver,
    };
    Err(DeviceError::new(
        kind,
        format!("{operation} failed with SVBony SDK code {result}"),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use fake::{MODE, STOPPED, camera};

    #[test]
    fn video_delivers_frames_and_returns_to_single_exposures() {
        let mut camera = camera();
        camera
            .start_video(StreamRequest {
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
            })
            .unwrap();
        assert_eq!(MODE.get(), NORMAL_MODE);
        assert!(
            camera
                .start(ExposureRequest::light(Duration::from_millis(5)))
                .is_err()
        );
        // The first poll finds nothing and keeps its buffer.
        assert!(camera.poll_video().unwrap().is_none());
        let frame = camera.poll_video().unwrap().unwrap();
        assert_eq!((frame.width, frame.height), (8, 2));
        assert_eq!(camera.video_lost().unwrap(), 3);
        camera.stop_video().unwrap();
        assert_eq!((MODE.get(), STOPPED.get()), (SOFT_TRIGGER_MODE, 1));
        assert!(camera.poll_video().is_err());
        camera
            .start(ExposureRequest::light(Duration::from_millis(5)))
            .unwrap();
    }

    #[test]
    fn a_removed_camera_ends_the_video_mode_with_an_error() {
        let mut camera = camera();
        camera
            .start_video(StreamRequest {
                duration: Duration::from_millis(5),
                subframe: None,
                gain: None,
                offset: None,
                usb_limit: None,
                binning: None,
            })
            .unwrap();
        fake::REMOVED.set(true);
        assert_eq!(
            camera.poll_video().unwrap_err().kind,
            ErrorKind::Disconnected
        );
    }

    /// The SDK functions, answered by this thread.
    mod fake {
        use super::*;
        use ferrosky_core::clock::SystemClock;
        use std::cell::Cell;

        thread_local! {
            pub(super) static MODE: Cell<i32> = const { Cell::new(SOFT_TRIGGER_MODE) };
            pub(super) static STOPPED: Cell<u32> = const { Cell::new(0) };
            pub(super) static REMOVED: Cell<bool> = const { Cell::new(false) };
            static POLLS: Cell<u32> = const { Cell::new(0) };
            static ROI: Cell<[i32; 5]> = const { Cell::new([0; 5]) };
        }

        unsafe extern "C" fn count() -> i32 {
            0
        }
        unsafe extern "C" fn info(_: *mut CameraInfo, _: i32) -> i32 {
            5
        }
        unsafe extern "C" fn properties(_: i32, _: *mut Properties) -> i32 {
            5
        }
        unsafe extern "C" fn ok(_: i32) -> i32 {
            0
        }
        unsafe extern "C" fn mode(_: i32, value: i32) -> i32 {
            MODE.set(value);
            0
        }
        unsafe extern "C" fn image_type(_: i32, _: i32) -> i32 {
            0
        }
        unsafe extern "C" fn set_roi(_: i32, x: i32, y: i32, w: i32, h: i32, bin: i32) -> i32 {
            ROI.set([x, y, w, h, bin]);
            0
        }
        unsafe extern "C" fn read_roi(
            _: i32,
            x: *mut i32,
            y: *mut i32,
            w: *mut i32,
            h: *mut i32,
            bin: *mut i32,
        ) -> i32 {
            // SAFETY: the caller passes five writable integers.
            unsafe { [*x, *y, *w, *h, *bin] = ROI.get() };
            0
        }
        unsafe extern "C" fn integer(_: i32, value: *mut i32) -> i32 {
            // SAFETY: the caller passes a writable integer.
            unsafe { *value = 3 };
            0
        }
        unsafe extern "C" fn control_caps(_: i32, _: i32, _: *mut Control) -> i32 {
            3
        }
        unsafe extern "C" fn set_control(_: i32, _: i32, _: c_long, _: i32) -> i32 {
            0
        }
        unsafe extern "C" fn get_control(_: i32, _: i32, _: *mut c_long, _: *mut i32) -> i32 {
            3
        }
        unsafe extern "C" fn pixel_size(_: i32, _: *mut f32) -> i32 {
            0
        }
        unsafe extern "C" fn video(_: i32, _: *mut u16, _: i32, _: i32) -> i32 {
            if REMOVED.get() {
                return 5;
            }
            POLLS.set(POLLS.get() + 1);
            if POLLS.get() == 1 { TIMEOUT } else { 0 }
        }
        unsafe extern "C" fn stop(_: i32) -> i32 {
            STOPPED.set(STOPPED.get() + 1);
            0
        }

        pub(super) fn camera() -> Camera {
            let sdk = Sdk {
                _library: None,
                count,
                info,
                properties,
                open: ok,
                close: ok,
                mode,
                image_type,
                set_roi,
                read_roi,
                control_count: integer,
                control_caps,
                set_control,
                get_control,
                pixel_size,
                start: ok,
                trigger: ok,
                stop,
                video,
                dropped: Some(integer),
            };
            Camera {
                sdk,
                identity: String::new(),
                clock: Arc::new(SystemClock),
                pool: FramePool::new(1),
                id: Some(0),
                caps: CameraCaps {
                    width: 64,
                    height: 32,
                    bit_depth: 12,
                    ..CameraCaps::default()
                },
                format: RAW16,
                bin: 1,
                pending: None,
                frame: None,
                video: None,
            }
        }
    }

    #[test]
    fn matches_native_layout_on_both_c_long_sizes() {
        let lp64 = std::mem::size_of::<c_long>() == 8;
        assert_eq!(std::mem::size_of::<CameraInfo>(), 104);
        assert_eq!(
            std::mem::size_of::<Properties>(),
            if lp64 { 128 } else { 120 }
        );
        assert_eq!(std::mem::size_of::<Control>(), if lp64 { 264 } else { 248 });
    }

    #[test]
    fn checks_pixel_and_byte_limits_before_allocation() {
        assert_eq!(geometry(6000, 4000).unwrap(), (24_000_000, 48_000_000));
        assert!(geometry(u32::MAX, u32::MAX).is_err());
        assert!(geometry(128, 0).is_err());
    }
}
