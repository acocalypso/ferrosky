// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016-2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/Equipment/MyCamera/SBIGCamera.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/SDK/CameraSDKs/SBIGSDK/SbigSdk.cs

//! SBIG camera driver: the imaging sensor. Tracking sensors are not exposed.

#![allow(
    clippy::useless_conversion,
    reason = "The driver's `unsigned long` is 32 or 64 bits, depending on the platform."
)]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use ferrosky_core::clock::Clock;
use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_core::frame::{FramePool, RawFrame, SensorType};
use ferrosky_equipment::{
    CameraCaps, CameraDriver, CameraStatus, DeviceThread, ExposureRequest, SubFrame,
};

use crate::ffi::{
    Api, CCD_IMAGING, READOUT_MODES, REGULATION_FREEZE, REGULATION_OFF, REGULATION_ON,
    REGULATION_UNFREEZE, ReadoutInfo, ReadoutLineParams, SHUTTER_CLOSE, SHUTTER_OPEN,
    StartExposureParams, StartReadoutParams, text,
};
use crate::hub::{DeviceInfo, Hub, Timing, on_instance, release_on_drop};

/// The exposure time has 24 bits of hundredths of a second.
const MAX_HUNDREDTHS: u32 = (1 << 24) - 1;
const MAX_PIXELS: u64 = 256 * 1024 * 1024;

/// One on-chip binning mode.
#[derive(Clone, Copy)]
struct Mode {
    bin: u8,
    width: u16,
    height: u16,
}

struct Exposure {
    params: StartExposureParams,
    started: Instant,
    stamp: jiff::Timestamp,
    duration: Duration,
}

/// State of one connected camera.
pub(crate) struct CameraSession {
    identity: String,
    caps: CameraCaps,
    modes: Vec<Mode>,
    bin: u8,
    cooler_on: bool,
    target_c: Option<f64>,
    pending: Option<Exposure>,
}

fn driver_error(message: &str) -> DeviceError {
    DeviceError::new(ErrorKind::Driver, message)
}

/// Decodes the driver's binary coded decimals.
pub(crate) fn bcd(value: u64) -> u64 {
    (0..16)
        .rev()
        .fold(0, |sum, digit| sum * 10 + ((value >> (4 * digit)) & 0xF))
}

#[allow(
    clippy::cast_precision_loss,
    reason = "Pixel sizes and gains are small numbers."
)]
fn hundredths(value: u64) -> f64 {
    bcd(value) as f64 / 100.0
}

impl CameraSession {
    fn new(identity: String, info: &DeviceInfo) -> DeviceResult<Self> {
        let count = usize::from(info.ccd.readout_mode_count).min(READOUT_MODES);
        let table: &[ReadoutInfo] = &info.ccd.readout[..count];
        // Symmetric on-chip modes 1x1, 2x2 and 3x3, as in the source: mode number = bin - 1.
        let modes: Vec<Mode> = (0..3u8)
            .filter_map(|number| {
                table
                    .iter()
                    .find(|m| m.mode.to_le_bytes()[0] == number)
                    .map(|m| Mode {
                        bin: number + 1,
                        width: m.width,
                        height: m.height,
                    })
            })
            .collect();
        let full = table
            .iter()
            .find(|m| m.mode.to_le_bytes()[0] == 0)
            .ok_or_else(|| driver_error("SBIG camera reports no unbinned readout mode"))?;
        let (width, height) = (u32::from(full.width), u32::from(full.height));
        if width == 0 || height == 0 || u64::from(width) * u64::from(height) > MAX_PIXELS {
            return Err(driver_error("SBIG camera reports an invalid sensor size"));
        }
        let colour = u64::from(info.bits.ccd);
        let sensor_type = if colour & 1 == 0 {
            SensorType::Monochrome
        } else if colour & 2 == 0 {
            SensorType::Bggr
        } else {
            SensorType::Lrgb
        };
        let caps = CameraCaps {
            width,
            height,
            pixel_size_um: hundredths(u64::from(full.pixel_width)),
            bit_depth: info.bit_depth,
            sensor_type,
            max_bin: modes.last().map_or(1, |m| m.bin),
            binning_modes: modes.iter().map(|m| m.bin).collect(),
            has_shutter: u64::from(info.bits.camera) & 2 != 0,
            can_set_temperature: true,
            exposure_min_s: 0.01,
            exposure_max_s: f64::from(MAX_HUNDREDTHS) / 100.0,
            electrons_per_adu: hundredths(u64::from(full.gain)),
            can_subframe: true,
            sensor_name: text(&info.ccd.name),
            ..CameraCaps::default()
        };
        tracing::debug!(
            capabilities = info.capabilities.bits,
            "SBIG camera connected"
        );
        Ok(Self {
            identity,
            caps,
            modes,
            bin: 1,
            cooler_on: false,
            target_c: None,
            pending: None,
        })
    }

    fn idle(&self) -> DeviceResult<()> {
        if self.pending.is_some() {
            return Err(DeviceError::busy("an SBIG exposure is pending"));
        }
        Ok(())
    }

    fn params(&self, request: ExposureRequest) -> DeviceResult<(StartExposureParams, Duration)> {
        let request = request.at_least(self.caps.exposure_min_s);
        let seconds = request.duration.as_secs_f64();
        if !(self.caps.exposure_min_s..=self.caps.exposure_max_s).contains(&seconds) {
            return Err(DeviceError::invalid(
                "SBIG exposure duration is outside the camera limits",
            ));
        }
        let mode = self
            .modes
            .iter()
            .find(|m| m.bin == self.bin)
            .ok_or_else(|| driver_error("SBIG binning mode is missing"))?;
        let (width, height) = (u32::from(mode.width), u32::from(mode.height));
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
            return Err(DeviceError::invalid(
                "SBIG sub-frame outside the binned sensor",
            ));
        }
        let short = |value: u32| {
            u16::try_from(value).map_err(|_| DeviceError::invalid("SBIG sub-frame too large"))
        };
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "The range was checked above."
        )]
        let time = ((seconds * 100.0).round() as u32).clamp(1, MAX_HUNDREDTHS);
        let params = StartExposureParams {
            ccd: CCD_IMAGING,
            exposure_time: time.into(),
            abg_state: 0,
            open_shutter: if request.light {
                SHUTTER_OPEN
            } else {
                SHUTTER_CLOSE
            },
            readout_mode: u16::from(self.bin - 1),
            top: short(roi.y)?,
            left: short(roi.x)?,
            height: short(roi.height)?,
            width: short(roi.width)?,
        };
        Ok((params, Duration::from_millis(u64::from(time) * 10)))
    }

    fn start(
        &mut self,
        api: &dyn Api,
        request: ExposureRequest,
        stamp: jiff::Timestamp,
    ) -> DeviceResult<()> {
        self.idle()?;
        let (params, duration) = self.params(request)?;
        api.start_exposure(params)?;
        self.pending = Some(Exposure {
            params,
            started: Instant::now(),
            stamp,
            duration,
        });
        Ok(())
    }

    /// Whether the exposure command is still integrating.
    fn integrating(api: &dyn Api) -> DeviceResult<(bool, bool)> {
        // Two bits of the imaging sensor: 1 complete, 2 command active.
        let state = api.exposure_status()? & 3;
        let active = state & 2 != 0;
        Ok((active && state & 1 == 0, active))
    }

    fn ready(&mut self, api: &dyn Api, timing: Timing) -> DeviceResult<bool> {
        let Some(exposure) = &self.pending else {
            return Err(driver_error("no SBIG exposure is running"));
        };
        let elapsed = exposure.started.elapsed();
        let failure = match Self::integrating(api) {
            Ok((true, _)) => {
                if elapsed.saturating_sub(exposure.duration) < timing.image {
                    return Ok(false);
                }
                DeviceError::new(ErrorKind::Timeout, "the SBIG exposure did not finish")
            }
            Ok((false, true)) => return Ok(true),
            // Idle: done when the time is over, otherwise the exposure was lost.
            Ok((false, false)) if elapsed >= exposure.duration => return Ok(true),
            Ok((false, false)) => driver_error("the SBIG exposure stopped early"),
            Err(error) => error,
        };
        let _ = self.abort(api);
        Err(failure)
    }

    fn download(
        &mut self,
        api: &dyn Api,
        pool: &FramePool,
        cancel: &AtomicBool,
    ) -> DeviceResult<RawFrame> {
        if self.pending.is_none() {
            return Err(driver_error("no SBIG exposure is running"));
        }
        if Self::integrating(api)?.0 {
            return Err(DeviceError::busy("the SBIG frame is not ready"));
        }
        let exposure = self
            .pending
            .take()
            .ok_or_else(|| driver_error("no SBIG exposure is running"))?;
        api.end_exposure()?;
        let params = exposure.params;
        // The cooler is frozen during the readout to lower the noise, as in the source.
        let frozen = api.temperature().is_ok_and(|t| t.cooling_enabled != 0)
            && api.regulate(REGULATION_FREEZE, 0.0).is_ok();
        let pixels = read_frame(api, params, pool, cancel);
        if frozen && let Err(error) = api.regulate(REGULATION_UNFREEZE, 0.0) {
            tracing::warn!(%error, "cannot unfreeze the SBIG cooler");
        }
        let binned = self.bin > 1;
        let odd = |start: u16| u8::from(!binned && start % 2 == 1);
        Ok(RawFrame {
            width: params.width.into(),
            height: params.height.into(),
            bit_depth: self.caps.bit_depth,
            pixels: pixels?,
            sensor_type: if binned {
                SensorType::Monochrome
            } else {
                self.caps.sensor_type
            },
            bayer_offset: (odd(params.left), odd(params.top)),
            exposure_start: exposure.stamp,
            exposure_duration: exposure.duration,
        })
    }

    /// Ends a pending exposure and discards it; does nothing without one.
    fn abort(&mut self, api: &dyn Api) -> DeviceResult<()> {
        if self.pending.take().is_none() {
            return Ok(());
        }
        api.end_exposure()
    }

    fn status(&self, api: &dyn Api) -> DeviceResult<CameraStatus> {
        let status = api.temperature()?;
        let cooler_on = status.cooling_enabled != 0;
        let finite = |value: f64| value.is_finite().then_some(value);
        let temperature_c = finite(status.imaging_temperature);
        // The driver does not report the set point reliably; the one last sent counts.
        let target = self.target_c;
        Ok(CameraStatus {
            temperature_c,
            cooler_on,
            cooler_power_pct: finite(status.imaging_power).map(|p| p.clamp(0.0, 100.0)),
            target_temperature_c: target,
            at_target_temperature: cooler_on
                && temperature_c
                    .zip(target)
                    .is_some_and(|(now, set)| (now - set).abs() <= 0.5),
            binning: self.bin,
            ..CameraStatus::default()
        })
    }

    fn set_cooler(&mut self, api: &dyn Api, on: bool) -> DeviceResult<()> {
        if on {
            let target = match self.target_c {
                Some(target) => target,
                None => api.temperature()?.imaging_temperature,
            };
            api.regulate(REGULATION_ON, target)?;
            self.target_c = Some(target);
        } else {
            api.regulate(REGULATION_OFF, 0.0)?;
        }
        self.cooler_on = on;
        Ok(())
    }

    fn set_target(&mut self, api: &dyn Api, celsius: f64) -> DeviceResult<()> {
        if !(-100.0..=50.0).contains(&celsius) {
            return Err(DeviceError::invalid("temperature outside -100..50 °C"));
        }
        if self.cooler_on {
            api.regulate(REGULATION_ON, celsius)?;
        }
        self.target_c = Some(celsius);
        Ok(())
    }
}

/// Reads the frame line by line. The readout is always ended, also after a failure.
fn read_frame(
    api: &dyn Api,
    exposure: StartExposureParams,
    pool: &FramePool,
    cancel: &AtomicBool,
) -> DeviceResult<ferrosky_core::frame::Pixels> {
    let readout = StartReadoutParams {
        ccd: exposure.ccd,
        readout_mode: exposure.readout_mode,
        top: exposure.top,
        left: exposure.left,
        height: exposure.height,
        width: exposure.width,
    };
    let line = ReadoutLineParams {
        ccd: exposure.ccd,
        readout_mode: exposure.readout_mode,
        pixel_start: exposure.left,
        pixel_length: exposure.width,
    };
    let width = usize::from(exposure.width);
    let mut pixels = pool.acquire(width * usize::from(exposure.height));
    let result = api.start_readout(readout).and_then(|()| {
        pixels
            .as_mut_slice()
            .chunks_exact_mut(width)
            .try_for_each(|row| {
                if cancel.load(Ordering::Relaxed) {
                    return Err(DeviceError::cancelled());
                }
                api.readout_line(line, row)
            })
    });
    if let Err(error) = api.end_readout(readout) {
        tracing::warn!(%error, "cannot end the SBIG readout");
    }
    result.map(|()| pixels.freeze())
}

impl Hub {
    fn connect_camera(&mut self, token: u64, identity: &str) -> DeviceResult<()> {
        if self.sessions.contains_key(&token) {
            return Ok(());
        }
        if self.sessions.values().any(|s| s.identity == identity) {
            return Err(DeviceError::busy("this SBIG camera is already open"));
        }
        let info = self.acquire(identity)?;
        let session = CameraSession::new(identity.to_owned(), &info).and_then(|mut session| {
            // Pick up a cooler that already runs.
            let (api, handle) = self.instance(identity)?;
            let status = on_instance(api, handle, || api.temperature())?;
            session.cooler_on = status.cooling_enabled != 0;
            session.target_c = session.cooler_on.then_some(status.ccd_setpoint);
            Ok(session)
        });
        match session {
            Ok(session) => {
                self.sessions.insert(token, session);
                Ok(())
            }
            Err(error) => {
                self.release_device(identity);
                Err(error)
            }
        }
    }

    /// Ends the camera session. As in the source, the cooler is switched off.
    pub(crate) fn close_camera(&mut self, token: u64) {
        let Some(mut session) = self.sessions.remove(&token) else {
            return;
        };
        if let Ok((api, handle)) = self.instance(&session.identity) {
            let closed = on_instance(api, handle, || {
                let aborted = session.abort(api);
                if session.cooler_on {
                    api.regulate(REGULATION_OFF, 0.0)?;
                }
                aborted
            });
            if let Err(error) = closed {
                tracing::warn!(%error, "SBIG camera not shut down cleanly");
            }
        }
        self.release_device(&session.identity);
    }

    fn with_camera<R>(
        &mut self,
        token: u64,
        f: impl FnOnce(&dyn Api, &mut CameraSession, Timing) -> DeviceResult<R>,
    ) -> DeviceResult<R> {
        let timing = self.timing;
        let mut session = self
            .sessions
            .remove(&token)
            .ok_or_else(DeviceError::not_connected)?;
        let result = self
            .instance(&session.identity)
            .and_then(|(api, handle)| on_instance(api, handle, || f(api, &mut session, timing)));
        self.sessions.insert(token, session);
        result
    }
}

/// Driver of one SBIG camera.
pub(crate) struct Camera {
    pub(crate) thread: Arc<DeviceThread<Hub>>,
    pub(crate) token: u64,
    pub(crate) identity: String,
    pub(crate) clock: Arc<dyn Clock>,
    /// Stops a running readout between two lines.
    pub(crate) cancel: Arc<AtomicBool>,
}

impl Camera {
    async fn with<R: Send + 'static>(
        &self,
        f: impl FnOnce(&dyn Api, &mut CameraSession, Timing) -> DeviceResult<R> + Send + 'static,
    ) -> DeviceResult<R> {
        let token = self.token;
        self.thread.call(move |hub| hub.with_camera(token, f)).await
    }
}

impl Drop for Camera {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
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
        let cancel = self.cancel.clone();
        self.with(move |api, s, _| {
            cancel.store(false, Ordering::Relaxed);
            s.start(api, request, clock.now())
        })
        .await
    }

    async fn image_ready(&mut self) -> DeviceResult<bool> {
        self.with(|api, s, timing| s.ready(api, timing)).await
    }

    async fn download(&mut self, pool: &FramePool) -> DeviceResult<RawFrame> {
        let pool = pool.clone();
        let cancel = self.cancel.clone();
        self.with(move |api, s, _| s.download(api, &pool, &cancel))
            .await
    }

    async fn abort_exposure(&mut self) -> DeviceResult<()> {
        // Set before queuing: a readout occupies the thread until it sees this.
        self.cancel.store(true, Ordering::Relaxed);
        let cancel = self.cancel.clone();
        self.with(move |api, s, _| {
            cancel.store(false, Ordering::Relaxed);
            s.abort(api)
        })
        .await
    }

    async fn set_binning(&mut self, bin: u8) -> DeviceResult<()> {
        self.with(move |_, s, _| {
            s.idle()?;
            if !s.caps.binning_modes.contains(&bin) {
                return Err(DeviceError::invalid("unsupported SBIG binning"));
            }
            s.bin = bin;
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
