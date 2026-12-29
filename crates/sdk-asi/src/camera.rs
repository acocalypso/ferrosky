// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016-2026 Stefan Berg <isbeorn86+NINA@googlemail.com> and the N.I.N.A. contributors
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/Equipment/MyCamera/ASICamera.cs

//! Camera state and acquisition on a dedicated native driver thread.

use std::path::PathBuf;
use std::time::Duration;

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_core::frame::{FramePool, PixelsMut, RawFrame, SensorType};
use ferrosky_equipment::{
    CameraActivity, CameraCaps, CameraDriver, CameraStatus, DeviceThread, ExposureRequest,
    RangeCaps, StreamRequest, SubFrame, VideoFrames,
};
use jiff::Timestamp;

use crate::native::{
    COOLER, COOLER_POWER, CameraInfo, CameraKey, ControlCaps, DEW_HEATER, EXPOSURE, ExposureState,
    GAIN, MONO_BIN, OFFSET, Roi, Sdk, TARGET_TEMPERATURE, TEMPERATURE, USB_LIMIT, long_value,
};

const MAX_PIXELS: usize = 128 * 1024 * 1024;
/// Another instance of Ferrosky can have the camera open for a moment to read its serial number.
const OPEN_RETRIES: u32 = 5;
const OPEN_RETRY_PAUSE: Duration = Duration::from_millis(400);
const VIDEO_POLL: Duration = Duration::from_millis(1);

pub(crate) struct AsiCamera {
    worker: DeviceThread<NativeCamera>,
    video: VideoFrames,
}

impl AsiCamera {
    /// `model` is the name of a camera that is only known by its number, or empty.
    pub(crate) fn new(path: PathBuf, key: CameraKey, model: String) -> DeviceResult<Self> {
        let worker = DeviceThread::spawn("ferrosky-asi-camera", move || {
            Ok(NativeCamera {
                sdk: Sdk::load(&path)?,
                key,
                id: -1,
                model,
                connected: None,
                pending: None,
                video: None,
                bin: 1,
            })
        })?;
        Ok(Self {
            worker,
            video: VideoFrames::default(),
        })
    }

    async fn set(&self, control: i32, value: i64) -> DeviceResult<()> {
        self.worker
            .call(move |camera| camera.set(control, value))
            .await
    }
}

impl CameraDriver for AsiCamera {
    async fn connect(&mut self) -> DeviceResult<()> {
        self.worker.call(NativeCamera::connect).await
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        self.video.clear();
        self.worker.call(NativeCamera::disconnect).await
    }

    async fn capabilities(&mut self) -> DeviceResult<CameraCaps> {
        self.worker
            .call(|camera| Ok(camera.connected()?.caps.clone()))
            .await
    }

    async fn status(&mut self) -> DeviceResult<CameraStatus> {
        self.worker.call(|camera| camera.status()).await
    }

    async fn start_exposure(&mut self, request: &ExposureRequest) -> DeviceResult<()> {
        let request = *request;
        self.worker.call(move |camera| camera.start(request)).await
    }

    async fn image_ready(&mut self) -> DeviceResult<bool> {
        self.worker.call(|camera| camera.ready()).await
    }

    async fn download(&mut self, pool: &FramePool) -> DeviceResult<RawFrame> {
        let pool = pool.clone();
        self.worker.call(move |camera| camera.download(&pool)).await
    }

    async fn abort_exposure(&mut self) -> DeviceResult<()> {
        self.worker.call(NativeCamera::abort).await
    }

    async fn start_stream(&mut self, request: &StreamRequest) -> DeviceResult<()> {
        let request = *request;
        self.worker
            .call(move |camera| camera.start_video(request))
            .await
    }

    async fn next_stream_frame(&mut self, pool: &FramePool) -> DeviceResult<RawFrame> {
        let (worker, pool) = (&self.worker, pool.clone());
        self.video
            .next(|| {
                let pool = pool.clone();
                worker.start(move |camera| camera.poll_video(&pool))
            })
            .await
    }

    async fn stream_lost(&mut self) -> DeviceResult<u64> {
        self.worker.call(|camera| camera.video_lost()).await
    }

    async fn stop_stream(&mut self) -> DeviceResult<()> {
        self.video.clear();
        self.worker.call(NativeCamera::stop_video).await
    }

    async fn set_gain(&mut self, gain: i32) -> DeviceResult<()> {
        self.set(GAIN, i64::from(gain)).await
    }

    async fn set_offset(&mut self, offset: i32) -> DeviceResult<()> {
        self.set(OFFSET, i64::from(offset)).await
    }

    async fn set_usb_limit(&mut self, limit: i32) -> DeviceResult<()> {
        self.set(USB_LIMIT, i64::from(limit)).await
    }

    async fn set_binning(&mut self, bin: u8) -> DeviceResult<()> {
        self.worker
            .call(move |camera| camera.set_binning(bin))
            .await
    }

    async fn set_readout_mode(&mut self, mode: u32) -> DeviceResult<()> {
        self.worker
            .call(move |camera| {
                camera.connected()?;
                if mode == 0 {
                    Ok(())
                } else {
                    Err(DeviceError::invalid("ASI readout mode must be RAW16"))
                }
            })
            .await
    }

    async fn set_cooler(&mut self, on: bool) -> DeviceResult<()> {
        self.set(COOLER, i64::from(on)).await
    }

    async fn set_dew_heater(&mut self, on: bool) -> DeviceResult<()> {
        self.set(DEW_HEATER, i64::from(on)).await
    }

    async fn set_target_temperature(&mut self, celsius: f64) -> DeviceResult<()> {
        if !celsius.is_finite() || !(f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&celsius) {
            return Err(DeviceError::invalid("invalid ASI target temperature"));
        }
        self.set(TARGET_TEMPERATURE, i64::from(celsius.round() as i32))
            .await
    }
}

struct NativeCamera {
    sdk: Sdk,
    key: CameraKey,
    /// The number of the connected camera in this process.
    id: i32,
    model: String,
    connected: Option<Connected>,
    pending: Option<Pending>,
    video: Option<Video>,
    bin: u8,
}

struct Video {
    frame: Pending,
    /// Kept while the SDK has no frame for it yet.
    pixels: Option<PixelsMut>,
}

struct Connected {
    caps: CameraCaps,
    controls: Vec<ControlCaps>,
}

impl Connected {
    fn control(&self, id: i32) -> Option<&ControlCaps> {
        self.controls.iter().find(|control| control.control == id)
    }
}

#[derive(Copy, Clone)]
struct Pending {
    roi: Roi,
    duration: Duration,
    started_at: Timestamp,
    sensor_type: SensorType,
    bayer_offset: (u8, u8),
}

impl NativeCamera {
    fn connect(&mut self) -> DeviceResult<()> {
        if self.connected.is_some() {
            return Ok(());
        }
        let info = self.sdk.find(&self.key)?;
        if !self.model.is_empty() && info.name() != self.model {
            return Err(DeviceError::new(
                ErrorKind::Disconnected,
                "ASI camera changed since discovery",
            ));
        }
        if !info.supports_raw16() {
            return Err(DeviceError::not_supported("ASI RAW16 readout"));
        }
        self.id = info.id;
        let mut tries = 0;
        while let Err(error) = self.sdk.open(self.id) {
            tries += 1;
            if tries >= OPEN_RETRIES || error.kind == ErrorKind::Busy {
                return Err(error);
            }
            std::thread::sleep(OPEN_RETRY_PAUSE);
        }
        let connected = self.sdk.controls(self.id).and_then(|controls| {
            let caps = make_caps(info, &controls)?;
            Ok(Connected { caps, controls })
        });
        match connected {
            Ok(connected) => {
                self.connected = Some(connected);
                self.bin = 1;
                Ok(())
            }
            Err(error) => {
                let _ = self.sdk.close(self.id);
                Err(error)
            }
        }
    }

    fn disconnect(&mut self) -> DeviceResult<()> {
        if self.connected.is_none() {
            return Ok(());
        }
        let _ = self.stop_video();
        let _ = self.abort();
        let result = self.sdk.close(self.id);
        if result.is_ok()
            || result
                .as_ref()
                .is_err_and(|error| error.kind == ErrorKind::Disconnected)
        {
            self.connected = None;
            self.pending = None;
            self.video = None;
        }
        result
    }

    fn connected(&self) -> DeviceResult<&Connected> {
        self.connected
            .as_ref()
            .ok_or_else(DeviceError::not_connected)
    }

    fn get(&self, control: i32) -> DeviceResult<Option<i64>> {
        self.connected()?
            .control(control)
            .map(|_| self.sdk.get(self.id, control))
            .transpose()
    }

    fn set(&self, control: i32, value: i64) -> DeviceResult<()> {
        let cap = self
            .connected()?
            .control(control)
            .filter(|control| control.writable == 1)
            .ok_or_else(|| DeviceError::not_supported("ASI camera control"))?;
        if !(long_value(cap.min)..=long_value(cap.max)).contains(&value) {
            return Err(DeviceError::invalid(
                "value outside ASI camera control limits",
            ));
        }
        self.sdk.set(self.id, control, value)
    }

    fn set_binning(&mut self, bin: u8) -> DeviceResult<()> {
        if self.busy() {
            return Err(DeviceError::busy("ASI camera exposure is active"));
        }
        if !self.connected()?.caps.binning_modes.contains(&bin) {
            return Err(DeviceError::invalid("unsupported ASI binning factor"));
        }
        self.bin = bin;
        Ok(())
    }

    fn status(&self) -> DeviceResult<CameraStatus> {
        self.connected()?;
        let state = if self.pending.is_some() {
            match self.sdk.exposure_state(self.id)? {
                ExposureState::Idle | ExposureState::Failed => CameraActivity::Error,
                ExposureState::Working => CameraActivity::Exposing,
                ExposureState::Ready => CameraActivity::Reading,
            }
        } else {
            CameraActivity::Idle
        };
        let temperature_c = self
            .get(TEMPERATURE)?
            .map(|temperature| temperature as f64 / 10.0);
        let target_temperature_c = self
            .get(TARGET_TEMPERATURE)?
            .map(|temperature| temperature as f64);
        let cooler_on = self.get(COOLER)? == Some(1);
        Ok(CameraStatus {
            state,
            temperature_c,
            cooler_on,
            cooler_power_pct: self.get(COOLER_POWER)?.map(|power| power as f64),
            target_temperature_c,
            at_target_temperature: cooler_on
                && temperature_c
                    .zip(target_temperature_c)
                    .is_some_and(|(temp, target)| (temp - target).abs() <= 1.0),
            gain: self.get(GAIN)?.and_then(|value| i32::try_from(value).ok()),
            offset: self
                .get(OFFSET)?
                .and_then(|value| i32::try_from(value).ok()),
            usb_limit: self
                .get(USB_LIMIT)?
                .and_then(|value| i32::try_from(value).ok()),
            binning: self.bin,
            readout_mode: Some(0),
            dew_heater_on: self.get(DEW_HEATER)? == Some(1),
            ..CameraStatus::default()
        })
    }

    fn busy(&self) -> bool {
        self.pending.is_some() || self.video.is_some()
    }

    /// Set exposure and region, and describe the frames they give.
    fn prepare(&self, subframe: Option<SubFrame>, duration: Duration) -> DeviceResult<Pending> {
        let caps = &self.connected()?.caps;
        let roi = plan_roi(caps.width, caps.height, self.bin, subframe)?;
        let micros = i64::try_from(duration.as_micros())
            .ok()
            .filter(|value| *value > 0)
            .ok_or_else(|| DeviceError::invalid("ASI exposure is outside the microsecond range"))?;
        self.set(EXPOSURE, micros)?;
        self.sdk.set_roi(self.id, roi)?;
        if self.sdk.roi(self.id)? != roi {
            return Err(driver_error(
                "ASI camera did not apply the requested RAW16 region",
            ));
        }
        let sensor_type = if self.bin > 1 && self.get(MONO_BIN)? == Some(1) {
            SensorType::Monochrome
        } else {
            caps.sensor_type
        };
        let bayer_offset = if sensor_type == SensorType::Monochrome {
            (0, 0)
        } else {
            (parity(roi.x), parity(roi.y))
        };
        Ok(Pending {
            roi,
            duration: Duration::from_micros(micros.unsigned_abs()),
            started_at: Timestamp::now(),
            sensor_type,
            bayer_offset,
        })
    }

    fn start(&mut self, request: ExposureRequest) -> DeviceResult<()> {
        if self.busy() {
            return Err(DeviceError::busy("ASI camera exposure is active"));
        }
        let request = request.at_least(self.connected()?.caps.exposure_min_s);
        let mut pending = self.prepare(request.subframe, request.duration)?;
        pending.started_at = Timestamp::now();
        self.sdk.start(self.id, request.light)?;
        self.pending = Some(pending);
        Ok(())
    }

    fn start_video(&mut self, request: StreamRequest) -> DeviceResult<()> {
        if self.busy() {
            return Err(DeviceError::busy("ASI camera exposure is active"));
        }
        let frame = self.prepare(request.subframe, request.duration)?;
        self.sdk.start_video(self.id)?;
        self.video = Some(Video {
            frame,
            pixels: None,
        });
        Ok(())
    }

    fn poll_video(&mut self, pool: &FramePool) -> DeviceResult<Option<RawFrame>> {
        self.connected()?;
        let video = self
            .video
            .as_mut()
            .ok_or_else(|| DeviceError::new(ErrorKind::Conflict, "no ASI stream is running"))?;
        let frame = video.frame;
        let length = frame_pixels(frame.roi)?;
        let mut pixels = video.pixels.take().unwrap_or_else(|| pool.acquire(length));
        if !self
            .sdk
            .video_frame(self.id, frame.roi, pixels.as_mut_slice())?
        {
            video.pixels = Some(pixels);
            // This is the camera's own thread: a short nap keeps the poll from spinning.
            std::thread::sleep(VIDEO_POLL);
            return Ok(None);
        }
        let now = Timestamp::now();
        let started_at = now.checked_sub(frame.duration).unwrap_or(now);
        self.raw_frame(
            Pending {
                started_at,
                ..frame
            },
            pixels,
        )
        .map(Some)
    }

    fn video_lost(&self) -> DeviceResult<u64> {
        if self.video.is_none() {
            return Ok(0);
        }
        self.sdk.dropped_frames(self.id)
    }

    fn stop_video(&mut self) -> DeviceResult<()> {
        if self.video.take().is_none() {
            return Ok(());
        }
        self.sdk.stop_video(self.id)
    }

    fn ready(&self) -> DeviceResult<bool> {
        self.connected()?;
        if self.pending.is_none() {
            return Ok(false);
        }
        match self.sdk.exposure_state(self.id)? {
            ExposureState::Working => Ok(false),
            ExposureState::Ready => Ok(true),
            ExposureState::Idle | ExposureState::Failed => {
                Err(driver_error("ASI exposure ended without a frame"))
            }
        }
    }

    fn download(&mut self, pool: &FramePool) -> DeviceResult<RawFrame> {
        if !self.ready()? {
            return Err(DeviceError::busy("ASI image is not ready"));
        }
        let pending = self
            .pending
            .ok_or_else(|| driver_error("ASI exposure metadata is unavailable"))?;
        let mut pixels = pool.acquire(frame_pixels(pending.roi)?);
        self.sdk
            .download(self.id, pending.roi, pixels.as_mut_slice())?;
        self.pending = None;
        self.raw_frame(pending, pixels)
    }

    #[cfg_attr(target_endian = "little", allow(unused_mut))]
    fn raw_frame(&self, frame: Pending, mut pixels: PixelsMut) -> DeviceResult<RawFrame> {
        #[cfg(target_endian = "big")]
        for pixel in pixels.as_mut_slice() {
            *pixel = u16::from_le(*pixel);
        }
        Ok(RawFrame {
            width: u32::try_from(frame.roi.width)
                .map_err(|_| driver_error("invalid ASI frame width"))?,
            height: u32::try_from(frame.roi.height)
                .map_err(|_| driver_error("invalid ASI frame height"))?,
            bit_depth: self.connected()?.caps.bit_depth,
            pixels: pixels.freeze(),
            sensor_type: frame.sensor_type,
            bayer_offset: frame.bayer_offset,
            exposure_start: frame.started_at,
            exposure_duration: frame.duration,
        })
    }

    fn abort(&mut self) -> DeviceResult<()> {
        self.connected()?;
        if self.pending.is_some() {
            self.sdk.abort(self.id)?;
            self.pending = None;
        }
        Ok(())
    }
}

impl Drop for NativeCamera {
    fn drop(&mut self) {
        let _ = self.disconnect();
    }
}

fn make_caps(info: CameraInfo, controls: &[ControlCaps]) -> DeviceResult<CameraCaps> {
    let control = |kind| controls.iter().find(|entry| entry.control == kind);
    let exposure = control(EXPOSURE)
        .filter(|entry| {
            entry.writable == 1 && entry.min >= 0 && entry.max > 0 && entry.max >= entry.min
        })
        .ok_or_else(|| DeviceError::not_supported("writable ASI exposure control"))?;
    let width =
        u32::try_from(info.max_width).map_err(|_| driver_error("invalid ASI sensor width"))?;
    let height =
        u32::try_from(info.max_height).map_err(|_| driver_error("invalid ASI sensor height"))?;
    pixel_count(width, height)?;
    if !info.pixel_size.is_finite() || info.pixel_size <= 0.0 || !info.electrons_per_adu.is_finite()
    {
        return Err(driver_error("invalid ASI sensor measurements"));
    }
    let mut bins = info
        .bins
        .into_iter()
        .take_while(|value| *value != 0)
        .filter_map(|value| u8::try_from(value).ok())
        .filter(|&value| plan_roi(width, height, value, None).is_ok())
        .collect::<Vec<_>>();
    bins.sort_unstable();
    bins.dedup();
    if !bins.contains(&1) {
        return Err(driver_error(
            "ASI camera did not advertise a usable unbinned format",
        ));
    }
    let bit_depth = u8::try_from(info.bit_depth)
        .ok()
        .filter(|value| (1..=16).contains(value))
        .ok_or_else(|| driver_error("invalid ASI sensor bit depth"))?;
    Ok(CameraCaps {
        width,
        height,
        pixel_size_um: info.pixel_size,
        bit_depth,
        sensor_type: sensor_type(info.color, info.bayer),
        max_bin: bins.iter().copied().max().unwrap_or(1),
        binning_modes: bins,
        has_shutter: info.shutter == 1,
        can_set_temperature: control(TARGET_TEMPERATURE).is_some_and(|entry| entry.writable == 1),
        has_dew_heater: control(DEW_HEATER).is_some_and(|entry| entry.writable == 1),
        gain: range(control(GAIN)),
        offset: range(control(OFFSET)),
        usb_limit: range(control(USB_LIMIT)),
        readout_modes: vec!["RAW16".into()],
        exposure_min_s: long_value(exposure.min) as f64 / 1_000_000.0,
        exposure_max_s: long_value(exposure.max) as f64 / 1_000_000.0,
        electrons_per_adu: f64::from(info.electrons_per_adu),
        can_subframe: true,
        sensor_name: info.name(),
        ..CameraCaps::default()
    })
}

fn range(cap: Option<&ControlCaps>) -> RangeCaps {
    let Some((cap, min, max, default)) = cap.and_then(|cap| {
        Some((
            cap,
            i32::try_from(long_value(cap.min)).ok()?,
            i32::try_from(long_value(cap.max)).ok()?,
            i32::try_from(long_value(cap.default)).ok()?,
        ))
    }) else {
        return RangeCaps::default();
    };
    if !(min..=max).contains(&default) {
        return RangeCaps::default();
    }
    RangeCaps {
        can_set: cap.writable == 1,
        min,
        max,
        default,
        presets: Vec::new(),
    }
}

fn sensor_type(color: i32, bayer: i32) -> SensorType {
    match (color, bayer) {
        (1, 0) => SensorType::Rggb,
        (1, 1) => SensorType::Bggr,
        (1, 2) => SensorType::Grbg,
        (1, 3) => SensorType::Gbrg,
        _ => SensorType::Monochrome,
    }
}

fn plan_roi(width: u32, height: u32, bin: u8, subframe: Option<SubFrame>) -> DeviceResult<Roi> {
    if bin == 0 {
        return Err(DeviceError::invalid("ASI binning must be positive"));
    }
    let (width, height) = (width / u32::from(bin), height / u32::from(bin));
    let roi = subframe.unwrap_or(SubFrame {
        x: 0,
        y: 0,
        width: width - width % 8,
        height: height - height % 2,
    });
    if roi.width == 0
        || roi.height == 0
        || !roi.width.is_multiple_of(8)
        || !roi.height.is_multiple_of(2)
        || roi
            .x
            .checked_add(roi.width)
            .is_none_or(|right| right > width)
        || roi
            .y
            .checked_add(roi.height)
            .is_none_or(|bottom| bottom > height)
    {
        return Err(DeviceError::invalid(
            "ASI region must fit the binned sensor and align to eight columns and two rows",
        ));
    }
    let coordinate = |value| {
        i32::try_from(value).map_err(|_| DeviceError::invalid("ASI region exceeds SDK dimensions"))
    };
    Ok(Roi {
        x: coordinate(roi.x)?,
        y: coordinate(roi.y)?,
        width: coordinate(roi.width)?,
        height: coordinate(roi.height)?,
        bin: i32::from(bin),
    })
}

fn frame_pixels(roi: Roi) -> DeviceResult<usize> {
    let side = |value| u32::try_from(value).map_err(|_| driver_error("invalid ASI frame size"));
    pixel_count(side(roi.width)?, side(roi.height)?)
}

fn parity(value: i32) -> u8 {
    u8::from(value % 2 != 0)
}

fn pixel_count(width: u32, height: u32) -> DeviceResult<usize> {
    usize::try_from(width)
        .ok()
        .zip(usize::try_from(height).ok())
        .and_then(|(width, height)| width.checked_mul(height))
        .filter(|count| (1..=MAX_PIXELS).contains(count))
        .ok_or_else(|| driver_error("ASI frame exceeds the supported pixel count"))
}

fn driver_error(message: &str) -> DeviceError {
    DeviceError::new(ErrorKind::Driver, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn video_delivers_frames_and_returns_to_single_exposures() {
        let pool = FramePool::new(1);
        let mut camera = fake_camera();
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
        assert!(
            camera
                .start(ExposureRequest::light(Duration::from_millis(5)))
                .is_err()
        );
        assert!(camera.poll_video(&pool).unwrap().is_none());
        let frame = camera.poll_video(&pool).unwrap().unwrap();
        assert_eq!((frame.width, frame.height), (8, 2));
        assert_eq!(camera.video_lost().unwrap(), 4);
        camera.stop_video().unwrap();
        assert!(camera.poll_video(&pool).is_err());
        camera
            .start(ExposureRequest::light(Duration::from_millis(5)))
            .unwrap();

        camera.abort().unwrap();
        camera.start_video(request).unwrap();
        crate::native::fake::REMOVED.set(true);
        let error = camera.poll_video(&pool).unwrap_err();
        assert_eq!(error.kind, ErrorKind::Disconnected);
    }

    /// A search and a connection can run in two processes, and the numbers differ between them.
    #[test]
    fn a_camera_connects_without_a_search_and_is_found_by_its_serial_number() {
        use crate::native::fake;

        let connect = |key| {
            let mut camera = fake_camera();
            camera.key = key;
            camera.connected = None;
            camera.connect().map(|()| {
                let id = camera.id;
                camera.disconnect().unwrap();
                id
            })
        };
        fake::PLUGGED.set(&[7, 9]);
        assert_eq!(connect(CameraKey::Number(1)).unwrap(), 1);
        let nine = CameraKey::Serial("0000000000000009".into());
        assert_eq!(connect(nine.clone()).unwrap(), 1);
        let serials: Vec<_> = fake::sdk()
            .inventory()
            .unwrap()
            .into_iter()
            .map(|(_, serial)| serial.unwrap())
            .collect();
        assert_eq!(serials, ["0000000000000007", "0000000000000009"]);
        // Both unplugged, then in another order.
        fake::PLUGGED.set(&[]);
        assert_eq!(
            connect(nine.clone()).unwrap_err().kind,
            ErrorKind::Disconnected
        );
        fake::PLUGGED.set(&[9, 7]);
        assert_eq!(connect(nine).unwrap(), 0);
        // One camera alone needs no serial number.
        fake::PLUGGED.set(&[7]);
        assert_eq!(fake::sdk().inventory().unwrap()[0].1, None);
    }

    fn fake_camera() -> NativeCamera {
        let exposure = ControlCaps::writable(EXPOSURE, 1, 1_000_000);
        NativeCamera {
            sdk: crate::native::fake::sdk(),
            key: CameraKey::Number(0),
            id: 0,
            model: String::new(),
            connected: Some(Connected {
                caps: CameraCaps {
                    width: 64,
                    height: 32,
                    bit_depth: 12,
                    ..CameraCaps::default()
                },
                controls: vec![exposure],
            }),
            pending: None,
            video: None,
            bin: 1,
        }
    }

    #[test]
    fn asis_roi_uses_binned_offsets_and_aligns_full_frames() {
        let full = plan_roi(3096, 2080, 2, None).unwrap();
        assert_eq!(
            full,
            Roi {
                x: 0,
                y: 0,
                width: 1544,
                height: 1040,
                bin: 2
            }
        );
        let window = SubFrame {
            x: 3,
            y: 5,
            width: 80,
            height: 40,
        };
        let roi = plan_roi(3096, 2080, 2, Some(window)).unwrap();
        assert_eq!((roi.x, roi.y, roi.bin), (3, 5, 2));
        assert_eq!((parity(roi.x), parity(roi.y)), (1, 1));
        assert!(
            plan_roi(
                3096,
                2080,
                2,
                Some(SubFrame {
                    width: 82,
                    ..window
                })
            )
            .is_err()
        );
        assert!(
            plan_roi(
                3096,
                2080,
                2,
                Some(SubFrame {
                    x: u32::MAX,
                    ..window
                })
            )
            .is_err()
        );
    }

    #[test]
    fn protects_native_buffer_geometry_and_maps_bayer_layout() {
        assert_eq!(pixel_count(6248, 4176).unwrap(), 26_091_648);
        assert!(pixel_count(u32::MAX, u32::MAX).is_err());
        assert!(pixel_count(0, 100).is_err());
        assert_eq!(sensor_type(1, 2), SensorType::Grbg);
        assert_eq!(sensor_type(1, 3), SensorType::Gbrg);
        assert_eq!(sensor_type(0, 0), SensorType::Monochrome);
    }
}
