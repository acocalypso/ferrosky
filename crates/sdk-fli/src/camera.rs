// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016-2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/Equipment/MyCamera/FLICamera.cs

//! FLI camera driver.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use ferrosky_core::clock::Clock;
use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_core::frame::{FramePool, RawFrame, SensorType};
use ferrosky_equipment::{
    CameraCaps, CameraDriver, CameraStatus, DeviceThread, ExposureRequest, SubFrame,
};

use crate::ffi::{Api, Area, Handle, STATUS_DATA_READY, STATUS_MASK, STATUS_UNKNOWN};
use crate::hub::{Hub, Session, Timing, release_on_drop};

/// Cameras have no cooler switch; this set point stops the cooling, as in the source.
const OFF_C: f64 = 40.0;
/// Set point of a cooler that was never told one.
const DEFAULT_TARGET_C: f64 = 20.0;
const MAX_BIN: u8 = 16;
const MAX_SIDE: i64 = 32_768;
const MAX_PIXELS: i64 = 256 * 1024 * 1024;
const MAX_MODES: i32 = 64;
/// Rows between two looks at the abort flag.
const ABORT_ROWS: usize = 64;

struct Exposure {
    width: u32,
    height: u32,
    started: Instant,
    stamp: jiff::Timestamp,
    duration: Duration,
}

/// State of one connected camera.
pub(crate) struct CameraSession {
    caps: CameraCaps,
    visible: Area,
    bin: u8,
    mode: u32,
    cooler_on: bool,
    target_c: f64,
    pending: Option<Exposure>,
}

fn driver_error(message: &str) -> DeviceError {
    DeviceError::new(ErrorKind::Driver, message)
}

/// Completion as in the source: idle (or unable to tell) with no time left, or data ready.
fn complete(api: &dyn Api, device: Handle) -> DeviceResult<bool> {
    let status = api.device_status(device)?;
    let left = api.time_left_ms(device)?;
    let unknown = status == STATUS_UNKNOWN;
    let idle = unknown || status & STATUS_MASK == 0;
    let data_ready = !unknown && status & STATUS_DATA_READY != 0;
    Ok((idle && left == 0) || data_ready)
}

impl CameraSession {
    fn new(api: &dyn Api, device: Handle, model: &str) -> DeviceResult<Self> {
        let visible = api.visible_area(device)?;
        let width = visible.lr_x - visible.ul_x;
        let height = visible.lr_y - visible.ul_y;
        if !(1..=MAX_SIDE).contains(&width)
            || !(1..=MAX_SIDE).contains(&height)
            || width * height > MAX_PIXELS
        {
            return Err(driver_error("FLI camera reports an invalid sensor size"));
        }
        let (pixel_x, _) = api.pixel_size(device)?;
        let modes: Vec<String> = (0..MAX_MODES)
            .map_while(|index| api.mode_name(device, index))
            .collect();
        // Flushes are up to the application; the source turns the firmware's own off.
        api.set_flushes(device, 0)?;
        Ok(Self {
            visible,
            bin: 1,
            mode: 0,
            cooler_on: false,
            target_c: DEFAULT_TARGET_C,
            pending: None,
            caps: CameraCaps {
                width: u32::try_from(width).unwrap_or(0),
                height: u32::try_from(height).unwrap_or(0),
                pixel_size_um: pixel_x * 1e6,
                bit_depth: 16,
                sensor_type: SensorType::Monochrome,
                max_bin: MAX_BIN,
                binning_modes: (1..=MAX_BIN).collect(),
                has_shutter: true,
                can_set_temperature: true,
                readout_modes: modes,
                exposure_min_s: 0.001,
                exposure_max_s: 10_000.0,
                can_subframe: true,
                sensor_name: model.to_owned(),
                ..CameraCaps::default()
            },
        })
    }

    /// Sends binning, area, frame type and time, then starts the exposure once.
    fn expose(
        &self,
        api: &dyn Api,
        device: Handle,
        roi: SubFrame,
        bin: u8,
        milliseconds: i64,
        dark: bool,
    ) -> DeviceResult<()> {
        api.set_dark(device, dark)?;
        api.set_exposure_ms(device, milliseconds)?;
        api.set_bin(device, bin.into())?;
        // The corner is the unbinned origin plus the binned size.
        let ul_x = self.visible.ul_x + i64::from(roi.x) * i64::from(bin);
        let ul_y = self.visible.ul_y + i64::from(roi.y) * i64::from(bin);
        api.set_image_area(
            device,
            Area {
                ul_x,
                ul_y,
                lr_x: ul_x + i64::from(roi.width),
                lr_y: ul_y + i64::from(roi.height),
            },
        )?;
        if let Err(error) = api.disable_tdi(device) {
            tracing::debug!(%error, "FLI TDI not disabled");
        }
        api.expose(device)
    }

    fn start(
        &mut self,
        api: &dyn Api,
        device: Handle,
        request: ExposureRequest,
        stamp: jiff::Timestamp,
    ) -> DeviceResult<()> {
        if self.pending.is_some() {
            return Err(DeviceError::busy("an FLI exposure is pending"));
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
            return Err(DeviceError::invalid("FLI ROI outside the binned sensor"));
        }
        let request = request.at_least(self.caps.exposure_min_s);
        let milliseconds = i64::try_from((request.duration.as_micros() + 500) / 1000)
            .map_err(|_| DeviceError::invalid("FLI exposure too long"))?;
        self.expose(api, device, roi, self.bin, milliseconds, !request.light)?;
        self.pending = Some(Exposure {
            width: roi.width,
            height: roi.height,
            started: Instant::now(),
            stamp,
            duration: request.duration,
        });
        Ok(())
    }

    fn ready(&mut self, api: &dyn Api, device: Handle, timing: Timing) -> DeviceResult<bool> {
        let Some(exposure) = &self.pending else {
            return Err(driver_error("no FLI exposure is running"));
        };
        let failure = match complete(api, device) {
            Ok(true) => return Ok(true),
            Ok(false) if exposure.started.elapsed() < exposure.duration + timing.image => {
                return Ok(false);
            }
            Ok(false) => {
                DeviceError::new(ErrorKind::Timeout, "the FLI image did not arrive in time")
            }
            Err(error) => error,
        };
        let _ = self.abort(api, device);
        Err(failure)
    }

    fn download(
        &mut self,
        api: &dyn Api,
        device: Handle,
        pool: &FramePool,
        abort: &AtomicBool,
    ) -> DeviceResult<RawFrame> {
        if !complete(api, device)? {
            return Err(DeviceError::busy("the FLI frame is not ready"));
        }
        let exposure = self
            .pending
            .take()
            .ok_or_else(|| driver_error("no FLI exposure is running"))?;
        let width = exposure.width as usize;
        let mut pixels = pool.acquire(width * exposure.height as usize);
        let read = pixels
            .as_mut_slice()
            .chunks_exact_mut(width)
            .enumerate()
            .try_for_each(|(index, row)| {
                if index % ABORT_ROWS == 0 && abort.load(Ordering::Acquire) {
                    return Err(DeviceError::cancelled());
                }
                api.grab_row(device, row)
            });
        if let Err(error) = read {
            // Discard the rest of the frame so the camera is ready for the next exposure.
            if let Err(cancel) = api.cancel(device) {
                tracing::warn!(%cancel, "FLI exposure not cancelled");
            }
            return Err(error);
        }
        Ok(RawFrame {
            width: exposure.width,
            height: exposure.height,
            bit_depth: self.caps.bit_depth,
            pixels: pixels.freeze(),
            sensor_type: self.caps.sensor_type,
            bayer_offset: (0, 0),
            exposure_start: exposure.stamp,
            exposure_duration: exposure.duration,
        })
    }

    /// Cancels a pending exposure; does nothing without one.
    fn abort(&mut self, api: &dyn Api, device: Handle) -> DeviceResult<()> {
        if self.pending.take().is_none() {
            return Ok(());
        }
        api.cancel(device)
    }

    /// A change of the readout mode is followed by a zero-length dark frame that is read and
    /// thrown away, as in the source.
    fn set_mode(
        &mut self,
        api: &dyn Api,
        device: Handle,
        mode: u32,
        timing: Timing,
    ) -> DeviceResult<()> {
        if self.pending.is_some() {
            return Err(DeviceError::busy("an FLI exposure is pending"));
        }
        if mode as usize >= self.caps.readout_modes.len() {
            return Err(DeviceError::not_supported("FLI readout mode"));
        }
        if mode == self.mode {
            return Ok(());
        }
        let index = i32::try_from(mode).map_err(|_| DeviceError::invalid("readout mode"))?;
        api.set_mode(device, index)?;
        self.mode = mode;
        let roi = SubFrame {
            x: 0,
            y: 0,
            width: self.caps.width,
            height: self.caps.height,
        };
        self.expose(api, device, roi, 1, 0, true)?;
        let started = Instant::now();
        while !complete(api, device)? {
            if started.elapsed() >= timing.image {
                api.cancel(device)?;
                return Err(DeviceError::new(
                    ErrorKind::Timeout,
                    "the FLI flush frame did not finish",
                ));
            }
            std::thread::sleep(timing.poll);
        }
        let mut row = vec![0; roi.width as usize];
        for _ in 0..roi.height {
            if let Err(error) = api.grab_row(device, &mut row) {
                let _ = api.cancel(device);
                return Err(error);
            }
        }
        Ok(())
    }

    fn status(&self, api: &dyn Api, device: Handle) -> DeviceResult<CameraStatus> {
        // A removed camera must show; other failures only hide the reading.
        let optional = |reading: DeviceResult<f64>| match reading {
            Ok(value) => Ok(Some(value)),
            Err(error) if error.kind == ErrorKind::Disconnected => Err(error),
            Err(_) => Ok(None),
        };
        let temperature_c = optional(api.temperature(device))?;
        Ok(CameraStatus {
            temperature_c,
            cooler_on: self.cooler_on,
            cooler_power_pct: optional(api.cooler_power(device))?,
            target_temperature_c: Some(self.target_c),
            at_target_temperature: self.cooler_on
                && temperature_c.is_some_and(|now| (now - self.target_c).abs() <= 0.5),
            binning: self.bin,
            readout_mode: (!self.caps.readout_modes.is_empty()).then_some(self.mode),
            ..CameraStatus::default()
        })
    }

    fn set_cooler(&mut self, api: &dyn Api, device: Handle, on: bool) -> DeviceResult<()> {
        api.set_temperature(device, if on { self.target_c } else { OFF_C })?;
        self.cooler_on = on;
        Ok(())
    }

    fn set_target(&mut self, api: &dyn Api, device: Handle, celsius: f64) -> DeviceResult<()> {
        if !(-100.0..=OFF_C).contains(&celsius) {
            return Err(DeviceError::invalid("temperature outside -100..40 °C"));
        }
        if self.cooler_on {
            api.set_temperature(device, celsius)?;
        }
        self.target_c = celsius;
        Ok(())
    }
}

/// What is done with a camera before it is closed, as in the source.
pub(crate) fn shut_down(api: &dyn Api, device: Handle, session: &mut CameraSession) {
    let log = |result: DeviceResult<()>| {
        if let Err(error) = result {
            tracing::debug!(%error, "FLI shutdown step failed");
        }
    };
    log(session.abort(api, device));
    log(api.close_shutter(device));
    if session.cooler_on {
        log(session.set_cooler(api, device, false));
    }
}

/// Driver of one FLI camera.
pub(crate) struct Camera {
    pub(crate) thread: Arc<DeviceThread<Hub<CameraSession>>>,
    pub(crate) token: u64,
    pub(crate) identity: String,
    pub(crate) clock: Arc<dyn Clock>,
    /// Set before an abort is queued, so a running readout stops.
    pub(crate) abort: Arc<AtomicBool>,
}

impl Camera {
    async fn with<R: Send + 'static>(
        &self,
        f: impl FnOnce(&dyn Api, Handle, &mut CameraSession, Timing) -> DeviceResult<R> + Send + 'static,
    ) -> DeviceResult<R> {
        let token = self.token;
        self.thread
            .call(move |hub| {
                let (api, session, timing) = hub.session(token)?;
                f(api, session.device, &mut session.state, timing)
            })
            .await
    }
}

impl Drop for Camera {
    fn drop(&mut self) {
        self.abort.store(true, Ordering::Release);
        release_on_drop(&self.thread, self.token, shut_down);
    }
}

impl CameraDriver for Camera {
    async fn connect(&mut self) -> DeviceResult<()> {
        let (token, identity) = (self.token, self.identity.clone());
        self.thread
            .call(move |hub| {
                if hub.sessions.contains_key(&token) {
                    return Ok(());
                }
                let (found, device) = hub.open(&identity)?;
                let api = hub.api()?;
                match CameraSession::new(api, device, &found.model) {
                    Ok(state) => {
                        hub.sessions.insert(
                            token,
                            Session {
                                found,
                                device,
                                state,
                            },
                        );
                        Ok(())
                    }
                    Err(error) => {
                        let _ = api.close(device);
                        Err(error)
                    }
                }
            })
            .await
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        let token = self.token;
        self.thread
            .call(move |hub| {
                hub.release(token, shut_down);
                Ok(())
            })
            .await
    }

    async fn capabilities(&mut self) -> DeviceResult<CameraCaps> {
        self.with(|_, _, s, _| Ok(s.caps.clone())).await
    }

    async fn status(&mut self) -> DeviceResult<CameraStatus> {
        self.with(|api, device, s, _| s.status(api, device)).await
    }

    async fn start_exposure(&mut self, request: &ExposureRequest) -> DeviceResult<()> {
        let request = *request;
        let clock = self.clock.clone();
        let abort = self.abort.clone();
        self.with(move |api, device, s, _| {
            abort.store(false, Ordering::Release);
            s.start(api, device, request, clock.now())
        })
        .await
    }

    async fn image_ready(&mut self) -> DeviceResult<bool> {
        self.with(|api, device, s, timing| s.ready(api, device, timing))
            .await
    }

    async fn download(&mut self, pool: &FramePool) -> DeviceResult<RawFrame> {
        let pool = pool.clone();
        let abort = self.abort.clone();
        self.with(move |api, device, s, _| s.download(api, device, &pool, &abort))
            .await
    }

    async fn abort_exposure(&mut self) -> DeviceResult<()> {
        self.abort.store(true, Ordering::Release);
        self.with(|api, device, s, _| s.abort(api, device)).await
    }

    async fn set_binning(&mut self, bin: u8) -> DeviceResult<()> {
        self.with(move |_, _, s, _| {
            if s.pending.is_some() {
                return Err(DeviceError::busy("an FLI exposure is pending"));
            }
            if !s.caps.binning_modes.contains(&bin) {
                return Err(DeviceError::invalid("unsupported FLI binning"));
            }
            s.bin = bin;
            Ok(())
        })
        .await
    }

    async fn set_readout_mode(&mut self, mode: u32) -> DeviceResult<()> {
        self.with(move |api, device, s, timing| s.set_mode(api, device, mode, timing))
            .await
    }

    async fn set_cooler(&mut self, on: bool) -> DeviceResult<()> {
        self.with(move |api, device, s, _| s.set_cooler(api, device, on))
            .await
    }

    async fn set_target_temperature(&mut self, celsius: f64) -> DeviceResult<()> {
        self.with(move |api, device, s, _| s.set_target(api, device, celsius))
            .await
    }
}
