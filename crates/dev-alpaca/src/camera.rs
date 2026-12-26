// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Alpaca camera and guide-camera driver.

use crate::{device::Device, transport::lost_reply};
use ferrosky_core::{
    error::{DeviceError, DeviceResult, ErrorKind},
    frame::{FramePool, RawFrame, SensorType},
};
use ferrosky_equipment::{
    CameraActivity, CameraCaps, CameraDriver, CameraStatus, ExposureRequest, GuideDirection,
    RangeCaps, SubFrame, properties::DeviceProperty,
};
use jiff::{SignedDuration, Timestamp};
use serde_json::{Map, Value};
use std::time::Duration;

// Bound the allocation even if a misbehaving server reports unrealistic geometry.
const MAX_SAMPLES: usize = 150_000_000;

/// How far the camera's clock may be off before its exposure start is not used.
const CLOCK_LIMIT: SignedDuration = SignedDuration::from_secs(60);

/// How much longer than asked for a guide pulse may take.
const PULSE_GRACE: Duration = Duration::from_secs(5);

pub(crate) struct Camera {
    device: Device,
    caps: Option<CameraCaps>,
    can_abort: bool,
    can_stop: bool,
    exposure: Option<Exposure>,
}

struct Exposure {
    area: SubFrame,
    binning: u8,
    started: Timestamp,
    duration: Duration,
}

impl Camera {
    pub(crate) fn new(device: Device) -> Self {
        Self {
            device,
            caps: None,
            can_abort: false,
            can_stop: false,
            exposure: None,
        }
    }

    fn caps(&self) -> DeviceResult<&CameraCaps> {
        self.caps.as_ref().ok_or_else(DeviceError::not_connected)
    }

    async fn read_range(
        &self,
        value: &str,
        min: &str,
        max: &str,
        presets: &str,
    ) -> DeviceResult<RangeCaps> {
        let unusable = |problem: &str| {
            tracing::warn!(value, problem, "Alpaca camera setting is not offered");
            Ok(RangeCaps::default())
        };
        let Some(current) = self.device.optional::<i32>(value).await? else {
            return Ok(RangeCaps::default());
        };
        let (min, max) = tokio::try_join!(
            self.device.optional::<i32>(min),
            self.device.optional::<i32>(max),
        )?;
        let (min, max, presets) = match (min, max) {
            (Some(min), Some(max)) => (min, max, Vec::new()),
            (None, None) => {
                let names: Vec<String> = self.device.optional(presets).await?.unwrap_or_default();
                if names.is_empty() {
                    return Ok(RangeCaps::default());
                }
                let Ok(last) = i32::try_from(names.len() - 1) else {
                    return unusable("too many presets");
                };
                (0, last, names)
            }
            _ => return unusable("incomplete range"),
        };
        if !(min..=max).contains(&current) {
            return unusable("current value outside its range");
        }
        Ok(RangeCaps {
            can_set: true,
            min,
            max,
            default: current,
            presets,
        })
    }

    async fn write_range(
        &self,
        range: &RangeCaps,
        value: i32,
        member: &str,
        parameter: &str,
    ) -> DeviceResult<()> {
        if !range.can_set {
            return Err(DeviceError::not_supported(parameter));
        }
        if !(range.min..=range.max).contains(&value) {
            return Err(DeviceError::invalid(format!(
                "{parameter} is outside the supported range"
            )));
        }
        self.device
            .write(member, &[(parameter, &value.to_string())])
            .await
    }

    async fn set_area(&self, area: SubFrame) -> DeviceResult<()> {
        for (member, name, value) in [
            ("startx", "StartX", area.x),
            ("numx", "NumX", area.width),
            ("starty", "StartY", area.y),
            ("numy", "NumY", area.height),
        ] {
            self.device
                .write(member, &[(name, &value.to_string())])
                .await?;
        }
        Ok(())
    }

    async fn binning_axes(&self) -> DeviceResult<(u8, u8)> {
        let (x, y) = tokio::try_join!(
            self.device.read::<u8>("binx"),
            self.device.read::<u8>("biny"),
        )?;
        if x == 0 || y == 0 {
            return Err(bad_camera("invalid Alpaca camera binning"));
        }
        Ok((x, y))
    }

    async fn binning(&self) -> DeviceResult<u8> {
        let (x, y) = self.binning_axes().await?;
        // Keep the handle usable so callers can set square binning on a preconfigured camera.
        Ok(if x == y { x } else { 0 })
    }

    async fn stop_integration(&self) -> DeviceResult<()> {
        if self.can_abort {
            self.device.finish("abortexposure", &[]).await
        } else if self.can_stop {
            // StopExposure may leave a partial image, which is never published by this driver.
            self.device.finish("stopexposure", &[]).await
        } else {
            Err(DeviceError::not_supported("abort exposure"))
        }
    }
}

impl CameraDriver for Camera {
    async fn connect(&mut self) -> DeviceResult<()> {
        self.device.connect(true).await
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        if self.exposure.take().is_some() {
            let _ = self.stop_integration().await;
        }
        self.caps = None;
        self.device.connect(false).await
    }

    async fn capabilities(&mut self) -> DeviceResult<CameraCaps> {
        let (width, height, pixel_size_um, max_adu, max_bin_x, max_bin_y) = tokio::try_join!(
            self.device.read::<u32>("cameraxsize"),
            self.device.read::<u32>("cameraysize"),
            self.device.read::<f64>("pixelsizex"),
            self.device.read::<u32>("maxadu"),
            self.device.read::<u8>("maxbinx"),
            self.device.read::<u8>("maxbiny"),
        )?;
        let bit_depth = u8::try_from(max_adu.bit_width())
            .map_err(|_| bad_camera("invalid Alpaca camera bit depth"))?;
        let max_bin = max_bin_x.min(max_bin_y);
        if width == 0 || height == 0 || pixel_size_um <= 0.0 || max_bin == 0 || bit_depth == 0 {
            return Err(bad_camera("invalid Alpaca camera sensor geometry"));
        }
        if bit_depth > 16 {
            return Err(DeviceError::not_supported(
                "Alpaca camera samples above 16 bits",
            ));
        }
        let (sensor, has_shutter, can_set_temperature, can_pulse_guide, can_abort, can_stop) = tokio::try_join!(
            self.device.optional::<u8>("sensortype"),
            self.device.read("hasshutter"),
            self.device.read("cansetccdtemperature"),
            self.device.read("canpulseguide"),
            self.device.read("canabortexposure"),
            self.device.read("canstopexposure"),
        )?;
        let sensor_type = sensor_type(sensor.unwrap_or_default())?;
        if sensor_type == SensorType::Color {
            return Err(DeviceError::not_supported(
                "multi-plane Alpaca camera frames",
            ));
        }
        let bayer_offset = if is_mosaic(sensor_type) {
            tokio::try_join!(
                self.device.read("bayeroffsetx"),
                self.device.read("bayeroffsety"),
            )?
        } else {
            (0, 0)
        };
        let (
            gain,
            offset,
            readout_modes,
            exposure_min_s,
            exposure_max_s,
            electrons_per_adu,
            sensor_name,
        ) = tokio::try_join!(
            self.read_range("gain", "gainmin", "gainmax", "gains"),
            self.read_range("offset", "offsetmin", "offsetmax", "offsets"),
            self.device.optional::<Vec<String>>("readoutmodes"),
            self.device.read::<f64>("exposuremin"),
            self.device.read::<f64>("exposuremax"),
            self.device.optional::<f64>("electronsperadu"),
            self.device.optional::<String>("sensorname"),
        )?;
        if exposure_min_s < 0.0 || exposure_max_s < exposure_min_s {
            return Err(bad_camera("invalid Alpaca camera exposure limits"));
        }
        self.can_abort = can_abort;
        self.can_stop = can_stop;
        let caps = CameraCaps {
            width,
            height,
            pixel_size_um,
            bit_depth,
            sensor_type,
            bayer_offset,
            max_bin,
            binning_modes: (1..=max_bin).collect(),
            has_shutter,
            can_set_temperature,
            gain,
            offset,
            readout_modes: readout_modes.unwrap_or_default(),
            exposure_min_s,
            exposure_max_s,
            electrons_per_adu: electrons_per_adu.unwrap_or(0.0),
            can_subframe: true,
            can_pulse_guide,
            sensor_name: sensor_name.unwrap_or_default(),
            ..CameraCaps::default()
        };
        self.caps = Some(caps.clone());
        Ok(caps)
    }

    async fn status(&mut self) -> DeviceResult<CameraStatus> {
        let caps = self.caps()?;
        let (state, binning, temperature_c, cooler_on, cooler_power_pct, target_temperature_c) = tokio::try_join!(
            self.device.read::<u8>("camerastate"),
            self.binning(),
            self.device.known::<f64>("ccdtemperature"),
            self.device.known::<bool>("cooleron"),
            self.device.known::<f64>("coolerpower"),
            async {
                if caps.can_set_temperature {
                    self.device.known("setccdtemperature").await
                } else {
                    Ok(None)
                }
            },
        )?;
        let (gain, offset, readout_mode) = tokio::try_join!(
            optional_when(&self.device, caps.gain.can_set, "gain"),
            optional_when(&self.device, caps.offset.can_set, "offset"),
            optional_when(&self.device, !caps.readout_modes.is_empty(), "readoutmode"),
        )?;
        let state = match state {
            0 => CameraActivity::Idle,
            1 | 2 => CameraActivity::Exposing,
            3 | 4 => CameraActivity::Reading,
            5 => CameraActivity::Error,
            _ => return Err(bad_camera("unknown Alpaca camera activity")),
        };
        let cooler_on = cooler_on.unwrap_or_default();
        Ok(CameraStatus {
            state,
            temperature_c,
            cooler_on,
            cooler_power_pct,
            target_temperature_c,
            at_target_temperature: cooler_on
                && temperature_c
                    .zip(target_temperature_c)
                    .is_some_and(|(measured, target): (f64, f64)| (measured - target).abs() < 0.3),
            gain,
            offset,
            binning,
            readout_mode,
            ..CameraStatus::default()
        })
    }

    async fn start_exposure(&mut self, req: &ExposureRequest) -> DeviceResult<()> {
        let caps = self.caps()?;
        if self.exposure.is_some() {
            return Err(DeviceError::busy(
                "Alpaca camera still has an exposure pending",
            ));
        }
        let seconds = req.duration.as_secs_f64();
        // Bias and dark frames may be shorter than the shortest light frame.
        let min = if req.light { caps.exposure_min_s } else { 0.0 };
        if !(min..=caps.exposure_max_s).contains(&seconds) {
            return Err(DeviceError::invalid(
                "exposure duration is outside the camera limits",
            ));
        }
        let binning = self.binning().await?;
        if binning == 0 {
            return Err(DeviceError::invalid(
                "set square camera binning before exposing",
            ));
        }
        let area = exposure_area(caps, binning, req.subframe)?;
        self.set_area(area).await?;
        let args = [
            ("Duration", &*seconds.to_string()),
            ("Light", if req.light { "true" } else { "false" }),
        ];
        let started = Timestamp::now();
        let mut result = self.device.write_once("startexposure", &args).await;
        if result.as_ref().is_err_and(lost_reply) {
            // The camera may expose all the same. If not, ask it once more.
            result = match self.device.read::<u8>("camerastate").await {
                Ok(1..=4) => Ok(()),
                _ => self.device.write_once("startexposure", &args).await,
            };
        }
        if let Err(error) = result {
            if lost_reply(&error) || matches!(error.kind, ErrorKind::Timeout | ErrorKind::Cancelled)
            {
                let _ = self.stop_integration().await;
            }
            return Err(error);
        }
        self.exposure = Some(Exposure {
            area,
            binning,
            started,
            duration: req.duration,
        });
        Ok(())
    }

    async fn image_ready(&mut self) -> DeviceResult<bool> {
        let result = match self.device.read("imageready").await {
            // `ImageReady` stays false after a failed exposure.
            Ok(false) if matches!(self.device.read::<u8>("camerastate").await, Ok(5)) => {
                Err(bad_camera("the camera reports a failed exposure"))
            }
            // One late answer must not cost a long exposure. The actor limits the whole wait.
            Err(error) if error.kind == ErrorKind::Timeout => Ok(false),
            result => result,
        };
        if result.is_err() && self.exposure.take().is_some() {
            let _ = self.stop_integration().await;
        }
        result
    }

    async fn download(&mut self, pool: &FramePool) -> DeviceResult<RawFrame> {
        let exposure = self.exposure.take().ok_or_else(|| {
            DeviceError::new(ErrorKind::Conflict, "no Alpaca exposure is pending")
        })?;
        let result = self.read_frame(pool, &exposure).await;
        if result
            .as_ref()
            .is_err_and(|error| error.kind == ErrorKind::Cancelled)
        {
            let _ = self.stop_integration().await;
        }
        result
    }

    async fn abort_exposure(&mut self) -> DeviceResult<()> {
        self.exposure = None;
        self.stop_integration().await
    }

    async fn set_gain(&mut self, value: i32) -> DeviceResult<()> {
        self.write_range(&self.caps()?.gain, value, "gain", "Gain")
            .await
    }

    async fn set_offset(&mut self, value: i32) -> DeviceResult<()> {
        self.write_range(&self.caps()?.offset, value, "offset", "Offset")
            .await
    }

    async fn set_binning(&mut self, value: u8) -> DeviceResult<()> {
        if !self.caps()?.binning_modes.contains(&value) {
            return Err(DeviceError::invalid("unsupported Alpaca camera binning"));
        }
        let (previous_x, previous_y) = self.binning_axes().await?;
        if previous_x != value {
            self.device
                .write("binx", &[("BinX", &value.to_string())])
                .await?;
        }
        if previous_y != value
            && let Err(error) = self
                .device
                .write("biny", &[("BinY", &value.to_string())])
                .await
        {
            if previous_x != value {
                let _ = self
                    .device
                    .finish("binx", &[("BinX", &previous_x.to_string())])
                    .await;
            }
            return Err(error);
        }
        Ok(())
    }

    async fn set_readout_mode(&mut self, mode: u32) -> DeviceResult<()> {
        let modes = &self.caps()?.readout_modes;
        if modes.is_empty() {
            return Err(DeviceError::not_supported("readout mode"));
        }
        if usize::try_from(mode).map_or(true, |mode| mode >= modes.len()) {
            return Err(DeviceError::invalid(
                "readout mode is outside the supported range",
            ));
        }
        self.device
            .write("readoutmode", &[("ReadoutMode", &mode.to_string())])
            .await
    }

    async fn set_cooler(&mut self, enabled: bool) -> DeviceResult<()> {
        self.device
            .write(
                "cooleron",
                &[("CoolerOn", if enabled { "true" } else { "false" })],
            )
            .await
    }

    async fn set_target_temperature(&mut self, celsius: f64) -> DeviceResult<()> {
        if !self.caps()?.can_set_temperature {
            return Err(DeviceError::not_supported("cooling"));
        }
        if !celsius.is_finite() {
            return Err(DeviceError::invalid("cooler temperature must be finite"));
        }
        self.device
            .write(
                "setccdtemperature",
                &[("SetCCDTemperature", &celsius.to_string())],
            )
            .await
    }

    async fn pulse_guide(
        &mut self,
        direction: GuideDirection,
        duration: Duration,
    ) -> DeviceResult<()> {
        if !self.caps()?.can_pulse_guide {
            return Err(DeviceError::not_supported("pulse guiding"));
        }
        let millis = i32::try_from(duration.as_millis())
            .map_err(|_| DeviceError::invalid("guide pulse duration is too long"))?;
        if millis == 0 {
            return Err(DeviceError::invalid(
                "guide pulse duration must be at least 1 ms",
            ));
        }
        let direction = match direction {
            GuideDirection::North => "0",
            GuideDirection::South => "1",
            GuideDirection::East => "2",
            GuideDirection::West => "3",
        };
        let duration_ms = millis.to_string();
        let pulse = async {
            let params = [("Direction", direction), ("Duration", &*duration_ms)];
            match self.device.write_once("pulseguide", &params).await {
                // The pulse may run; a second one would double the correction.
                Err(error) if lost_reply(&error) => {}
                result => result?,
            }
            while self.device.read::<bool>("ispulseguiding").await? {
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
            Ok(())
        };
        tokio::time::timeout(duration + PULSE_GRACE, pulse)
            .await
            .map_err(|_| {
                DeviceError::new(ErrorKind::Timeout, "Alpaca guide pulse did not finish")
            })?
    }

    async fn properties(&mut self) -> DeviceResult<Vec<DeviceProperty>> {
        self.device.properties().await
    }

    async fn set_properties(&mut self, values: Map<String, Value>) -> DeviceResult<()> {
        self.device.set_properties(values).await
    }
}

impl Camera {
    async fn read_frame(&self, pool: &FramePool, exposure: &Exposure) -> DeviceResult<RawFrame> {
        let caps = self.caps()?;
        let area = exposure.area;
        let samples = usize::try_from(u64::from(area.width) * u64::from(area.height))
            .ok()
            .filter(|count| *count <= MAX_SAMPLES)
            .ok_or_else(|| DeviceError::invalid("exposure area exceeds the camera image limit"))?;
        let image = self.device.image_array(pool, samples).await?;
        if image.channels != 1 {
            return Err(DeviceError::not_supported(
                "multi-plane Alpaca camera frames",
            ));
        }
        if (image.width, image.height) != (area.width, area.height) {
            return Err(bad_camera(
                "Alpaca image dimensions do not match the exposure area",
            ));
        }
        // The frame is here, so nothing about these two may lose it.
        let (started, duration) = tokio::join!(
            self.device.read::<String>("lastexposurestarttime"),
            self.device.read::<f64>("lastexposureduration"),
        );
        let exposure_start = started
            .ok()
            .and_then(|text| exposure_timestamp(&text))
            // A device without a set clock would date the frame and its folder wrongly.
            .filter(|time| time.duration_since(exposure.started).abs() <= CLOCK_LIMIT)
            .unwrap_or(exposure.started);
        let exposure_duration = duration
            .ok()
            .and_then(|seconds| Duration::try_from_secs_f64(seconds).ok())
            .unwrap_or(exposure.duration);
        let (sensor_type, bayer_offset) = frame_sensor(caps, exposure);
        Ok(RawFrame {
            width: image.width,
            height: image.height,
            bit_depth: caps.bit_depth,
            pixels: image.pixels,
            sensor_type,
            bayer_offset,
            exposure_start,
            exposure_duration,
        })
    }
}

async fn optional_when<T: serde::de::DeserializeOwned + Send + 'static>(
    device: &Device,
    enabled: bool,
    member: &str,
) -> DeviceResult<Option<T>> {
    if enabled {
        device.optional(member).await
    } else {
        Ok(None)
    }
}

fn bad_camera(message: &str) -> DeviceError {
    DeviceError::new(ErrorKind::Driver, message)
}

fn sensor_type(value: u8) -> DeviceResult<SensorType> {
    match value {
        0 => Ok(SensorType::Monochrome),
        1 => Ok(SensorType::Color),
        2 => Ok(SensorType::Rggb),
        3 => Ok(SensorType::Cmyg),
        4 => Ok(SensorType::Cmyg2),
        5 => Ok(SensorType::Lrgb),
        _ => Err(bad_camera("unknown Alpaca camera sensor type")),
    }
}

fn is_mosaic(sensor: SensorType) -> bool {
    !matches!(sensor, SensorType::Monochrome | SensorType::Color)
}

fn exposure_area(
    caps: &CameraCaps,
    binning: u8,
    subframe: Option<SubFrame>,
) -> DeviceResult<SubFrame> {
    let width = caps.width / u32::from(binning);
    let height = caps.height / u32::from(binning);
    let area = subframe.unwrap_or(SubFrame {
        x: 0,
        y: 0,
        width,
        height,
    });
    if area.width == 0
        || area.height == 0
        || area.x.checked_add(area.width).is_none_or(|end| end > width)
        || area
            .y
            .checked_add(area.height)
            .is_none_or(|end| end > height)
    {
        return Err(DeviceError::invalid(
            "subframe is outside the binned camera sensor",
        ));
    }
    if u64::from(area.width) * u64::from(area.height) > MAX_SAMPLES as u64 {
        return Err(DeviceError::invalid(
            "exposure area exceeds the camera image limit",
        ));
    }
    Ok(area)
}

fn exposure_timestamp(input: &str) -> Option<Timestamp> {
    // ASCOM's FITS format has no time-zone suffix and is always UTC.
    input.parse().or_else(|_| format!("{input}Z").parse()).ok()
}

fn frame_sensor(caps: &CameraCaps, exposure: &Exposure) -> (SensorType, (u8, u8)) {
    if !is_mosaic(caps.sensor_type) {
        return (caps.sensor_type, (0, 0));
    }
    if exposure.binning.is_multiple_of(2) {
        return (SensorType::Monochrome, (0, 0));
    }
    // The camera reports offsets from the sensor origin, not the requested subframe.
    let (x, y) = caps.bayer_offset;
    let x = x ^ u8::try_from(exposure.area.x % 2).unwrap_or_default();
    let y = y ^ u8::try_from(exposure.area.y % 2).unwrap_or_default();
    (caps.sensor_type, (x, y))
}
