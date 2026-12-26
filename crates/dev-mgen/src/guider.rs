// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016-2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/Equipment/MyGuider/MGENGuider.cs

//! [`MgenGuider`]: the MGEN behind the [`Guider`] trait.
//!
//! The MGEN guides by itself. This guider starts and stops it, waits for calibration and
//! dithering, and turns the frames it polls into guide steps and settle reports. It knows
//! nothing about the mount: the caller forces a calibration after a meridian flip or a large
//! change of declination and tells [`MgenGuider::start_guiding_at`] how far the mount moved (the
//! source compared the mount positions itself).

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Weak;
use std::time::Duration;

use ferrosky_core::CancellationToken;
use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_equipment::DeviceThread;
use ferrosky_guiding::rms::rms_of_steps;
use ferrosky_guiding::{
    AlertSeverity, CalibrationInfo, DitherSpec, GuideFrameSnapshot, GuideStepRecord, Guider,
    GuiderAlert, GuiderError, GuiderNote, GuiderNotification, GuiderSource, GuiderState,
    GuiderStatus, LockPosition, RmsMeta, SettleProgress, SettleReport, SettleSpec, StarInfo,
    StarLostInfo, StarSelection,
};
use futures::future::BoxFuture;
use jiff::Timestamp;
use parking_lot::Mutex;
use tokio::sync::{broadcast, watch};
use tokio::time::Instant;

use crate::device::{
    Calibration, CalibrationStatus, CalibrationVectors, Frame, FunctionState, GuideState, Imaging,
    Mgen, Model, NO_CALIBRATION, NO_STAR, Star, has_reason,
};
use crate::link::open_serial;
use crate::mg3lib::Mg3Lib;
use crate::mgen2::Mgen2;
use crate::mgen3::Mgen3;
use crate::remote::MgenRemote;

fn source(model: Model) -> GuiderSource {
    match model {
        Model::Mgen2 => GuiderSource::Mgen2,
        Model::Mgen3 => GuiderSource::Mgen3,
    }
}

/// Guide steps kept for [`Guider::steps_after`].
const HISTORY: usize = 4096;
/// Steps of the status RMS.
const RMS_STEPS: usize = 100;
/// Failed polls in a row after which the MGEN counts as gone.
const MAX_SILENT_POLLS: u32 = 3;
/// Stars the MGEN-2 may not exceed in size.
const MAX_STAR_PIXELS: u8 = 60;

/// How far the mount moved since the guide star was chosen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Moved {
    /// Distance, arcminutes; infinite when the star was chosen at an unknown place.
    pub arcmin: f64,
    /// A shorter distance keeps the guide star. The MGEN's own dithers are allowed on top.
    pub tolerance_arcmin: f64,
}

/// Settings of an [`MgenGuider`].
#[derive(Clone, Debug)]
pub struct MgenConfig {
    /// Focal length of the guide scope, mm, for the image scale.
    pub focal_length_mm: f64,
    /// A guide star must be this far from the sensor edge (MGEN-2), pixels.
    pub pixel_margin: u32,
    /// Time between two looks at the MGEN.
    pub poll_interval: Duration,
    /// Longest calibration before it is cancelled.
    pub calibration_timeout: Duration,
    /// Longest star search or other function (MGEN-3).
    pub function_timeout: Duration,
}

impl Default for MgenConfig {
    /// NINA's defaults: 1000 mm, 10 px margin, one look per second.
    fn default() -> Self {
        Self {
            focal_length_mm: 1000.0,
            pixel_margin: 10,
            poll_interval: Duration::from_secs(1),
            calibration_timeout: Duration::from_mins(15),
            function_timeout: Duration::from_secs(120),
        }
    }
}

type Device = Box<dyn Mgen>;
type Factory = Arc<dyn Fn() -> DeviceResult<Device> + Send + Sync>;
type Thread = DeviceThread<Device>;

#[derive(Default)]
struct Session {
    thread: Option<Arc<Thread>>,
    monitor: CancellationToken,
    /// The running long operation.
    operation: Option<(u64, CancellationToken)>,
    operations: u64,
    camera_on: bool,
    needs_calibration: bool,
    calibration_done: bool,
    calibration: Option<CalibrationInfo>,
    stars: Vec<Star>,
    steps: VecDeque<GuideStepRecord>,
    seq: u64,
    last_frame: Option<u32>,
    guiding_since: Option<Instant>,
}

struct Core {
    model: Model,
    config: MgenConfig,
    factory: Factory,
    status: watch::Sender<GuiderStatus>,
    events: broadcast::Sender<GuiderNotification>,
    session: Mutex<Session>,
    /// Serialises connect and disconnect.
    connection: tokio::sync::Mutex<()>,
}

/// A long operation; releases the slot when dropped.
struct Operation {
    core: Arc<Core>,
    id: u64,
    stop: CancellationToken,
    caller: CancellationToken,
}

impl Drop for Operation {
    fn drop(&mut self) {
        {
            let mut session = self.core.session.lock();
            if session.operation.as_ref().is_some_and(|o| o.0 == self.id) {
                session.operation = None;
            }
        }
        // A dropped future may have left a settle behind.
        self.core.status.send_if_modified(|s| {
            let was = s.settling;
            s.settling = false;
            s.settle = None;
            was
        });
    }
}

impl Operation {
    /// A failure of a cancelled operation is the cancellation.
    fn outcome<T>(&self, result: Result<T, GuiderError>) -> Result<T, GuiderError> {
        if result.is_err() && (self.stop.is_cancelled() || self.caller.is_cancelled()) {
            Err(GuiderError::Cancelled)
        } else {
            result
        }
    }

    async fn sleep(&self, duration: Duration) -> Result<(), GuiderError> {
        tokio::select! {
            () = self.stop.cancelled() => Err(GuiderError::Cancelled),
            () = self.caller.cancelled() => Err(GuiderError::Cancelled),
            () = tokio::time::sleep(duration) => Ok(()),
        }
    }
}

fn guider_error(e: DeviceError) -> GuiderError {
    match e.kind {
        ErrorKind::NotConnected => GuiderError::NotConnected,
        ErrorKind::Cancelled => GuiderError::Cancelled,
        ErrorKind::Timeout => GuiderError::Timeout(e.message),
        ErrorKind::NotSupported => GuiderError::Unsupported(e.message),
        ErrorKind::Conflict => GuiderError::InvalidState(e.message),
        _ => GuiderError::Failed(e.message),
    }
}

fn unsupported<T>(what: &str) -> Result<T, GuiderError> {
    Err(GuiderError::Unsupported(what.to_owned()))
}

fn calibration_info(v: CalibrationVectors, scale: f64) -> CalibrationInfo {
    let angle = |(x, y): (f32, f32)| f64::from(y).atan2(f64::from(x)).to_degrees();
    let rate = |(x, y): (f32, f32)| f64::from(x).hypot(f64::from(y));
    let difference = (angle(v.ra) - angle(v.dec)).rem_euclid(180.0);
    let dec_known = rate(v.dec) > 1e-6;
    CalibrationInfo {
        time: None,
        ra_angle_deg: angle(v.ra),
        dec_angle_deg: angle(v.dec),
        ra_rate_px_per_s: rate(v.ra),
        dec_rate_px_per_s: rate(v.dec),
        ra_rate_arcsec_per_s: Some(rate(v.ra) * scale),
        dec_rate_arcsec_per_s: Some(rate(v.dec) * scale),
        orthogonality_error_deg: if dec_known {
            (difference - 90.0).abs()
        } else {
            0.0
        },
        declination_deg: None,
        pier_side: None,
        binning: 1,
        ra_steps: 0,
        dec_steps: 0,
        last_issue: None,
        dec_flip_required: false,
        points: Vec::new(),
    }
}

fn star_info(star: Star) -> StarInfo {
    StarInfo {
        x: star.x.into(),
        y: star.y.into(),
        snr: 0.0,
        mass: f64::from(star.brightness & 0x7fff),
        hfd: 0.0,
        is_primary: true,
        used: true,
        weight: 1.0,
        reject_reason: None,
    }
}

impl Core {
    fn scale(&self) -> Option<f64> {
        (self.config.focal_length_mm > 0.0).then(|| {
            // Arcseconds per radian / 1000 (µm to mm).
            206.264_806 * self.model.pixel_size_um() / self.config.focal_length_mm
        })
    }

    /// Only a new connection ends `Disconnected`: a cancelled operation may still report its state after the end
    /// of the connection.
    fn set_state(&self, state: GuiderState) {
        let mut previous = state;
        let changed = self.status.send_if_modified(|s| {
            previous = s.state;
            if previous == state
                || (previous == GuiderState::Disconnected && state != GuiderState::Connecting)
            {
                return false;
            }
            s.state = state;
            s.connected = !matches!(state, GuiderState::Disconnected | GuiderState::Connecting);
            true
        });
        if !changed {
            return;
        }
        let _ = self
            .events
            .send(GuiderNotification::StateChanged { state, previous });
    }

    fn idle_state(&self) -> GuiderState {
        if self.session.lock().camera_on {
            GuiderState::Looping
        } else {
            GuiderState::Stopped
        }
    }

    fn alert(&self, severity: AlertSeverity, title: &str) {
        tracing::warn!(title, "MGEN");
        self.status
            .send_modify(|s| s.last_error = Some(title.to_owned()));
        let _ = self.events.send(GuiderNotification::Alert(GuiderAlert {
            time: Timestamp::now(),
            severity,
            code: 0,
            code_name: None,
            title: title.to_owned(),
            explanation: None,
            fix: None,
            detail: None,
        }));
    }

    fn note(&self, kind: &str, message: String) {
        let _ = self.events.send(GuiderNotification::Note(GuiderNote {
            time: Timestamp::now(),
            source: "mgen".into(),
            axis: None,
            kind: Some(kind.into()),
            message,
        }));
    }

    /// Forget the connection after the MGEN went away.
    fn lost(&self, message: &str) {
        {
            let mut session = self.session.lock();
            if session.thread.take().is_none() {
                return;
            }
            session.monitor.cancel();
            session.operation = None;
        }
        self.alert(AlertSeverity::Critical, message);
        self.set_state(GuiderState::Disconnected);
    }

    fn set_calibration(&self, calibration: &Calibration) {
        let done = calibration.status == CalibrationStatus::Done;
        let scale = self.scale().unwrap_or(0.0);
        let calibrated = {
            let mut session = self.session.lock();
            session.calibration_done = done;
            session.calibration = calibration
                .vectors
                .filter(|_| done)
                .map(|v| calibration_info(v, scale));
            done && !session.needs_calibration
        };
        self.status.send_modify(|s| s.calibrated = calibrated);
    }

    /// Take in what a look at the MGEN showed.
    fn observe(&self, state: GuideState, settling: bool) {
        let current = self.status.borrow().state;
        if !state.guiding {
            if current.is_guiding() {
                self.session.lock().guiding_since = None;
                self.alert(AlertSeverity::Warning, "the MGEN stopped guiding");
                self.set_state(self.idle_state());
            }
            return;
        }
        if !current.is_guiding() {
            // Also when guiding was started on the hand controller.
            let mut session = self.session.lock();
            session.camera_on = true;
            session.guiding_since = Some(Instant::now());
            session.last_frame = None;
            drop(session);
            self.set_state(GuiderState::Guiding);
        }
        let Some(frame) = state.frame else {
            return;
        };
        if self.session.lock().last_frame.replace(frame.index) == Some(frame.index) {
            return;
        }
        if frame.star_seen {
            self.record(frame, settling);
            self.set_state(GuiderState::Guiding);
        } else if self.status.borrow().state != GuiderState::LostLock {
            let _ = self.events.send(GuiderNotification::StarLost(StarLostInfo {
                time: Timestamp::now(),
                frame: frame.index.into(),
                star_mass: 0.0,
                snr: 0.0,
                avg_dist: 0.0,
                error_code: 0,
                status: "the MGEN sees no guide star".into(),
            }));
            self.set_state(GuiderState::LostLock);
        }
    }

    fn record(&self, frame: Frame, settling: bool) {
        let scale = self.scale();
        let (step, rms, samples) = {
            let mut session = self.session.lock();
            session.seq += 1;
            let step = GuideStepRecord {
                seq: session.seq,
                time: Timestamp::now(),
                elapsed_s: session
                    .guiding_since
                    .map_or(0.0, |t| t.elapsed().as_secs_f64()),
                frame: frame.index.into(),
                // The MGEN reports no camera offsets and no pulses, only the axis drift.
                dx: 0.0,
                dy: 0.0,
                ra_distance_raw: frame.drift_ra,
                dec_distance_raw: frame.drift_dec,
                pixel_scale_arcsec: scale,
                ra_distance_guide: 0.0,
                dec_distance_guide: 0.0,
                ra_direction: None,
                ra_duration_ms: 0,
                ra_limited: false,
                dec_direction: None,
                dec_duration_ms: 0,
                dec_limited: false,
                star_mass: 0.0,
                snr: 0.0,
                hfd: 0.0,
                stars_used: 1,
                settling,
                error_code: None,
                timing: None,
            };
            if session.steps.len() == HISTORY {
                session.steps.pop_front();
            }
            session.steps.push_back(step.clone());
            let skip = session.steps.len().saturating_sub(RMS_STEPS);
            let recent = session.steps.iter().skip(skip);
            let samples = u32::try_from(recent.len()).unwrap_or(u32::MAX);
            (step, rms_of_steps(recent, scale), samples)
        };
        self.status.send_modify(|s| {
            s.frame_number = step.frame;
            s.rms = rms;
            s.rms_samples = samples;
        });
        let _ = self.events.send(GuiderNotification::Step(step));
    }
}

/// Polls the guide state while no operation does.
async fn monitor(core: Weak<Core>, stop: CancellationToken, interval: Duration) {
    let mut silent = 0;
    loop {
        tokio::select! {
            () = stop.cancelled() => return,
            () = tokio::time::sleep(interval) => {}
        }
        let Some(core) = core.upgrade() else { return };
        let before = {
            let session = core.session.lock();
            if session.operation.is_some() {
                continue;
            }
            session.operations
        };
        let guider = MgenGuider { core };
        match guider.call_device(|d| d.guide_state()).await {
            Ok(state) => {
                silent = 0;
                // A stop or a new operation may have overtaken this look.
                if !stop.is_cancelled() && guider.core.session.lock().operations == before {
                    guider.core.observe(state, false);
                }
            }
            Err(e) if e.kind == ErrorKind::Timeout => {
                silent += 1;
                if silent >= MAX_SILENT_POLLS {
                    guider
                        .core
                        .lost("the MGEN stopped answering (switched off or unplugged?)");
                    return;
                }
            }
            // A busy screen; the next look will tell.
            Err(e) => tracing::debug!(error = %e, "MGEN poll"),
        }
    }
}

/// A Lacerta MGEN as guider. Cheap to clone; clones share the connection.
#[derive(Clone)]
pub struct MgenGuider {
    core: Arc<Core>,
}

impl MgenGuider {
    /// What an operation does that ends after the connection.
    #[cfg(test)]
    pub(crate) fn report_state(&self, state: GuiderState) {
        self.core.set_state(state);
    }

    /// An MGEN-2 on the serial port `port`. Nothing is opened before [`Guider::connect`].
    #[must_use]
    pub fn mgen2(port: &str, config: MgenConfig) -> Self {
        let port = port.to_owned();
        Self::with_factory(Model::Mgen2, config, move || {
            let path = port.clone();
            Ok(Box::new(Mgen2::new(
                &port,
                Box::new(move || open_serial(&path)),
                std::thread::sleep,
            )))
        })
    }

    /// An MGEN-3 through the `MG3lib` at the absolute path `library`; the library picks the
    /// first hand controller it finds.
    #[must_use]
    pub fn mgen3(library: impl Into<PathBuf>, config: MgenConfig) -> Self {
        let library = library.into();
        Self::with_factory(Model::Mgen3, config, move || {
            let api = Mg3Lib::load(&library)?;
            Ok(Box::new(Mgen3::new(api, std::thread::sleep)))
        })
    }

    pub(crate) fn with_factory(
        model: Model,
        config: MgenConfig,
        factory: impl Fn() -> DeviceResult<Device> + Send + Sync + 'static,
    ) -> Self {
        let core = Core {
            model,
            config,
            factory: Arc::new(factory),
            status: watch::Sender::new(GuiderStatus {
                source: source(model),
                camera_name: Some(model.name().to_owned()),
                ..GuiderStatus::default()
            }),
            events: broadcast::Sender::new(256),
            session: Mutex::new(Session::default()),
            connection: tokio::sync::Mutex::new(()),
        };
        let scale = core.scale();
        core.status.send_modify(|s| s.pixel_scale_arcsec = scale);
        Self {
            core: Arc::new(core),
        }
    }

    /// The generation of the MGEN.
    #[must_use]
    pub fn model(&self) -> Model {
        self.core.model
    }

    /// The remote display.
    #[must_use]
    pub fn remote(&self) -> MgenRemote {
        MgenRemote {
            guider: self.clone(),
        }
    }

    fn thread(&self) -> DeviceResult<Arc<Thread>> {
        self.core
            .session
            .lock()
            .thread
            .clone()
            .ok_or_else(DeviceError::not_connected)
    }

    /// One device call; a lost link ends the connection.
    async fn call_device<R: Send + 'static>(
        &self,
        f: impl FnOnce(&mut dyn Mgen) -> DeviceResult<R> + Send + 'static,
    ) -> DeviceResult<R> {
        let thread = self.thread()?;
        let result = thread.call(move |d| f(d.as_mut())).await;
        if let Err(e) = &result
            && e.kind == ErrorKind::Disconnected
        {
            self.core.lost(&e.message);
        }
        result
    }

    pub(crate) async fn call<R: Send + 'static>(
        &self,
        f: impl FnOnce(&mut dyn Mgen) -> DeviceResult<R> + Send + 'static,
    ) -> Result<R, GuiderError> {
        self.call_device(f).await.map_err(guider_error)
    }

    /// A device call of `operation`: not sent once it is cancelled. The check runs on the
    /// device thread, so nothing of a cancelled operation follows the stop that cancelled it.
    async fn step<R: Send + 'static>(
        &self,
        operation: &Operation,
        f: impl FnOnce(&mut dyn Mgen) -> DeviceResult<R> + Send + 'static,
    ) -> DeviceResult<R> {
        let (stop, caller) = (operation.stop.clone(), operation.caller.clone());
        self.call_device(move |d| {
            if stop.is_cancelled() || caller.is_cancelled() {
                return Err(DeviceError::cancelled());
            }
            f(d)
        })
        .await
    }

    fn begin(&self, caller: &CancellationToken) -> Result<Operation, GuiderError> {
        let mut session = self.core.session.lock();
        if session.thread.is_none() {
            return Err(GuiderError::NotConnected);
        }
        if session.operation.is_some() {
            return Err(GuiderError::Busy);
        }
        session.operations += 1;
        let stop = CancellationToken::new();
        session.operation = Some((session.operations, stop.clone()));
        Ok(Operation {
            core: Arc::clone(&self.core),
            id: session.operations,
            stop,
            caller: caller.clone(),
        })
    }

    /// Cancel the running operation; `true` when there was one.
    fn interrupt(&self) -> bool {
        match self.core.session.lock().operation.take() {
            Some((_, operation)) => {
                operation.cancel();
                true
            }
            None => false,
        }
    }

    async fn open(&self, ct: &CancellationToken) -> Result<(), GuiderError> {
        let factory = Arc::clone(&self.core.factory);
        let thread =
            Arc::new(Thread::spawn("ferrosky-mgen", move || factory()).map_err(guider_error)?);
        let opened = tokio::select! {
            // The thread ends, and closes the port, once the running call returns.
            () = ct.cancelled() => return Err(GuiderError::Cancelled),
            r = thread.call(|d| d.open()) => r,
        };
        opened.map_err(guider_error)?;
        let monitor_stop = CancellationToken::new();
        {
            let mut session = self.core.session.lock();
            *session = Session {
                thread: Some(thread),
                monitor: monitor_stop.clone(),
                seq: session.seq,
                steps: std::mem::take(&mut session.steps),
                operations: session.operations,
                ..Session::default()
            };
        }
        self.core.status.send_modify(|s| s.last_error = None);
        self.core.set_state(GuiderState::Stopped);
        match self.call_device(|d| d.calibration()).await {
            Ok(calibration) => self.core.set_calibration(&calibration),
            Err(e) => tracing::debug!(error = %e, "MGEN calibration state"),
        }
        match self.call_device(|d| d.guide_state()).await {
            Ok(state) => self.core.observe(state, false),
            Err(e) => tracing::debug!(error = %e, "MGEN guide state"),
        }
        tokio::spawn(monitor(
            Arc::downgrade(&self.core),
            monitor_stop,
            self.core.config.poll_interval,
        ));
        Ok(())
    }

    async fn close(&self) -> Result<(), GuiderError> {
        let _connection = self.core.connection.lock().await;
        let interrupted = self.interrupt();
        self.core.session.lock().monitor.cancel();
        let guiding = self.core.status.borrow().state.is_guiding();
        let mut result = Ok(());
        if interrupted {
            // Left alone, the MGEN would go on calibrating and move the mount.
            if let Err(e) = self.call(|d| d.cancel_function()).await {
                tracing::debug!(error = %e, "MGEN cancel");
            }
        }
        if interrupted || guiding {
            result = self.call(|d| d.stop_guiding()).await;
        }
        if self.thread().is_ok() {
            let closed = self
                .call(|d| {
                    d.close();
                    Ok(())
                })
                .await;
            result = result.and(closed);
            self.core.session.lock().thread = None;
        }
        self.core.set_state(GuiderState::Disconnected);
        result
    }

    /// Wait for a function of the MGEN-3 (the MGEN-2 answers at once).
    async fn finish_function(&self, operation: &Operation) -> DeviceResult<()> {
        let deadline = Instant::now() + self.core.config.function_timeout;
        loop {
            match self.step(operation, |d| d.function_state()).await? {
                FunctionState::Finished(result) => return result,
                FunctionState::Running => {}
            }
            if Instant::now() >= deadline {
                self.call_device(|d| d.cancel_function()).await?;
                return Err(DeviceError::new(
                    ErrorKind::Timeout,
                    "the MGEN function did not finish and was cancelled",
                ));
            }
            if operation
                .sleep(self.core.config.poll_interval)
                .await
                .is_err()
            {
                // A stop sends its own cancel; a caller's cancel is ours to send.
                if operation.caller.is_cancelled() {
                    self.call_device(|d| d.cancel_function()).await?;
                }
                return Err(DeviceError::cancelled());
            }
        }
    }

    /// Stop guiding, search stars and put the guiding window on a suitable one.
    async fn search(&self, operation: &Operation) -> Result<(), GuiderError> {
        let step = |e| guider_error(e);
        if self
            .step(operation, |d| d.guide_state())
            .await
            .map_err(step)?
            .guiding
        {
            self.step(operation, |d| d.stop_guiding())
                .await
                .map_err(step)?;
            self.core.set_state(self.core.idle_state());
        }
        let imaging = self.step(operation, |d| d.imaging()).await.map_err(step)?;
        let amplitude = self
            .step(operation, |d| d.dither_amplitude())
            .await
            .map_err(step)?;
        self.step(operation, |d| d.start_camera())
            .await
            .map_err(step)?;
        self.core.session.lock().camera_on = true;
        self.core.set_state(GuiderState::Looping);
        let found = self
            .step(operation, move |d| d.start_star_search(imaging))
            .await
            .map_err(step)?;
        let found = if let Some(found) = found {
            found
        } else {
            self.finish_function(operation).await.map_err(step)?;
            self.step(operation, |d| d.stars_found())
                .await
                .map_err(step)?
        };
        if found == 0 {
            return Err(GuiderError::Failed(
                "the MGEN found no guide star; check focus, exposure time and the sky".into(),
            ));
        }
        self.pick_star(operation, imaging, amplitude, found).await
    }

    async fn pick_star(
        &self,
        operation: &Operation,
        imaging: Imaging,
        amplitude: f64,
        found: u32,
    ) -> Result<(), GuiderError> {
        let margin = f64::from(self.core.config.pixel_margin)
            .max(amplitude)
            .ceil();
        let (width, height) = self.core.model.sensor_size();
        let inside =
            |v: u16, size: u32| f64::from(v) > margin && f64::from(v) < f64::from(size) - margin;
        let mut stars = Vec::new();
        let mut chosen = None;
        for index in 0..u8::try_from(found).unwrap_or(u8::MAX) {
            let star = self
                .step(operation, move |d| d.star(index))
                .await
                .map_err(guider_error)?;
            let Some(star) = star else {
                // The device chooses its stars itself (MGEN-3).
                self.core.set_state(GuiderState::Selected);
                return Ok(());
            };
            stars.push(star);
            if inside(star.x, width) && inside(star.y, height) && star.pixels < MAX_STAR_PIXELS {
                chosen = Some(star);
                break;
            }
            tracing::debug!(?star, "MGEN star too close to the edge or too big");
        }
        self.core.session.lock().stars = stars;
        let Some(star) = chosen else {
            return Err(GuiderError::Failed(format!(
                "no suitable guide star: all {found} are too close to the edge or too big"
            )));
        };
        self.use_star(operation, star, imaging).await
    }

    async fn use_star(
        &self,
        operation: &Operation,
        star: Star,
        imaging: Imaging,
    ) -> Result<(), GuiderError> {
        self.step(operation, move |d| d.set_guide_star(star))
            .await
            .map_err(guider_error)?;
        self.step(operation, move |d| d.set_imaging(imaging))
            .await
            .map_err(guider_error)?;
        self.core.status.send_modify(|s| {
            s.star = Some(star_info(star));
            s.lock_position = Some(LockPosition {
                x: star.x.into(),
                y: star.y.into(),
            });
            s.exposure_s = Some(f64::from(imaging.exposure_ms) / 1000.0);
        });
        self.core.set_state(GuiderState::Selected);
        Ok(())
    }

    /// Calibrate when asked, forgotten or not done; `true` when it did.
    async fn calibrate(&self, operation: &Operation, force: bool) -> Result<bool, GuiderError> {
        let known = self
            .step(operation, |d| d.calibration())
            .await
            .map_err(guider_error)?;
        self.core.set_calibration(&known);
        let needed = self.core.session.lock().needs_calibration;
        if !force && !needed && known.status == CalibrationStatus::Done {
            return Ok(false);
        }
        if self
            .step(operation, |d| d.guide_state())
            .await
            .map_err(guider_error)?
            .guiding
        {
            self.step(operation, |d| d.stop_guiding())
                .await
                .map_err(guider_error)?;
        }
        self.step(operation, |d| d.start_calibration())
            .await
            .map_err(guider_error)?;
        self.core.set_state(GuiderState::Calibrating);
        let _ = self
            .core
            .events
            .send(GuiderNotification::CalibrationStarted {
                time: Timestamp::now(),
            });
        let result = self.await_calibration(operation).await;
        match &result {
            Ok(calibration) => {
                self.core.session.lock().needs_calibration = false;
                self.core.set_calibration(calibration);
                if let Some(mut info) = self.core.session.lock().calibration.clone() {
                    info.time = Some(Timestamp::now());
                    let _ = self
                        .core
                        .events
                        .send(GuiderNotification::CalibrationComplete(info));
                }
                self.core.set_state(GuiderState::Selected);
            }
            Err(e) => {
                // A stop has already cancelled it on the device.
                if !operation.stop.is_cancelled()
                    && *e != GuiderError::NotConnected
                    && let Err(cancel) = self.call(|d| d.cancel_function()).await
                {
                    tracing::debug!(error = %cancel, "MGEN calibration cancel");
                }
                let _ = self
                    .core
                    .events
                    .send(GuiderNotification::CalibrationFailed {
                        reason: e.to_string(),
                    });
                self.core.set_state(self.core.idle_state());
            }
        }
        result.map(|_| true)
    }

    async fn await_calibration(&self, operation: &Operation) -> Result<Calibration, GuiderError> {
        let deadline = Instant::now() + self.core.config.calibration_timeout;
        let mut phase = CalibrationStatus::NotStarted;
        let mut failures = 0;
        loop {
            operation.sleep(self.core.config.poll_interval).await?;
            match self.step(operation, |d| d.calibration()).await {
                Ok(c) if c.status == CalibrationStatus::Done => return Ok(c),
                Ok(c) if c.status == CalibrationStatus::Error => {
                    return Err(GuiderError::Failed(format!(
                        "the MGEN calibration failed: {}",
                        c.error
                    )));
                }
                Ok(c) => {
                    failures = 0;
                    if c.status != phase {
                        phase = c.status;
                        self.core.note("calibration", format!("{phase:?}"));
                    }
                }
                // Asking changes nothing, so a busy or slow MGEN may be asked again.
                Err(e)
                    if matches!(
                        e.kind,
                        ErrorKind::Busy | ErrorKind::Timeout | ErrorKind::Driver
                    ) =>
                {
                    failures += 1;
                    if failures >= MAX_SILENT_POLLS {
                        return Err(guider_error(e));
                    }
                }
                Err(e) => return Err(guider_error(e)),
            }
            if Instant::now() >= deadline {
                return Err(GuiderError::Timeout(
                    "the MGEN calibration did not finish".into(),
                ));
            }
        }
    }

    async fn send_start(&self, operation: &Operation) -> DeviceResult<()> {
        self.step(operation, |d| d.start_guiding()).await?;
        self.finish_function(operation).await
    }

    /// Wait until the drift stays within the tolerance for the settle time.
    async fn settle(
        &self,
        operation: &Operation,
        spec: SettleSpec,
    ) -> Result<SettleReport, GuiderError> {
        let _ = self.core.events.send(GuiderNotification::SettleBegin {
            time: Timestamp::now(),
        });
        self.core.status.send_modify(|s| s.settling = true);
        let result = self.wait_settled(operation, spec).await;
        self.core.status.send_modify(|s| {
            s.settling = false;
            s.settle = None;
        });
        let report = match &result {
            Ok(report) => report.clone(),
            Err(e) => SettleReport {
                success: false,
                error: Some(e.to_string()),
                ..SettleReport::default()
            },
        };
        let _ = self
            .core
            .events
            .send(GuiderNotification::SettleDone(report));
        result
    }

    async fn wait_settled(
        &self,
        operation: &Operation,
        spec: SettleSpec,
    ) -> Result<SettleReport, GuiderError> {
        let started = Instant::now();
        let mut within: Option<Instant> = None;
        let mut report = SettleReport::default();
        // The frame on screen now may predate the start or the dither.
        let mut last = self
            .step(operation, |d| d.guide_state())
            .await
            .map_err(guider_error)?
            .frame
            .map(|f| f.index);
        loop {
            operation.sleep(self.core.config.poll_interval).await?;
            let state = self
                .step(operation, |d| d.guide_state())
                .await
                .map_err(guider_error)?;
            self.core.observe(state, true);
            if !state.guiding {
                return Err(GuiderError::Failed(
                    "the MGEN stopped guiding while settling".into(),
                ));
            }
            if let Some(frame) = state.frame.filter(|f| Some(f.index) != last) {
                last = Some(frame.index);
                report.total_frames += 1;
                let distance = frame.drift_ra.hypot(frame.drift_dec);
                if !frame.star_seen {
                    report.dropped_frames += 1;
                    within = None;
                } else if distance <= spec.pixels {
                    within.get_or_insert_with(Instant::now);
                } else {
                    within = None;
                }
                let time_s = within.map_or(0.0, |t| t.elapsed().as_secs_f64());
                let progress = SettleProgress {
                    distance_px: distance,
                    time_s,
                    settle_time_s: spec.time_s,
                    star_locked: frame.star_seen,
                };
                self.core
                    .status
                    .send_modify(|s| s.settle = Some(progress.clone()));
                let _ = self
                    .core
                    .events
                    .send(GuiderNotification::SettleProgress(progress));
            }
            report.duration_s = started.elapsed().as_secs_f64();
            if within.is_some_and(|t| t.elapsed().as_secs_f64() >= spec.time_s) {
                report.success = true;
                return Ok(report);
            }
            if report.duration_s >= spec.timeout_s {
                report.error = Some("timed out waiting for the guider to settle".into());
                return Ok(report);
            }
        }
    }

    /// Whether the mount moved too far for the guide star the MGEN has.
    async fn new_field(
        &self,
        moved: Option<Moved>,
        operation: &Operation,
    ) -> Result<bool, GuiderError> {
        let Some(moved) = moved.filter(|m| m.arcmin > m.tolerance_arcmin) else {
            return Ok(false);
        };
        let dither_px = self
            .step(operation, |d| d.dither_amplitude())
            .await
            .map_err(guider_error)?;
        let dither_arcmin = dither_px * self.core.scale().unwrap_or(0.0) / 60.0;
        Ok(moved.arcmin > 1.2 * dither_arcmin)
    }

    /// Like [`Guider::start_guiding`], but searches a new guide star when the mount moved away
    /// from the one the MGEN has. `None` leaves the choice to the MGEN.
    pub async fn start_guiding_at(
        &self,
        force_calibration: bool,
        moved: Option<Moved>,
        settle: SettleSpec,
        ct: &CancellationToken,
    ) -> Result<SettleReport, GuiderError> {
        let operation = self.begin(ct)?;
        let result = self
            .run_start(force_calibration, moved, settle, &operation)
            .await;
        operation.outcome(result)
    }

    async fn run_start(
        &self,
        force_calibration: bool,
        moved: Option<Moved>,
        settle: SettleSpec,
        operation: &Operation,
    ) -> Result<SettleReport, GuiderError> {
        let new_field = self.new_field(moved, operation).await?;
        let state = self
            .step(operation, |d| d.guide_state())
            .await
            .map_err(guider_error)?;
        let actively = !new_field && state.guiding && state.frame.is_some_and(|f| f.star_seen);
        if !actively {
            if new_field || self.core.model == Model::Mgen3 {
                self.search(operation).await?;
            } else {
                // Resume on the star the MGEN already has; search one if it sees none.
                match self.send_start(operation).await {
                    Ok(()) => {}
                    Err(e) if has_reason(&e, NO_STAR) => self.search(operation).await?,
                    // It will be calibrated below.
                    Err(e) if has_reason(&e, NO_CALIBRATION) => {}
                    Err(e) => return Err(guider_error(e)),
                }
            }
        }
        let calibrated = self.calibrate(operation, force_calibration).await?;
        let guiding = self
            .step(operation, |d| d.guide_state())
            .await
            .map_err(guider_error)?
            .guiding;
        if !calibrated && actively && guiding {
            self.core.observe(state, false);
            return Ok(SettleReport {
                success: true,
                ..SettleReport::default()
            });
        }
        match self.send_start(operation).await {
            Ok(()) => {}
            Err(e) if has_reason(&e, NO_CALIBRATION) && !calibrated => {
                self.calibrate(operation, true).await?;
                self.send_start(operation).await.map_err(guider_error)?;
            }
            Err(e) => return Err(guider_error(e)),
        }
        let state = self
            .step(operation, |d| d.guide_state())
            .await
            .map_err(guider_error)?;
        if !state.guiding {
            return Err(GuiderError::Failed("the MGEN did not start guiding".into()));
        }
        self.core.observe(state, true);
        self.settle(operation, settle).await
    }

    async fn run_dither(
        &self,
        dither: DitherSpec,
        operation: &Operation,
    ) -> Result<SettleReport, GuiderError> {
        let state = self
            .step(operation, |d| d.guide_state())
            .await
            .map_err(guider_error)?;
        if !state.guiding {
            return Err(GuiderError::InvalidState(
                "the MGEN is not guiding, so it cannot dither".into(),
            ));
        }
        // The distance is the MGEN's own dither setting; `pixels` cannot be applied.
        self.step(operation, |d| d.start_dither())
            .await
            .map_err(guider_error)?;
        let deadline = Instant::now() + Duration::from_secs_f64(dither.settle.timeout_s.max(1.0));
        while self
            .step(operation, |d| d.dithering())
            .await
            .map_err(guider_error)?
        {
            if Instant::now() >= deadline {
                return Err(GuiderError::Timeout(
                    "the MGEN did not finish dithering".into(),
                ));
            }
            operation.sleep(self.core.config.poll_interval).await?;
        }
        self.settle(operation, dither.settle).await
    }

    async fn run_stop(&self, stop_camera: bool) -> Result<(), GuiderError> {
        let interrupted = self.interrupt();
        // Holds the slot so that nothing starts while the stop is under way.
        let _operation = self.begin(&CancellationToken::new())?;
        if interrupted {
            // Ends a calibration or MGEN-3 function; refused when nothing runs.
            if let Err(e) = self.call(|d| d.cancel_function()).await {
                tracing::debug!(error = %e, "MGEN cancel");
            }
        }
        self.call(|d| d.stop_guiding()).await?;
        self.core.session.lock().guiding_since = None;
        if stop_camera {
            match self.call(|d| d.stop_camera()).await {
                Ok(()) | Err(GuiderError::Unsupported(_)) => {}
                Err(e) => return Err(e),
            }
            self.core.session.lock().camera_on = false;
        }
        self.core.set_state(self.core.idle_state());
        Ok(())
    }
}

impl Guider for MgenGuider {
    fn source(&self) -> GuiderSource {
        source(self.core.model)
    }

    fn status(&self) -> watch::Receiver<GuiderStatus> {
        self.core.status.subscribe()
    }

    fn notifications(&self) -> broadcast::Receiver<GuiderNotification> {
        self.core.events.subscribe()
    }

    fn connect<'a>(&'a self, ct: &'a CancellationToken) -> BoxFuture<'a, Result<(), GuiderError>> {
        Box::pin(async move {
            let _connection = self.core.connection.lock().await;
            if self.thread().is_ok() {
                return Ok(());
            }
            self.core.set_state(GuiderState::Connecting);
            let result = self.open(ct).await;
            if let Err(e) = &result {
                self.core
                    .status
                    .send_modify(|s| s.last_error = Some(e.to_string()));
                self.core.set_state(GuiderState::Disconnected);
            }
            result
        })
    }

    fn disconnect(&self) -> BoxFuture<'_, Result<(), GuiderError>> {
        Box::pin(self.close())
    }

    fn start_looping(&self) -> BoxFuture<'_, Result<(), GuiderError>> {
        Box::pin(async move {
            let operation = self.begin(&CancellationToken::new())?;
            self.step(&operation, |d| d.start_camera())
                .await
                .map_err(guider_error)?;
            self.core.session.lock().camera_on = true;
            if !self.core.status.borrow().state.is_guiding() {
                self.core.set_state(GuiderState::Looping);
            }
            Ok(())
        })
    }

    fn stop_looping(&self) -> BoxFuture<'_, Result<(), GuiderError>> {
        Box::pin(self.run_stop(true))
    }

    fn auto_select_star(&self) -> BoxFuture<'_, Result<(), GuiderError>> {
        Box::pin(async move {
            let operation = self.begin(&CancellationToken::new())?;
            self.search(&operation).await
        })
    }

    fn select_star(&self, x: f64, y: f64) -> BoxFuture<'_, Result<StarSelection, GuiderError>> {
        Box::pin(async move {
            if self.core.model == Model::Mgen3 {
                return unsupported("the MGEN-3 chooses its guide stars itself");
            }
            let operation = self.begin(&CancellationToken::new())?;
            // Only the stars read by the last search: up to the first suitable one.
            let star = {
                let session = self.core.session.lock();
                let distance = |s: &Star| (f64::from(s.x) - x).hypot(f64::from(s.y) - y);
                session
                    .stars
                    .iter()
                    .copied()
                    .min_by(|a, b| distance(a).total_cmp(&distance(b)))
            };
            let Some(star) = star else {
                return Err(GuiderError::InvalidState(
                    "run an automatic star search first".into(),
                ));
            };
            let imaging = self
                .step(&operation, |d| d.imaging())
                .await
                .map_err(guider_error)?;
            self.use_star(&operation, star, imaging).await?;
            Ok(StarSelection {
                star: star_info(star),
                secondary_stars: 0,
            })
        })
    }

    fn start_guiding<'a>(
        &'a self,
        force_calibration: bool,
        settle: SettleSpec,
        ct: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<SettleReport, GuiderError>> {
        Box::pin(self.start_guiding_at(force_calibration, None, settle, ct))
    }

    fn stop_guiding(&self) -> BoxFuture<'_, Result<(), GuiderError>> {
        Box::pin(self.run_stop(false))
    }

    fn set_paused(&self, _paused: bool) -> BoxFuture<'_, Result<(), GuiderError>> {
        Box::pin(async { unsupported("the MGEN cannot pause guiding; stop and start it instead") })
    }

    fn dither<'a>(
        &'a self,
        d: DitherSpec,
        ct: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<SettleReport, GuiderError>> {
        Box::pin(async move {
            if d.ra_only {
                return unsupported(
                    "the MGEN cannot dither in RA only; set its dither mode on the hand controller",
                );
            }
            let operation = self.begin(ct)?;
            let result = self.run_dither(d, &operation).await;
            operation.outcome(result)
        })
    }

    fn clear_calibration(&self) -> BoxFuture<'_, Result<(), GuiderError>> {
        Box::pin(async move {
            let mut session = self.core.session.lock();
            if session.thread.is_none() {
                return Err(GuiderError::NotConnected);
            }
            // The next start calibrates again; the MGEN's own data is replaced then.
            session.needs_calibration = true;
            drop(session);
            self.core.status.send_modify(|s| s.calibrated = false);
            Ok(())
        })
    }

    fn calibration(&self) -> Option<CalibrationInfo> {
        let session = self.core.session.lock();
        session
            .calibration
            .clone()
            .filter(|_| !session.needs_calibration)
    }

    fn steps_after(&self, seq: u64, limit: usize) -> Vec<GuideStepRecord> {
        let session = self.core.session.lock();
        session
            .steps
            .iter()
            .filter(|s| s.seq > seq)
            .take(limit)
            .cloned()
            .collect()
    }

    fn rms_window(&self, from: Timestamp, to: Timestamp) -> Option<RmsMeta> {
        let scale = self.core.scale();
        let session = self.core.session.lock();
        rms_of_steps(
            session
                .steps
                .iter()
                .filter(|s| s.time >= from && s.time <= to),
            scale,
        )
    }

    fn latest_frame(&self) -> Option<GuideFrameSnapshot> {
        // The MGEN sends no guide images over its link; see the remote display.
        None
    }
}
