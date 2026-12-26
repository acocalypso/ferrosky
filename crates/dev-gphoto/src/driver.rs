// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025 Nico Trost <nico.trost57@gmail.com> and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyCamera/GPCamera.cs

//! The camera driver: an async front and a worker that owns the camera on its device thread.

use std::collections::HashMap;
use std::future::ready;
use std::io;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ferrosky_core::clock::Clock;
use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_core::frame::{FramePool, RawFrame, SensorType};
use ferrosky_equipment::{
    CameraCaps, CameraDriver, CameraStatus, DeviceProperty, DeviceThread, ExposureRequest,
    PropertyType, RangeCaps,
};
use ferrosky_raw::DecodedRaw;
use futures::FutureExt as _;
use parking_lot::Mutex;
use tokio::sync::oneshot;

use crate::control::{Cancelled, Captured, Control};
use crate::io::Backend;
use crate::provider::{self, Identity};
use crate::session::{Plan, Readings, Session, Timing};
use crate::specs;

/// Bit depth of the RAW files before the first one was read.
const USUAL_BIT_DEPTH: u8 = 14;
const ISO_INTERVAL: Duration = Duration::from_secs(5);
const BATTERY_INTERVAL: Duration = Duration::from_mins(1);
/// Failed readings in a row after which the camera counts as unplugged.
const LOST_AFTER: u32 = 3;

/// Decodes the bytes of a RAW file.
pub(crate) type Decode =
    Arc<dyn Fn(&[u8], &FramePool) -> io::Result<DecodedRaw> + Send + Sync + 'static>;
/// Loads the RAW decoder when a camera connects.
pub(crate) type LoadDecoder = Arc<dyn Fn() -> io::Result<Decode> + Send + Sync + 'static>;

/// What the RAW files of a model showed, for the next connection.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Sensor {
    width: u32,
    height: u32,
    bit_depth: u8,
    layout: SensorType,
}

/// Everything a driver needs from its provider.
#[derive(Clone)]
pub(crate) struct Env {
    pub(crate) backend: Arc<dyn Backend>,
    pub(crate) load_decoder: LoadDecoder,
    pub(crate) sensors: Arc<Mutex<HashMap<String, Sensor>>>,
    pub(crate) timing: Timing,
}

/// Values shown while the device thread is busy with an exposure.
#[derive(Clone, Debug, Default)]
struct Shown {
    readings: Readings,
    format: String,
    serial: Option<String>,
    black_level: Option<u32>,
}

struct Worker {
    env: Env,
    identity: Identity,
    clock: Arc<dyn Clock>,
    shown: Arc<Mutex<Shown>>,
    open: Option<Open>,
}

struct Open {
    session: Session,
    decode: Decode,
    iso_at: Instant,
    battery_at: Instant,
    failures: u32,
}

impl Worker {
    fn open(&mut self) -> DeviceResult<&mut Open> {
        self.open.as_mut().ok_or_else(DeviceError::not_connected)
    }

    fn connect(&mut self) -> DeviceResult<()> {
        self.open = None;
        let decode = (self.env.load_decoder)().map_err(|error| {
            DeviceError::new(
                ErrorKind::NotSupported,
                format!("the images of this camera need LibRaw to read RAW files: {error}"),
            )
            .with_reason("camera-raw-decoder-missing")
        })?;
        let cameras = self.env.backend.autodetect()?;
        let port = provider::find(&self.identity, &cameras).ok_or_else(|| {
            DeviceError::new(
                ErrorKind::NotFound,
                format!(
                    "{} was not found; check that it is switched on and connected by USB",
                    self.identity.model
                ),
            )
        })?;
        let io = self.env.backend.open(&port)?;
        let mut session = Session::new(io, &self.identity.model, self.env.timing)?;
        let mut shown = Shown {
            format: session.format().to_owned(),
            serial: session.serial().map(str::to_owned),
            ..Shown::default()
        };
        session
            .read(&mut shown.readings, true)
            .map_err(|error| error.during("read the camera"))?;
        *self.shown.lock() = shown;
        let now = Instant::now();
        self.open = Some(Open {
            session,
            decode,
            iso_at: now + ISO_INTERVAL,
            battery_at: now + BATTERY_INTERVAL,
            failures: 0,
        });
        Ok(())
    }

    fn capabilities(&mut self) -> DeviceResult<CameraCaps> {
        let model = self.identity.model.clone();
        let sensor = self.env.sensors.lock().get(&model).copied();
        let current = self.shown.lock().readings.iso;
        let session = &mut self.open()?.session;
        let size = sensor
            .map(|sensor| (sensor.width, sensor.height))
            .or_else(|| session.size());
        if size.is_none() {
            tracing::warn!(model, "sensor size unknown until the first image was read");
        }
        let (width, height) = size.unwrap_or_default();
        let (exposure_min_s, exposure_max_s) = session.exposure_range();
        let isos = session.iso_values();
        let gain = match (isos.first(), isos.last()) {
            (Some(&min), Some(&max)) => RangeCaps {
                can_set: true,
                min,
                max,
                default: current.unwrap_or(min),
                presets: isos.iter().map(ToString::to_string).collect(),
            },
            _ => RangeCaps::default(),
        };
        Ok(CameraCaps {
            width,
            height,
            pixel_size_um: specs::lookup(&model).map_or(0.0, |specs| specs.pixel_size_um),
            bit_depth: sensor.map_or(USUAL_BIT_DEPTH, |sensor| sensor.bit_depth),
            sensor_type: sensor.map_or(SensorType::Rggb, |sensor| sensor.layout),
            has_shutter: true,
            gain,
            exposure_min_s,
            exposure_max_s,
            ..CameraCaps::default()
        })
    }

    /// Read what is due from the idle camera.
    fn refresh(&mut self) -> DeviceResult<()> {
        let shown = self.shown.clone();
        let open = self.open()?;
        let now = Instant::now();
        if now < open.iso_at {
            return Ok(());
        }
        let all = now >= open.battery_at;
        let mut readings = shown.lock().readings;
        if let Err(error) = open.session.read(&mut readings, all) {
            open.failures += 1;
            if open.failures >= LOST_AFTER {
                return Err(DeviceError::new(
                    ErrorKind::Disconnected,
                    format!("the camera does not answer any more: {error}"),
                )
                .with_reason("camera-disconnected"));
            }
            tracing::warn!(%error, "cannot read the camera");
            open.iso_at = Instant::now() + Duration::from_secs(1);
            return Ok(());
        }
        open.failures = 0;
        open.iso_at = Instant::now() + ISO_INTERVAL;
        if all {
            open.battery_at = Instant::now() + BATTERY_INTERVAL;
        }
        shown.lock().readings = readings;
        Ok(())
    }

    /// Take one picture. `started` is answered as soon as the exposure runs.
    fn expose(
        &mut self,
        duration: Duration,
        control: &Control,
        started: oneshot::Sender<DeviceResult<()>>,
    ) {
        let clock = self.clock.clone();
        let begun = self.open().and_then(|open| {
            let session = &mut open.session;
            session.drain_events();
            let plan = session.prepare(duration)?;
            if matches!(plan, Plan::Bulb(_)) {
                session.open_shutter()?;
            }
            Ok((session, plan))
        });
        let opened = Instant::now();
        let start = clock.now();
        let (session, plan) = match begun {
            Ok(begun) => begun,
            Err(error) => {
                control.end();
                let _ = started.send(Err(error));
                return;
            }
        };
        let (file, duration) = match plan {
            Plan::Timed(selected) => {
                let _ = started.send(Ok(()));
                (session.capture(selected, control), selected)
            }
            Plan::Bulb(duration) => {
                control.shutter_opened();
                let _ = started.send(Ok(()));
                control.hold_until(opened + duration);
                let closed = session.close_shutter();
                control.shutter_closed(closed.as_ref().err().map(|e| e.message.as_str()));
                let file = closed.and_then(|()| session.wait_for_image(duration, control));
                (file, duration)
            }
        };
        let extras = session.take_companions();
        let result = match file {
            Ok(file) => Ok(Captured {
                file,
                extras,
                started: start,
                duration,
            }),
            Err(error) => {
                session.delete(extras);
                if control.is_cancelled() {
                    tracing::warn!(%error, "cannot delete the image of the aborted exposure");
                }
                Err(error)
            }
        };
        if let Some(unwanted) = control.finish(result) {
            session.delete(unwanted.files());
        }
    }

    fn fetch(&mut self, captured: Captured, pool: &FramePool) -> DeviceResult<RawFrame> {
        let open = self.open()?;
        let decode = open.decode.clone();
        let mut decoded = None;
        open.session.read_file(&captured.file, &mut |bytes| {
            decoded = Some(decode(bytes, pool));
        })?;
        let decoded = decoded
            .unwrap_or_else(|| Err(io::Error::other("the file is empty")))
            .map_err(|error| {
                DeviceError::new(
                    ErrorKind::Driver,
                    format!(
                        "cannot read the RAW file {}, which stays on the camera: {error}",
                        captured.file
                    ),
                )
            })?;
        let (exposure_start, exposure_duration) = (captured.started, captured.duration);
        open.session.delete(captured.files());
        self.shown.lock().black_level = decoded.black_level;
        self.env.sensors.lock().insert(
            self.identity.model.clone(),
            Sensor {
                width: decoded.frame.width,
                height: decoded.frame.height,
                bit_depth: decoded.frame.bit_depth,
                layout: decoded.frame.sensor_type,
            },
        );
        Ok(RawFrame {
            exposure_start,
            exposure_duration,
            ..decoded.frame
        })
    }
}

/// A DSLR or mirrorless camera.
pub(crate) struct Driver {
    worker: DeviceThread<Worker>,
    shown: Arc<Mutex<Shown>>,
    exposure: Option<Arc<Control>>,
    exposure_min_s: f64,
}

impl Driver {
    pub(crate) fn new(env: Env, identity: Identity, clock: Arc<dyn Clock>) -> DeviceResult<Self> {
        let shown = Arc::<Mutex<Shown>>::default();
        let worker_shown = shown.clone();
        let worker = DeviceThread::spawn("gphoto2", move || {
            Ok(Worker {
                env,
                identity,
                clock,
                shown: worker_shown,
                open: None,
            })
        })?;
        Ok(Self {
            worker,
            shown,
            exposure: None,
            exposure_min_s: 0.0,
        })
    }

    /// Queue a job without waiting for it.
    fn post(&self, job: impl FnOnce(&mut Worker) + Send + 'static) {
        // The first poll hands the job to the thread; only its answer is dropped.
        let _ = self
            .worker
            .call(move |worker| {
                job(worker);
                Ok(())
            })
            .now_or_never();
    }

    fn discard(&self, captured: Captured) {
        self.post(move |worker| {
            if let Some(open) = &mut worker.open {
                open.session.delete(captured.files());
            }
        });
    }

    fn is_exposing(&self) -> bool {
        self.exposure
            .as_ref()
            .is_some_and(|control| control.is_busy())
    }
}

impl Drop for Driver {
    fn drop(&mut self) {
        // The thread then closes the shutter and the camera on its own.
        if let Some(control) = &self.exposure {
            control.close();
        }
    }
}

impl CameraDriver for Driver {
    async fn connect(&mut self) -> DeviceResult<()> {
        self.exposure = None;
        self.worker.call(Worker::connect).await
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        if let Some(control) = self.exposure.take()
            && let Cancelled::Discard(captured) = control.close()
        {
            self.discard(captured);
        }
        self.worker
            .call(|worker| {
                worker.open = None;
                Ok(())
            })
            .await
    }

    async fn capabilities(&mut self) -> DeviceResult<CameraCaps> {
        let caps = self.worker.call(Worker::capabilities).await?;
        self.exposure_min_s = caps.exposure_min_s;
        Ok(caps)
    }

    async fn status(&mut self) -> DeviceResult<CameraStatus> {
        // Reading settings can disturb an exposure, and the thread would not answer anyway.
        if !self.is_exposing() {
            self.worker.call(Worker::refresh).await?;
        }
        let readings = self.shown.lock().readings;
        Ok(CameraStatus {
            gain: readings.iso,
            battery_pct: readings.battery_pct,
            temperature_c: readings.temperature_c,
            binning: 1,
            ..CameraStatus::default()
        })
    }

    async fn start_exposure(&mut self, request: &ExposureRequest) -> DeviceResult<()> {
        if request.subframe.is_some() {
            return Err(DeviceError::not_supported("a sub-frame on this camera"));
        }
        self.abort_exposure().await?;
        let duration = request.at_least(self.exposure_min_s).duration;
        let control = Arc::new(Control::new());
        self.exposure = Some(control.clone());
        let (started, running) = oneshot::channel();
        self.post(move |worker| worker.expose(duration, &control, started));
        running.await.unwrap_or_else(|_| {
            Err(DeviceError::new(
                ErrorKind::Disconnected,
                "device thread stopped",
            ))
        })
    }

    fn image_ready(&mut self) -> impl Future<Output = DeviceResult<bool>> {
        ready(match &self.exposure {
            None => Ok(false),
            Some(control) => match control.take_error() {
                Some(error) => Err(error),
                None => Ok(control.is_ready()),
            },
        })
    }

    async fn download(&mut self, pool: &FramePool) -> DeviceResult<RawFrame> {
        let nothing = || DeviceError::busy("the camera has no completed image");
        let control = self.exposure.clone().ok_or_else(nothing)?;
        let captured = control.take_ready().ok_or_else(nothing)?;
        let pool = pool.clone();
        self.worker
            .call(move |worker| {
                let result = worker.fetch(captured, &pool);
                control.end();
                result
            })
            .await
    }

    async fn abort_exposure(&mut self) -> DeviceResult<()> {
        let Some(control) = &self.exposure else {
            return Ok(());
        };
        match control.cancel() {
            Cancelled::Noted => Ok(()),
            Cancelled::ShutterClosing(closed) => closed.await.unwrap_or(Ok(())),
            Cancelled::Discard(captured) => {
                self.discard(captured);
                Ok(())
            }
        }
    }

    async fn set_gain(&mut self, gain: i32) -> DeviceResult<()> {
        self.worker
            .call(move |worker| {
                let iso = worker.open()?.session.set_iso(gain)?;
                worker.shown.lock().readings.iso = iso;
                Ok(())
            })
            .await
    }

    fn properties(&mut self) -> impl Future<Output = DeviceResult<Vec<DeviceProperty>>> {
        let shown = self.shown.lock().clone();
        let mut properties = vec![read_only(
            "imageFormat",
            "Image format",
            PropertyType::String,
            shown.format.into(),
            None,
        )];
        if let Some(level) = shown.readings.battery_pct {
            properties.push(read_only(
                "batteryLevel",
                "Battery level",
                PropertyType::Number,
                level.into(),
                Some("%"),
            ));
        }
        if let Some(serial) = shown.serial {
            properties.push(read_only(
                "serialNumber",
                "Serial number",
                PropertyType::String,
                serial.into(),
                None,
            ));
        }
        if let Some(level) = shown.black_level {
            properties.push(read_only(
                "blackLevel",
                "Black level of the last image",
                PropertyType::Integer,
                level.into(),
                Some("ADU"),
            ));
        }
        ready(Ok(properties))
    }
}

fn read_only(
    name: &str,
    label: &str,
    ty: PropertyType,
    value: serde_json::Value,
    unit: Option<&str>,
) -> DeviceProperty {
    DeviceProperty {
        name: name.into(),
        label: label.into(),
        ty,
        value,
        writable: false,
        min: None,
        max: None,
        step: None,
        choices: None,
        unit: unit.map(Into::into),
    }
}
