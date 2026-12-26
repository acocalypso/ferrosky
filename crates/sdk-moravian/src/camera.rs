// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016-2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/Equipment/MyCamera/MoravianCamera.cs

//! Moravian camera driver.
//!
//! The Cx USB and Gx Ethernet cameras time their exposures themselves. The Gx USB library only
//! begins and ends an exposure, so this driver times it: up to half a second inside the start
//! call, longer ones at the first readiness poll after the requested duration.

use std::sync::Arc;
use std::time::{Duration, Instant};

use ferrosky_core::clock::Clock;
use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_core::frame::{FramePool, RawFrame, SensorType};
use ferrosky_equipment::{
    CameraCaps, CameraDriver, CameraStatus, DeviceThread, ExposureRequest, RangeCaps, SubFrame,
};

use crate::ffi::{self, Api, Area, Handle};
use crate::hub::{Hub, Timing, release_on_drop};

/// Set point that switches the cooler off: the library has no off call, and a set point above
/// the surroundings draws no power.
pub(crate) const COOLER_OFF_C: f32 = 40.0;
const MAX_PIXELS: u64 = 256 * 1024 * 1024;
const MAX_READ_MODES: i32 = 64;

struct Exposure {
    area: Area,
    bin: u8,
    shutter: bool,
    started: Instant,
    stamp: jiff::Timestamp,
    duration: Duration,
    /// The image waits for download (host-timed exposures).
    ended: bool,
}

/// State of one connected camera.
pub(crate) struct CameraSession {
    identity: String,
    handle: Handle,
    host_timed: bool,
    caps: CameraCaps,
    bin: u8,
    gain: Option<i32>,
    readout: u32,
    cooler_on: bool,
    target_c: Option<f64>,
    heater_on: bool,
    pending: Option<Exposure>,
}

fn driver_error(message: &str) -> DeviceError {
    DeviceError::new(ErrorKind::Driver, message)
}

fn removed() -> DeviceError {
    DeviceError::new(ErrorKind::Disconnected, "the Moravian camera was removed")
}

fn flag(api: &dyn Api, camera: Handle, index: u32) -> bool {
    api.boolean(camera, index) == Some(true)
}

fn capabilities(api: &dyn Api, camera: Handle, name: &str) -> DeviceResult<CameraCaps> {
    let required = |index| {
        api.integer(camera, index)
            .ok_or_else(|| driver_error("cannot read the Moravian camera parameters"))
    };
    let width = u32::try_from(required(ffi::INT_CHIP_W)?).unwrap_or(0);
    let height = u32::try_from(required(ffi::INT_CHIP_D)?).unwrap_or(0);
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > MAX_PIXELS {
        return Err(driver_error(
            "Moravian camera reports an invalid sensor size",
        ));
    }
    let max_bin = required(ffi::INT_MAX_BINNING_X)?.min(required(ffi::INT_MAX_BINNING_Y)?);
    let max_bin = u8::try_from(max_bin.clamp(1, 16)).unwrap_or(1);
    // Significant bits of the largest pixel value; 16 when unknown.
    let bit_depth = api
        .integer(camera, ffi::INT_MAX_PIXEL_VALUE)
        .filter(|value| *value > 0)
        .and_then(|value| u8::try_from(value.unsigned_abs().bit_width()).ok())
        .filter(|bits| *bits <= 16)
        .unwrap_or(16);
    let sensor_type = if flag(api, camera, ffi::BOOL_RGB) {
        SensorType::Rggb
    } else if flag(api, camera, ffi::BOOL_CMY) || flag(api, camera, ffi::BOOL_CMYG) {
        SensorType::Cmyg
    } else {
        SensorType::Monochrome
    };
    let odd = |index| u8::from(sensor_type != SensorType::Monochrome && flag(api, camera, index));
    let positive = |index| api.integer(camera, index).filter(|value| *value > 0);
    let gain = if flag(api, camera, ffi::BOOL_GAIN) {
        positive(ffi::INT_MAX_GAIN).map_or_else(RangeCaps::default, |max| RangeCaps {
            can_set: true,
            min: 0,
            max,
            default: 0,
            presets: Vec::new(),
        })
    } else {
        RangeCaps::default()
    };
    let mut readout_modes = Vec::new();
    if flag(api, camera, ffi::BOOL_READ_MODES) {
        for index in 0..MAX_READ_MODES {
            let Some(mode) = api.read_mode(camera, index) else {
                break;
            };
            readout_modes.push(if mode.is_empty() {
                format!("Mode {index}")
            } else {
                mode
            });
        }
    }
    Ok(CameraCaps {
        width,
        height,
        // Nanometres.
        pixel_size_um: positive(ffi::INT_PIXEL_W).map_or(0.0, |nm| f64::from(nm) / 1000.0),
        bit_depth,
        sensor_type,
        bayer_offset: (odd(ffi::BOOL_DEBAYER_X_ODD), odd(ffi::BOOL_DEBAYER_Y_ODD)),
        max_bin,
        binning_modes: (1..=max_bin).collect(),
        has_shutter: flag(api, camera, ffi::BOOL_SHUTTER),
        can_set_temperature: flag(api, camera, ffi::BOOL_COOLER),
        has_dew_heater: flag(api, camera, ffi::BOOL_WINDOW_HEATING),
        gain,
        readout_modes,
        exposure_min_s: positive(ffi::INT_MIN_EXPOSURE).map_or(0.0, |us| f64::from(us) / 1e6),
        exposure_max_s: positive(ffi::INT_MAX_EXPOSURE)
            .map_or(3600.0, |ms| (f64::from(ms) / 1000.0).ceil()),
        can_subframe: flag(api, camera, ffi::BOOL_SUBFRAME),
        sensor_name: name.to_owned(),
        ..CameraCaps::default()
    })
}

impl CameraSession {
    fn new(
        api: &dyn Api,
        identity: String,
        handle: Handle,
        name: &str,
        host_timed: bool,
    ) -> DeviceResult<Self> {
        let caps = capabilities(api, handle, name)?;
        // Make the camera match what the status reports.
        let gain = caps.gain.can_set.then(|| {
            api.set_gain(handle, 0);
            0
        });
        if !caps.readout_modes.is_empty() {
            api.set_read_mode(handle, 0)?;
        }
        Ok(Self {
            identity,
            handle,
            host_timed,
            caps,
            bin: 1,
            gain,
            readout: 0,
            cooler_on: false,
            target_c: None,
            heater_on: false,
            pending: None,
        })
    }

    fn alive(&self, api: &dyn Api) -> DeviceResult<()> {
        if flag(api, self.handle, ffi::BOOL_CONNECTED) {
            Ok(())
        } else {
            Err(removed())
        }
    }

    fn idle(&self) -> DeviceResult<()> {
        if self.pending.is_some() {
            return Err(DeviceError::busy("a Moravian exposure is pending"));
        }
        Ok(())
    }

    fn area(&self, request: Option<SubFrame>) -> DeviceResult<Area> {
        let bin = u32::from(self.bin);
        let (width, height) = (self.caps.width / bin, self.caps.height / bin);
        let full = SubFrame {
            x: 0,
            y: 0,
            width,
            height,
        };
        let roi = request.unwrap_or(full);
        if roi != full && !self.caps.can_subframe {
            return Err(DeviceError::not_supported("Moravian sub-frame"));
        }
        let inside = |start: u32, size: u32, all: u32| {
            size > 0 && start.checked_add(size).is_some_and(|end| end <= all)
        };
        if !inside(roi.x, roi.width, width) || !inside(roi.y, roi.height, height) {
            return Err(DeviceError::invalid(
                "Moravian sub-frame outside the binned sensor",
            ));
        }
        let number = |value: u32| {
            i32::try_from(value).map_err(|_| DeviceError::invalid("Moravian sub-frame too large"))
        };
        Ok(Area {
            x: number(roi.x)?,
            y: number(roi.y)?,
            width: number(roi.width)?,
            height: number(roi.height)?,
        })
    }

    fn start(
        &mut self,
        api: &dyn Api,
        timing: Timing,
        request: ExposureRequest,
        stamp: jiff::Timestamp,
    ) -> DeviceResult<()> {
        self.alive(api)?;
        self.idle()?;
        let request = request.at_least(self.caps.exposure_min_s);
        let seconds = request.duration.as_secs_f64();
        if !(self.caps.exposure_min_s..=self.caps.exposure_max_s).contains(&seconds) {
            return Err(DeviceError::invalid(
                "Moravian exposure duration is outside the camera limits",
            ));
        }
        let area = self.area(request.subframe)?;
        api.set_binning(self.handle, u32::from(self.bin))?;
        let shutter = self.caps.has_shutter && request.light;
        if self.host_timed {
            api.begin_exposure(self.handle, shutter)?;
        } else {
            api.start_exposure(self.handle, seconds, shutter, area)?;
        }
        self.pending = Some(Exposure {
            area,
            bin: self.bin,
            shutter,
            started: Instant::now(),
            stamp,
            duration: request.duration,
            ended: false,
        });
        if self.host_timed && request.duration <= timing.inline {
            std::thread::sleep(request.duration);
            self.finish(api)?;
        }
        Ok(())
    }

    /// Ends a host-timed exposure and keeps the image. A failure ends the exposure for good.
    fn finish(&mut self, api: &dyn Api) -> DeviceResult<()> {
        let Some(exposure) = self.pending.as_mut() else {
            return Ok(());
        };
        let elapsed = exposure.started.elapsed();
        if let Err(error) = api.end_exposure(self.handle, exposure.shutter, false) {
            self.pending = None;
            return Err(error);
        }
        exposure.duration = elapsed;
        exposure.ended = true;
        Ok(())
    }

    fn ready(&mut self, api: &dyn Api, timing: Timing) -> DeviceResult<bool> {
        let Some(exposure) = &self.pending else {
            return Err(driver_error("no Moravian exposure is running"));
        };
        if exposure.ended {
            return Ok(true);
        }
        let elapsed = exposure.started.elapsed();
        if !flag(api, self.handle, ffi::BOOL_CONNECTED) {
            let _ = self.abort(api);
            return Err(removed());
        }
        if self.host_timed {
            if elapsed < exposure.duration {
                return Ok(false);
            }
            self.finish(api)?;
            return Ok(true);
        }
        if api.image_ready(self.handle) == Some(true) {
            return Ok(true);
        }
        if elapsed.saturating_sub(exposure.duration) < timing.image {
            return Ok(false);
        }
        let _ = self.abort(api);
        Err(DeviceError::new(
            ErrorKind::Timeout,
            "the Moravian image did not arrive in time",
        ))
    }

    fn download(&mut self, api: &dyn Api, pool: &FramePool) -> DeviceResult<RawFrame> {
        self.alive(api)?;
        let ready = match &self.pending {
            None => return Err(driver_error("no Moravian exposure is running")),
            Some(exposure) if self.host_timed => exposure.ended,
            Some(_) => api.image_ready(self.handle) == Some(true),
        };
        if !ready {
            return Err(DeviceError::busy("the Moravian frame is not ready"));
        }
        let exposure = self
            .pending
            .take()
            .ok_or_else(|| driver_error("no Moravian exposure is running"))?;
        let area = exposure.area;
        let (width, height) = (area.width.unsigned_abs(), area.height.unsigned_abs());
        let mut pixels = pool.acquire(width as usize * height as usize);
        if self.host_timed {
            api.get_image(self.handle, area, pixels.as_mut_slice())?;
        } else {
            api.read_image(self.handle, pixels.as_mut_slice())?;
        }
        let binned = exposure.bin > 1;
        let offset = |base: u8, start: i32| {
            if binned {
                0
            } else {
                base ^ u8::from(start % 2 != 0)
            }
        };
        Ok(RawFrame {
            width,
            height,
            bit_depth: self.caps.bit_depth,
            pixels: pixels.freeze(),
            sensor_type: if binned {
                SensorType::Monochrome
            } else {
                self.caps.sensor_type
            },
            bayer_offset: (
                offset(self.caps.bayer_offset.0, area.x),
                offset(self.caps.bayer_offset.1, area.y),
            ),
            exposure_start: exposure.stamp,
            exposure_duration: exposure.duration,
        })
    }

    /// Discards a pending exposure; does nothing without one.
    fn abort(&mut self, api: &dyn Api) -> DeviceResult<()> {
        let Some(exposure) = self.pending.take() else {
            return Ok(());
        };
        if !self.host_timed {
            api.abort_exposure(self.handle)
        } else if exposure.ended {
            Ok(())
        } else {
            api.end_exposure(self.handle, exposure.shutter, true)
        }
    }

    fn temperature(&self, api: &dyn Api) -> Option<f64> {
        api.value(self.handle, ffi::VALUE_CHIP_TEMPERATURE)
            .map(f64::from)
    }

    fn status(&mut self, api: &dyn Api) -> DeviceResult<CameraStatus> {
        self.alive(api)?;
        let temperature_c = self.temperature(api);
        let cooler_power_pct = self
            .caps
            .can_set_temperature
            .then(|| api.value(self.handle, ffi::VALUE_POWER))
            .flatten()
            .map(|share| (f64::from(share) * 100.0).clamp(0.0, 100.0));
        Ok(CameraStatus {
            temperature_c,
            cooler_on: self.cooler_on,
            cooler_power_pct,
            target_temperature_c: self.target_c,
            at_target_temperature: self.cooler_on
                && temperature_c
                    .zip(self.target_c)
                    .is_some_and(|(now, set)| (now - set).abs() <= 0.5),
            gain: self.gain,
            binning: self.bin,
            readout_mode: (!self.caps.readout_modes.is_empty()).then_some(self.readout),
            dew_heater_on: self.heater_on,
            ..CameraStatus::default()
        })
    }

    fn can_cool(&self, api: &dyn Api) -> DeviceResult<()> {
        if !self.caps.can_set_temperature {
            return Err(DeviceError::not_supported("Moravian cooling"));
        }
        self.alive(api)
    }

    fn set_cooler(&mut self, api: &dyn Api, on: bool) -> DeviceResult<()> {
        self.can_cool(api)?;
        if on {
            let target = self
                .target_c
                .or_else(|| self.temperature(api))
                .ok_or_else(|| DeviceError::not_supported("Moravian temperature readback"))?;
            api.set_temperature(self.handle, single(target));
            self.target_c = Some(target);
        } else {
            api.set_temperature(self.handle, COOLER_OFF_C);
        }
        self.cooler_on = on;
        Ok(())
    }

    fn set_target(&mut self, api: &dyn Api, celsius: f64) -> DeviceResult<()> {
        self.can_cool(api)?;
        if !(-100.0..=50.0).contains(&celsius) {
            return Err(DeviceError::invalid("temperature outside -100..50 °C"));
        }
        self.target_c = Some(celsius);
        if self.cooler_on {
            api.set_temperature(self.handle, single(celsius));
        }
        Ok(())
    }
}

/// The library takes single precision.
#[allow(clippy::cast_possible_truncation)]
fn single(celsius: f64) -> f32 {
    celsius as f32
}

impl Hub {
    fn connect_camera(&mut self, token: u64, identity: &str) -> DeviceResult<()> {
        if self.sessions.contains_key(&token) {
            return Ok(());
        }
        if self.sessions.values().any(|s| s.identity == identity) {
            return Err(DeviceError::busy("this Moravian camera is already open"));
        }
        let (handle, found) = self.acquire(identity)?;
        let host_timed = self.variant.host_timed();
        match CameraSession::new(
            self.api()?,
            identity.to_owned(),
            handle,
            &found.name,
            host_timed,
        ) {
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

    /// Ends the camera session. The cooler is left as it is: warming up is the app's ramp.
    pub(crate) fn close_camera(&mut self, token: u64) {
        let Some(mut session) = self.sessions.remove(&token) else {
            return;
        };
        if let Some(api) = self.api.as_deref()
            && let Err(error) = session.abort(api)
        {
            tracing::debug!(%error, "Moravian abort on close failed");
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

/// Driver of one Moravian camera.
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
            s.idle()?;
            if !s.caps.binning_modes.contains(&bin) {
                return Err(DeviceError::invalid("unsupported Moravian binning"));
            }
            s.bin = bin;
            Ok(())
        })
        .await
    }

    async fn set_gain(&mut self, gain: i32) -> DeviceResult<()> {
        self.with(move |api, s, _| {
            if !s.caps.gain.can_set {
                return Err(DeviceError::not_supported("Moravian gain"));
            }
            let value = u32::try_from(gain)
                .ok()
                .filter(|_| gain <= s.caps.gain.max)
                .ok_or_else(|| DeviceError::invalid("Moravian gain outside the camera limits"))?;
            s.idle()?;
            s.alive(api)?;
            api.set_gain(s.handle, value);
            s.gain = Some(gain);
            Ok(())
        })
        .await
    }

    async fn set_readout_mode(&mut self, mode: u32) -> DeviceResult<()> {
        self.with(move |api, s, _| {
            let number = i32::try_from(mode)
                .ok()
                .filter(|_| (mode as usize) < s.caps.readout_modes.len())
                .ok_or_else(|| DeviceError::not_supported("Moravian readout mode"))?;
            s.idle()?;
            api.set_read_mode(s.handle, number)?;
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
            api.set_window_heating(s.handle, on)?;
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
}
