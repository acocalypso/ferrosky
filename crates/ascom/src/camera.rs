// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use std::sync::Arc;
use std::time::Duration;

use ferrosky_core::clock::Clock;
use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_core::frame::{FramePool, RawFrame, SensorType};
use ferrosky_equipment::{
    CameraActivity, CameraCaps, CameraDriver, CameraStatus, ExposureRequest, GuideDirection,
    RangeCaps, SubFrame,
};
use jiff::Timestamp;

use ferrosky_equipment::DeviceProperty;
use serde_json::{Map, Value};

use crate::ComValue;
use crate::driver::{Device, guide_command, known, supported, wrong_type};

const GAIN: Setting = Setting {
    current: "Gain",
    min: "GainMin",
    max: "GainMax",
    names: "Gains",
};
const OFFSET: Setting = Setting {
    current: "Offset",
    min: "OffsetMin",
    max: "OffsetMax",
    names: "Offsets",
};

/// Longest exposure assumed when a driver (`ICameraV1`) states no `ExposureMax`.
const MAX_EXPOSURE_S: f64 = 86_400.0;

struct Setting {
    current: &'static str,
    min: &'static str,
    max: &'static str,
    names: &'static str,
}

pub(super) struct Camera {
    device: Device,
    clock: Arc<dyn Clock>,
    caps: CameraCaps,
    bin: u8,
    can_abort: bool,
    can_stop: bool,
    /// The last order to the cooler, for drivers that do not report `CoolerOn`.
    cooler_ordered: bool,
    exposure: Option<Exposure>,
}

/// The exposure that was started and not yet downloaded.
#[derive(Clone, Copy)]
struct Exposure {
    request: ExposureRequest,
    frame: SubFrame,
    bin: u8,
    started: Timestamp,
}

impl Camera {
    pub(super) fn new(device: Device, clock: Arc<dyn Clock>) -> Self {
        Self {
            device,
            clock,
            caps: CameraCaps::default(),
            bin: 1,
            can_abort: true,
            can_stop: false,
            cooler_ordered: false,
            exposure: None,
        }
    }

    async fn range(&self, setting: Setting) -> DeviceResult<RangeCaps> {
        let Some(default) = supported(self.device.read_int(setting.current).await)? else {
            return Ok(RangeCaps::default());
        };
        if let Some(presets) = supported(self.device.com.strings(setting.names).await)?
            && let Some(last) = presets.len().checked_sub(1)
        {
            let max = i32::try_from(last).map_err(|_| wrong_type(setting.names, "bounded list"))?;
            return Ok(RangeCaps {
                can_set: true,
                min: 0,
                max,
                default,
                presets,
            });
        }
        let min = supported(self.device.read_int(setting.min).await)?;
        let max = supported(self.device.read_int(setting.max).await)?;
        Ok(match (min, max) {
            (Some(min), Some(max)) => RangeCaps {
                can_set: true,
                min,
                max,
                default,
                presets: Vec::new(),
            },
            _ => RangeCaps::default(),
        })
    }

    async fn sensor_details(&self) -> DeviceResult<(SensorType, (u8, u8))> {
        let sensor_type = match supported(self.device.read_int("SensorType").await)?.unwrap_or(0) {
            0 => SensorType::Monochrome,
            1 => SensorType::Color,
            2 => SensorType::Rggb,
            3 => SensorType::Cmyg,
            4 => SensorType::Cmyg2,
            5 => SensorType::Lrgb,
            _ => return Err(wrong_type("SensorType", "known camera sensor type")),
        };
        let read_offset = async |property| {
            let value = supported(self.device.read_int(property).await)?.unwrap_or(0);
            u8::try_from(value).map_err(|_| wrong_type(property, "valid Bayer offset"))
        };
        let offsets = match sensor_type {
            SensorType::Monochrome | SensorType::Color => (0, 0),
            _ => (
                read_offset("BayerOffsetX").await?,
                read_offset("BayerOffsetY").await?,
            ),
        };
        Ok((sensor_type, offsets))
    }

    async fn binning(&self) -> DeviceResult<u8> {
        u8::try_from(self.device.read_uint("BinX").await?)
            .ok()
            .filter(|bin| *bin > 0)
            .ok_or_else(|| wrong_type("BinX", "valid binning"))
    }

    /// `AbortExposure`, or `StopExposure` on cameras that cannot abort.
    async fn stop_integration(&self) -> DeviceResult<()> {
        if self.can_abort {
            self.device.command("AbortExposure", Vec::new()).await
        } else if self.can_stop {
            // StopExposure may leave a partial image, which is never published by this driver.
            self.device.command("StopExposure", Vec::new()).await
        } else {
            Err(DeviceError::not_supported("abort exposure"))
        }
    }

    async fn write_subframe(&self, frame: SubFrame) -> DeviceResult<()> {
        for (member, value) in [
            ("StartX", frame.x),
            ("StartY", frame.y),
            ("NumX", frame.width),
            ("NumY", frame.height),
        ] {
            let value = i32::try_from(value).map_err(|_| {
                DeviceError::invalid(format!("{member} exceeds ASCOM camera limits"))
            })?;
            self.device.com.set(member, ComValue::Int(value)).await?;
        }
        Ok(())
    }
}

impl CameraDriver for Camera {
    async fn properties(&mut self) -> DeviceResult<Vec<DeviceProperty>> {
        self.device.properties().await
    }

    async fn set_properties(&mut self, values: Map<String, Value>) -> DeviceResult<()> {
        self.device.set_properties(values).await
    }

    async fn connect(&mut self) -> DeviceResult<()> {
        self.device.connect().await
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        if self.exposure.take().is_some() {
            let _ = self.stop_integration().await;
        }
        self.device.disconnect().await
    }

    async fn capabilities(&mut self) -> DeviceResult<CameraCaps> {
        let width = self.device.read_uint("CameraXSize").await?;
        let height = self.device.read_uint("CameraYSize").await?;
        let counts = self.device.read_uint("MaxADU").await?;
        let bit_depth =
            u8::try_from(counts.bit_width()).map_err(|_| wrong_type("MaxADU", "pixel count"))?;
        let (sensor_type, bayer_offset) = self.sensor_details().await?;
        let max_bin_x = self.device.read_uint("MaxBinX").await?;
        let max_bin_y = self.device.read_uint("MaxBinY").await?;
        let max_bin = u8::try_from(max_bin_x.min(max_bin_y))
            .map_err(|_| wrong_type("MaxBinX/MaxBinY", "valid binning count"))?;
        let readout_modes =
            supported(self.device.com.strings("ReadoutModes").await)?.unwrap_or_default();
        self.can_abort =
            supported(self.device.read_bool("CanAbortExposure").await)?.unwrap_or(true);
        self.can_stop = supported(self.device.read_bool("CanStopExposure").await)?.unwrap_or(false);
        // Added with interface version 2.
        let exposure_min_s = supported(self.device.read_float("ExposureMin").await)?.unwrap_or(0.0);
        let exposure_max_s =
            supported(self.device.read_float("ExposureMax").await)?.unwrap_or(MAX_EXPOSURE_S);
        self.caps = CameraCaps {
            width,
            height,
            pixel_size_um: self.device.read_float("PixelSizeX").await?,
            bit_depth,
            sensor_type,
            bayer_offset,
            max_bin,
            binning_modes: (1..=max_bin).collect(),
            has_shutter: self.device.read_bool("HasShutter").await?,
            can_set_temperature: self.device.read_bool("CanSetCCDTemperature").await?,
            has_dew_heater: false,
            gain: self.range(GAIN).await?,
            offset: self.range(OFFSET).await?,
            usb_limit: RangeCaps::default(),
            readout_modes,
            exposure_min_s,
            exposure_max_s,
            electrons_per_adu: supported(self.device.read_float("ElectronsPerADU").await)?
                .unwrap_or(1.0),
            can_subframe: true,
            can_pulse_guide: self.device.read_bool("CanPulseGuide").await?,
            sensor_name: supported(self.device.read_text("SensorName").await)?.unwrap_or_default(),
        };
        Ok(self.caps.clone())
    }

    async fn status(&mut self) -> DeviceResult<CameraStatus> {
        self.bin = self.binning().await?;
        let state = match self.device.read_int("CameraState").await? {
            0 => CameraActivity::Idle,
            1 | 2 => CameraActivity::Exposing,
            3 | 4 => CameraActivity::Reading,
            5 => CameraActivity::Error,
            _ => return Err(wrong_type("CameraState", "known camera activity")),
        };
        // Cooling values may be unavailable for a moment (InvalidOperation, ValueNotSet).
        let temperature_c = known(self.device.read_float("CCDTemperature").await)?;
        let target_temperature_c = if self.caps.can_set_temperature {
            known(self.device.read_float("SetCCDTemperature").await)?
        } else {
            None
        };
        Ok(CameraStatus {
            state,
            temperature_c,
            target_temperature_c,
            cooler_on: known(self.device.read_bool("CoolerOn").await)?
                .unwrap_or(self.cooler_ordered),
            cooler_power_pct: known(self.device.read_float("CoolerPower").await)?,
            at_target_temperature: temperature_c
                .zip(target_temperature_c)
                .is_some_and(|(temperature, target)| (temperature - target).abs() <= 0.5),
            gain: supported(self.device.read_int("Gain").await)?,
            offset: supported(self.device.read_int("Offset").await)?,
            binning: self.bin,
            readout_mode: supported(self.device.read_uint("ReadoutMode").await)?,
            ..CameraStatus::default()
        })
    }

    async fn start_exposure(&mut self, req: &ExposureRequest) -> DeviceResult<()> {
        if self.caps.sensor_type == SensorType::Color {
            return Err(DeviceError::not_supported(
                "ASCOM images with more than one sample per pixel",
            ));
        }
        if u32::from(self.caps.bit_depth) > u16::BITS {
            return Err(DeviceError::not_supported(
                "ASCOM images above 16 bits per pixel",
            ));
        }
        self.bin = self.binning().await?;
        if let Some(bin_y) = supported(self.device.read_uint("BinY").await)?
            && bin_y != u32::from(self.bin)
        {
            return Err(DeviceError::invalid(
                "set square camera binning before exposing",
            ));
        }
        let bin = u32::from(self.bin);
        let frame = req.subframe.unwrap_or(SubFrame {
            x: 0,
            y: 0,
            width: self.caps.width / bin,
            height: self.caps.height / bin,
        });
        self.write_subframe(frame).await?;
        let started_at = self.clock.now();
        self.device
            .command(
                "StartExposure",
                vec![
                    ComValue::Float(req.duration.as_secs_f64()),
                    ComValue::Bool(req.light),
                ],
            )
            .await?;
        self.exposure = Some(Exposure {
            request: *req,
            frame,
            bin: self.bin,
            started: started_at,
        });
        Ok(())
    }

    async fn image_ready(&mut self) -> DeviceResult<bool> {
        let result = match self.device.read_bool("ImageReady").await {
            // A failed exposure never becomes ready; only the camera state tells.
            Ok(false) => match self.device.read_int("CameraState").await {
                Ok(5) => Err(DeviceError::new(
                    ErrorKind::Driver,
                    "ASCOM camera reports a failed exposure",
                )),
                Err(error) if error.kind == ErrorKind::Disconnected => Err(error),
                _ => Ok(false),
            },
            result => result,
        };
        if result.is_err() && self.exposure.take().is_some() {
            let _ = self.stop_integration().await;
        }
        result
    }

    async fn download(&mut self, pool: &FramePool) -> DeviceResult<RawFrame> {
        let Exposure {
            request,
            frame,
            bin,
            started,
        } = self.exposure.ok_or_else(|| {
            DeviceError::new(ErrorKind::Conflict, "no ASCOM exposure was started")
        })?;
        let pixels = self
            .device
            .com
            .image_pixels(pool.clone(), (frame.width, frame.height))
            .await?;
        self.exposure = None;
        let (sensor_type, bayer_offset) = frame_sensor(&self.caps, bin, frame);
        Ok(RawFrame {
            width: frame.width,
            height: frame.height,
            bit_depth: self.caps.bit_depth,
            pixels,
            sensor_type,
            bayer_offset,
            exposure_start: started,
            exposure_duration: request.duration,
        })
    }

    async fn abort_exposure(&mut self) -> DeviceResult<()> {
        self.exposure = None;
        self.stop_integration().await
    }

    async fn set_gain(&mut self, gain: i32) -> DeviceResult<()> {
        self.device.com.set("Gain", short("Gain", gain)?).await
    }

    async fn set_offset(&mut self, offset: i32) -> DeviceResult<()> {
        self.device.com.set("Offset", ComValue::Int(offset)).await
    }

    async fn set_binning(&mut self, bin: u8) -> DeviceResult<()> {
        let bin_value = ComValue::Short(i16::from(bin));
        self.device.com.set("BinX", bin_value.clone()).await?;
        self.device.com.set("BinY", bin_value).await?;
        self.bin = bin;
        Ok(())
    }

    async fn set_readout_mode(&mut self, mode: u32) -> DeviceResult<()> {
        let mode = i32::try_from(mode)
            .map_err(|_| DeviceError::invalid("invalid camera readout index"))?;
        self.device
            .com
            .set("ReadoutMode", short("ReadoutMode", mode)?)
            .await
    }

    async fn set_cooler(&mut self, on: bool) -> DeviceResult<()> {
        self.device.com.set("CoolerOn", ComValue::Bool(on)).await?;
        self.cooler_ordered = on;
        Ok(())
    }

    async fn set_target_temperature(&mut self, celsius: f64) -> DeviceResult<()> {
        self.device
            .com
            .set("SetCCDTemperature", ComValue::Float(celsius))
            .await
    }

    async fn pulse_guide(
        &mut self,
        direction: GuideDirection,
        duration: Duration,
    ) -> DeviceResult<()> {
        guide_command(&self.device, direction, duration).await
    }
}

/// The mosaic of a frame. `SensorType` and the Bayer offsets describe the unbinned sensor, so
/// an even binning mixes the colours into a monochrome image.
fn frame_sensor(caps: &CameraCaps, bin: u8, frame: SubFrame) -> (SensorType, (u8, u8)) {
    if matches!(caps.sensor_type, SensorType::Monochrome | SensorType::Color) {
        return (caps.sensor_type, (0, 0));
    }
    if bin.is_multiple_of(2) {
        return (SensorType::Monochrome, (0, 0));
    }
    // The camera reports offsets from the sensor origin, not the requested subframe.
    let (x, y) = caps.bayer_offset;
    let x = x ^ u8::from(frame.x & 1 != 0);
    let y = y ^ u8::from(frame.y & 1 != 0);
    (caps.sensor_type, (x, y))
}

fn short(member: &str, value: i32) -> DeviceResult<ComValue> {
    i16::try_from(value)
        .map(ComValue::Short)
        .map_err(|_| DeviceError::invalid(format!("{member} exceeds i16")))
}

#[cfg(test)]
mod tests;
