// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016-2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/Equipment/MyCamera/AtikCamera.cs

//! Atik camera driver.

use std::sync::Arc;
use std::time::{Duration, Instant};

use ferrosky_core::clock::Clock;
use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_core::frame::{FramePool, RawFrame, SensorType};
use ferrosky_equipment::{
    CameraCaps, CameraDriver, CameraStatus, DeviceProperty, DeviceThread, ExposureRequest,
    PropertyType, RangeCaps, SubFrame,
};
use serde_json::{Map, Value};

use crate::ffi::{
    self, Api, COLOUR_RGGB, COOL_HAS, COOL_ON, COOL_SETPOINT, COOL_WARMING, FLAG_HEATER,
    FLAG_PREVIEW, FLAG_SHUTTER, Handle, STATE_ERROR, STATE_IDLE,
};
use crate::hub::{Hub, Timing, release_on_drop};

/// Set point of a cooler that was never told one, as in the source.
const DEFAULT_TARGET_C: f64 = 20.0;
const DEFAULT_HEATER_POWER: i32 = 128;
const MAX_PIXELS: u64 = 256 * 1024 * 1024;
const PRESETS: [(u16, &str); 3] = [
    (ffi::OPT_PRESET_LOW, "Low"),
    (ffi::OPT_PRESET_MEDIUM, "Medium"),
    (ffi::OPT_PRESET_HIGH, "High"),
];
const CUSTOM: &str = "Custom";

struct Exposure {
    roi: SubFrame,
    bin: u8,
    started: Instant,
    stamp: jiff::Timestamp,
    duration: Duration,
}

/// State of one connected camera.
pub(crate) struct CameraSession {
    identity: String,
    handle: Handle,
    caps: CameraCaps,
    cooling_flags: i32,
    bayer: (i32, i32),
    bin: u8,
    readout: u32,
    cooler_on: bool,
    target_c: f64,
    heater_on: bool,
    heater_power: i32,
    /// Ids and names of the gain presets, `Custom` first; empty without presets.
    presets: Vec<(u16, &'static str)>,
    custom_gain: bool,
    pending: Option<Exposure>,
}

fn driver_error(message: &str) -> DeviceError {
    DeviceError::new(ErrorKind::Driver, message)
}

fn removed() -> DeviceError {
    DeviceError::new(ErrorKind::Disconnected, "the Atik camera was removed")
}

fn word(data: &[u8], at: usize) -> i32 {
    i32::from(u16::from_le_bytes([data[at], data[at + 1]]))
}

impl CameraSession {
    fn new(api: &dyn Api, identity: String, handle: Handle, name: &str) -> DeviceResult<Self> {
        let properties = api.properties(handle)?;
        let (colour, bayer_x, bayer_y) = api.colour(handle)?;
        let (max_x, max_y) = api.max_bin(handle)?;
        let width = u32::try_from(properties.width).unwrap_or(0);
        let height = u32::try_from(properties.height).unwrap_or(0);
        if width == 0 || height == 0 || u64::from(width) * u64::from(height) > MAX_PIXELS {
            return Err(driver_error("Atik camera reports an invalid sensor size"));
        }
        // Binning is symmetric here and limited to 10, as in the source.
        let max_bin = u8::try_from(max_x.min(max_y).clamp(1, 10)).unwrap_or(1);
        let cooling = api.cooling(handle).unwrap_or_default();
        let flags = properties.camera_flags;
        let can_set_temperature = cooling.flags & COOL_SETPOINT != 0;
        let cooler_on = can_set_temperature
            && cooling.flags & COOL_ON != 0
            && cooling.flags & COOL_WARMING == 0;
        let sensor_type = if colour == COLOUR_RGGB {
            SensorType::Rggb
        } else {
            SensorType::Monochrome
        };
        let mut session = Self {
            identity,
            handle,
            cooling_flags: cooling.flags,
            bayer: (bayer_x, bayer_y),
            bin: 1,
            readout: 0,
            cooler_on,
            target_c: if cooler_on {
                f64::from(cooling.set_point) / 100.0
            } else {
                DEFAULT_TARGET_C
            },
            heater_on: false,
            heater_power: DEFAULT_HEATER_POWER,
            presets: Vec::new(),
            custom_gain: false,
            pending: None,
            caps: CameraCaps {
                width,
                height,
                pixel_size_um: f64::from(properties.pixel_x_um),
                bit_depth: 16,
                sensor_type,
                bayer_offset: (parity(bayer_x), parity(bayer_y)),
                max_bin,
                binning_modes: (1..=max_bin).collect(),
                has_shutter: flags & FLAG_SHUTTER != 0,
                can_set_temperature,
                has_dew_heater: flags & FLAG_HEATER != 0,
                readout_modes: if flags & FLAG_PREVIEW != 0 {
                    vec!["Normal".into(), "Fast".into()]
                } else {
                    Vec::new()
                },
                // Cameras with a shutter have a longer minimum, as in the source.
                exposure_min_s: if flags & FLAG_SHUTTER != 0 {
                    0.2
                } else {
                    0.001
                },
                exposure_max_s: 3600.0,
                can_subframe: true,
                sensor_name: name.to_owned(),
                ..CameraCaps::default()
            },
        };
        session.options(api)?;
        Ok(session)
    }

    /// Gain, offset and presets of the CMOS models.
    fn options(&mut self, api: &dyn Api) -> DeviceResult<()> {
        let camera = self.handle;
        if api.has_option(camera, ffi::OPT_BIT_SEND_MODE) {
            api.set_option(camera, ffi::OPT_BIT_SEND_MODE, &0u16.to_le_bytes())?;
        }
        if !api.has_option(camera, ffi::OPT_PRESET_MODE) {
            return Ok(());
        }
        self.custom_gain = api.has_option(camera, ffi::OPT_CUSTOM_GAIN)
            && api.has_option(camera, ffi::OPT_CUSTOM_OFFSET);
        if self.custom_gain {
            self.presets.push((ffi::OPT_CUSTOM_GAIN, CUSTOM));
            for (option, range) in [
                (ffi::OPT_CUSTOM_GAIN, &mut self.caps.gain),
                (ffi::OPT_CUSTOM_OFFSET, &mut self.caps.offset),
            ] {
                // Minimum, maximum and current value, two bytes each.
                let mut data = [0; 6];
                api.get_option(camera, option, &mut data)?;
                *range = RangeCaps {
                    can_set: true,
                    min: word(&data, 0),
                    max: word(&data, 2),
                    default: word(&data, 4),
                    ..RangeCaps::default()
                };
            }
        }
        self.presets.extend(
            PRESETS
                .into_iter()
                .filter(|(option, _)| api.has_option(camera, *option)),
        );
        if self.custom_gain {
            self.set_preset(api, ffi::OPT_CUSTOM_GAIN)?;
        }
        Ok(())
    }

    fn set_preset(&self, api: &dyn Api, option: u16) -> DeviceResult<()> {
        api.set_option(self.handle, ffi::OPT_PRESET_MODE, &option.to_le_bytes())
    }

    fn preset(&self, api: &dyn Api) -> Option<(u16, &'static str)> {
        if self.presets.is_empty() {
            return None;
        }
        let mut data = [0; 2];
        api.get_option(self.handle, ffi::OPT_PRESET_MODE, &mut data)
            .ok()?;
        let option = u16::from_le_bytes(data);
        self.presets.iter().copied().find(|(id, _)| *id == option)
    }

    /// Current gain and offset, from the custom values or the chosen preset.
    fn gain_offset(&self, api: &dyn Api) -> (Option<i32>, Option<i32>) {
        match self.preset(api) {
            Some((ffi::OPT_CUSTOM_GAIN, _)) => {
                let read = |option| {
                    let mut data = [0; 6];
                    api.get_option(self.handle, option, &mut data)
                        .ok()
                        .map(|()| word(&data, 4))
                };
                (read(ffi::OPT_CUSTOM_GAIN), read(ffi::OPT_CUSTOM_OFFSET))
            }
            Some((option, _)) => {
                let mut data = [0; 5];
                match api.get_option(self.handle, option, &mut data) {
                    Ok(()) => (Some(word(&data, 1)), Some(word(&data, 3))),
                    Err(_) => (None, None),
                }
            }
            None => (None, None),
        }
    }

    fn set_custom(&self, api: &dyn Api, option: u16, value: i32) -> DeviceResult<()> {
        if !self.custom_gain {
            return Err(DeviceError::not_supported("Atik gain and offset"));
        }
        let value =
            u16::try_from(value).map_err(|_| DeviceError::invalid("value outside 0..=65535"))?;
        // A preset overrides the custom values, so writing one selects "Custom".
        self.set_preset(api, ffi::OPT_CUSTOM_GAIN)?;
        api.set_option(self.handle, option, &value.to_le_bytes())
    }

    fn alive(&self, api: &dyn Api) -> DeviceResult<()> {
        if api.is_connected(self.handle) {
            Ok(())
        } else {
            Err(removed())
        }
    }

    fn start(
        &mut self,
        api: &dyn Api,
        timing: Timing,
        request: ExposureRequest,
        stamp: jiff::Timestamp,
    ) -> DeviceResult<()> {
        self.alive(api)?;
        if self.pending.is_some() {
            return Err(DeviceError::busy("an Atik exposure is pending"));
        }
        let bin = u32::from(self.bin);
        let (width, height) = (self.caps.width / bin, self.caps.height / bin);
        let roi = request.subframe.unwrap_or(SubFrame {
            x: 0,
            y: 0,
            width,
            height,
        });
        let inside = |start: u32, size: u32, all: u32| {
            size > 0 && start.checked_add(size).is_some_and(|end| end <= all)
        };
        if !inside(roi.x, roi.width, width) || !inside(roi.y, roi.height, height) {
            return Err(DeviceError::invalid("Atik ROI outside the binned sensor"));
        }
        let request = request.at_least(self.caps.exposure_min_s);
        // A camera that was just aborted still flushes.
        let waited = Instant::now();
        loop {
            match api.state(self.handle) {
                STATE_IDLE => break,
                STATE_ERROR => return Err(driver_error("the Atik camera is in an error state")),
                _ if waited.elapsed() >= timing.idle_wait => {
                    return Err(DeviceError::busy("the Atik camera did not become idle"));
                }
                _ => std::thread::sleep(timing.poll),
            }
        }
        let unbinned = |value: u32| {
            i32::try_from(value * bin).map_err(|_| DeviceError::invalid("Atik ROI too large"))
        };
        api.set_bin(self.handle, i32::from(self.bin))?;
        api.set_subframe(
            self.handle,
            unbinned(roi.x)?,
            unbinned(roi.y)?,
            unbinned(roi.width)?,
            unbinned(roi.height)?,
        )?;
        if self.caps.has_shutter {
            api.set_dark(self.handle, !request.light)?;
        }
        // Not every camera can switch its amplifier.
        if let Err(error) = api.set_amplifier(self.handle, request.duration.as_secs_f64() > 2.5) {
            tracing::debug!(%error, "Atik amplifier not switched");
        }
        api.start(self.handle, request.duration.as_secs_f32())?;
        self.pending = Some(Exposure {
            roi,
            bin: self.bin,
            started: Instant::now(),
            stamp,
            duration: request.duration,
        });
        Ok(())
    }

    fn ready(&mut self, api: &dyn Api, timing: Timing) -> DeviceResult<bool> {
        let Some(exposure) = &self.pending else {
            return Err(driver_error("no Atik exposure is running"));
        };
        let over = exposure.started.elapsed().saturating_sub(exposure.duration);
        let failure = if !api.is_connected(self.handle) {
            removed()
        } else if api.image_ready(self.handle) {
            return Ok(true);
        } else {
            let state = api.state(self.handle);
            if state == STATE_ERROR {
                driver_error("the Atik camera reports an exposure error")
            } else if state == STATE_IDLE && over >= timing.idle_grace {
                // Ask again: the image may have arrived between the two calls.
                if api.image_ready(self.handle) {
                    return Ok(true);
                }
                driver_error("the Atik camera became idle without an image")
            } else if over >= timing.image {
                DeviceError::new(ErrorKind::Timeout, "the Atik image did not arrive in time")
            } else {
                return Ok(false);
            }
        };
        let _ = self.abort(api);
        Err(failure)
    }

    fn download(&mut self, api: &dyn Api, pool: &FramePool) -> DeviceResult<RawFrame> {
        self.alive(api)?;
        if !api.image_ready(self.handle) {
            return Err(DeviceError::busy("the Atik frame is not ready"));
        }
        let exposure = self
            .pending
            .take()
            .ok_or_else(|| driver_error("no Atik exposure is running"))?;
        let roi = exposure.roi;
        let size = api.image_size(self.handle)?;
        if u32::try_from(size.0) != Ok(roi.width) || u32::try_from(size.1) != Ok(roi.height) {
            return Err(driver_error(
                "the Atik image has another size than requested",
            ));
        }
        let mut pixels = pool.acquire(roi.width as usize * roi.height as usize);
        api.read_image(self.handle, pixels.as_mut_slice())?;
        let binned = exposure.bin > 1;
        let offset = |bayer: i32, start: u32| {
            if binned {
                0
            } else {
                parity(bayer) ^ u8::from(start % 2 == 1)
            }
        };
        Ok(RawFrame {
            width: roi.width,
            height: roi.height,
            bit_depth: self.caps.bit_depth,
            pixels: pixels.freeze(),
            sensor_type: if binned {
                SensorType::Monochrome
            } else {
                self.caps.sensor_type
            },
            bayer_offset: (offset(self.bayer.0, roi.x), offset(self.bayer.1, roi.y)),
            exposure_start: exposure.stamp,
            exposure_duration: exposure.duration,
        })
    }

    /// Aborts a pending exposure; does nothing without one.
    fn abort(&mut self, api: &dyn Api) -> DeviceResult<()> {
        if self.pending.take().is_none() {
            return Ok(());
        }
        api.abort(self.handle)
    }

    fn status(&mut self, api: &dyn Api) -> DeviceResult<CameraStatus> {
        self.alive(api)?;
        let temperature_c = match api.temperature(self.handle, 0) {
            Ok(sensors) if sensors > 0 => api
                .temperature(self.handle, 1)
                .ok()
                .map(|value| f64::from(value) / 100.0),
            _ => None,
        };
        let cooling = if self.cooling_flags & COOL_HAS == 0 {
            None
        } else {
            api.cooling(self.handle).ok()
        };
        let (gain, offset) = self.gain_offset(api);
        let target = self.caps.can_set_temperature.then_some(self.target_c);
        Ok(CameraStatus {
            temperature_c,
            cooler_on: self.cooler_on,
            cooler_power_pct: cooling.map(|c| (f64::from(c.level) / 2.55).clamp(0.0, 100.0)),
            target_temperature_c: target,
            at_target_temperature: self.cooler_on
                && temperature_c
                    .zip(target)
                    .is_some_and(|(now, set)| (now - set).abs() <= 0.5),
            gain,
            offset,
            binning: self.bin,
            readout_mode: (!self.caps.readout_modes.is_empty()).then_some(self.readout),
            dew_heater_on: self.heater_on,
            ..CameraStatus::default()
        })
    }

    fn set_cooler(&mut self, api: &dyn Api, on: bool) -> DeviceResult<()> {
        if !self.caps.can_set_temperature {
            return Err(DeviceError::not_supported("Atik cooler control"));
        }
        self.alive(api)?;
        if on {
            api.set_cooling(self.handle, centi(self.target_c))?;
        } else {
            api.warm_up(self.handle)?;
        }
        self.cooler_on = on;
        Ok(())
    }

    fn set_target(&mut self, api: &dyn Api, celsius: f64) -> DeviceResult<()> {
        if !self.caps.can_set_temperature {
            return Err(DeviceError::not_supported("Atik cooler control"));
        }
        if !(-100.0..=100.0).contains(&celsius) {
            return Err(DeviceError::invalid("temperature outside -100..100 °C"));
        }
        self.alive(api)?;
        self.target_c = celsius;
        if self.cooler_on {
            api.set_cooling(self.handle, centi(celsius))?;
        }
        Ok(())
    }

    fn properties(&self, api: &dyn Api) -> Vec<DeviceProperty> {
        let mut list = Vec::new();
        let property = |name: &str, label: &str, ty, value| DeviceProperty {
            name: name.into(),
            label: label.into(),
            ty,
            value,
            writable: true,
            min: None,
            max: None,
            step: None,
            choices: None,
            unit: None,
        };
        if let Some((_, current)) = self.preset(api) {
            let mut preset = property(
                "gain_preset",
                "Gain preset",
                PropertyType::Choice,
                current.into(),
            );
            preset.choices = Some(self.presets.iter().map(|(_, n)| (*n).into()).collect());
            list.push(preset);
        }
        if self.caps.has_dew_heater {
            let mut power = property(
                "window_heater_power",
                "Window heater power",
                PropertyType::Integer,
                self.heater_power.into(),
            );
            power.min = Some(1.0);
            power.max = Some(255.0);
            power.step = Some(1.0);
            list.push(power);
        }
        list
    }

    fn set_property(&mut self, api: &dyn Api, name: &str, value: &Value) -> DeviceResult<()> {
        match name {
            "gain_preset" => {
                let option = value
                    .as_str()
                    .and_then(|v| self.presets.iter().find(|(_, n)| *n == v))
                    .ok_or_else(|| DeviceError::invalid("unknown Atik gain preset"))?
                    .0;
                self.set_preset(api, option)
            }
            "window_heater_power" if self.caps.has_dew_heater => {
                let power = value
                    .as_i64()
                    .and_then(|v| i32::try_from(v).ok())
                    .filter(|v| (1..=255).contains(v))
                    .ok_or_else(|| DeviceError::invalid("heater power must be 1..=255"))?;
                if self.heater_on {
                    api.set_window_heater(self.handle, power)?;
                }
                self.heater_power = power;
                Ok(())
            }
            _ => Err(DeviceError::invalid(format!("unknown property {name}"))),
        }
    }
}

/// Celsius in the vendor's hundredths; the range was checked before.
#[allow(clippy::cast_possible_truncation)]
fn centi(celsius: f64) -> i32 {
    (celsius * 100.0).round() as i32
}

fn parity(value: i32) -> u8 {
    u8::from(value.rem_euclid(2) == 1)
}

impl Hub {
    fn connect_camera(&mut self, token: u64, identity: &str) -> DeviceResult<()> {
        if self.sessions.contains_key(&token) {
            return Ok(());
        }
        if self.sessions.values().any(|s| s.identity == identity) {
            return Err(DeviceError::busy("this Atik camera is already open"));
        }
        let (handle, name) = self.acquire(identity)?;
        match CameraSession::new(self.api()?, identity.to_owned(), handle, &name) {
            Ok(session) => {
                self.sessions.insert(token, session);
                Ok(())
            }
            Err(error) => {
                self.release_camera(identity);
                Err(error)
            }
        }
    }

    pub(crate) fn close_camera(&mut self, token: u64) {
        let Some(mut session) = self.sessions.remove(&token) else {
            return;
        };
        if let Ok(api) = self.api() {
            if let Err(error) = session.abort(api) {
                tracing::debug!(%error, "Atik abort on close failed");
            }
            // As in the source, never leave a cooled sensor to warm up uncontrolled.
            if session.cooler_on
                && api.is_connected(session.handle)
                && let Err(error) = api.warm_up(session.handle)
            {
                tracing::warn!(%error, "Atik warm-up on close failed");
            }
        }
        self.release_camera(&session.identity);
    }

    fn camera(&mut self, token: u64) -> DeviceResult<(&dyn Api, &mut CameraSession, Timing)> {
        match (self.api.as_deref(), self.sessions.get_mut(&token)) {
            (Some(api), Some(session)) => Ok((api, session, self.timing)),
            _ => Err(DeviceError::not_connected()),
        }
    }
}

/// Driver of one Atik camera.
pub(crate) struct Camera {
    pub(crate) thread: Arc<DeviceThread<Hub>>,
    pub(crate) token: u64,
    pub(crate) identity: String,
    pub(crate) clock: Arc<dyn Clock>,
}

impl Camera {
    async fn with<R: Send + 'static>(
        &self,
        f: impl FnOnce(&dyn Api, &mut CameraSession, Timing) -> DeviceResult<R> + Send + 'static,
    ) -> DeviceResult<R> {
        let token = self.token;
        self.thread
            .call(move |hub| {
                let (api, session, timing) = hub.camera(token)?;
                f(api, session, timing)
            })
            .await
    }
}

impl Drop for Camera {
    fn drop(&mut self) {
        release_on_drop(&self.thread, self.token);
    }
}

impl CameraDriver for Camera {
    async fn connect(&mut self) -> DeviceResult<()> {
        let (token, identity) = (self.token, self.identity.clone());
        self.thread
            .call(move |hub| hub.connect_camera(token, &identity))
            .await
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        let token = self.token;
        self.thread
            .call(move |hub| {
                hub.close_camera(token);
                Ok(())
            })
            .await
    }

    async fn capabilities(&mut self) -> DeviceResult<CameraCaps> {
        self.with(|_, s, _| Ok(s.caps.clone())).await
    }

    async fn status(&mut self) -> DeviceResult<CameraStatus> {
        self.with(|api, s, _| s.status(api)).await
    }

    async fn start_exposure(&mut self, request: &ExposureRequest) -> DeviceResult<()> {
        let request = *request;
        let clock = self.clock.clone();
        self.with(move |api, s, timing| s.start(api, timing, request, clock.now()))
            .await
    }

    async fn image_ready(&mut self) -> DeviceResult<bool> {
        self.with(|api, s, timing| s.ready(api, timing)).await
    }

    async fn download(&mut self, pool: &FramePool) -> DeviceResult<RawFrame> {
        let pool = pool.clone();
        self.with(move |api, s, _| s.download(api, &pool)).await
    }

    async fn abort_exposure(&mut self) -> DeviceResult<()> {
        self.with(|api, s, _| s.abort(api)).await
    }

    async fn set_binning(&mut self, bin: u8) -> DeviceResult<()> {
        self.with(move |_, s, _| {
            if s.pending.is_some() {
                return Err(DeviceError::busy("an Atik exposure is pending"));
            }
            if !s.caps.binning_modes.contains(&bin) {
                return Err(DeviceError::invalid("unsupported Atik binning"));
            }
            s.bin = bin;
            Ok(())
        })
        .await
    }

    async fn set_gain(&mut self, gain: i32) -> DeviceResult<()> {
        self.with(move |api, s, _| s.set_custom(api, ffi::OPT_CUSTOM_GAIN, gain))
            .await
    }

    async fn set_offset(&mut self, offset: i32) -> DeviceResult<()> {
        self.with(move |api, s, _| s.set_custom(api, ffi::OPT_CUSTOM_OFFSET, offset))
            .await
    }

    async fn set_readout_mode(&mut self, mode: u32) -> DeviceResult<()> {
        self.with(move |api, s, _| {
            if mode as usize >= s.caps.readout_modes.len() {
                return Err(DeviceError::not_supported("Atik readout mode"));
            }
            api.set_preview(s.handle, mode == 1)?;
            s.readout = mode;
            Ok(())
        })
        .await
    }

    async fn set_dew_heater(&mut self, on: bool) -> DeviceResult<()> {
        self.with(move |api, s, _| {
            if !s.caps.has_dew_heater {
                return Err(DeviceError::not_supported("dew heater"));
            }
            api.set_window_heater(s.handle, if on { s.heater_power } else { 0 })?;
            s.heater_on = on;
            Ok(())
        })
        .await
    }

    async fn set_cooler(&mut self, on: bool) -> DeviceResult<()> {
        self.with(move |api, s, _| s.set_cooler(api, on)).await
    }

    async fn set_target_temperature(&mut self, celsius: f64) -> DeviceResult<()> {
        self.with(move |api, s, _| s.set_target(api, celsius)).await
    }

    async fn properties(&mut self) -> DeviceResult<Vec<DeviceProperty>> {
        self.with(|api, s, _| Ok(s.properties(api))).await
    }

    async fn set_properties(&mut self, values: Map<String, Value>) -> DeviceResult<()> {
        self.with(move |api, s, _| {
            values
                .iter()
                .try_for_each(|(name, value)| s.set_property(api, name, value))
        })
        .await
    }
}
