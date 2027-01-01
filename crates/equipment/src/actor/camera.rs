// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Camera actor (also serves the guide camera slot).

use std::sync::Arc;
use std::time::{Duration, Instant};

use ferrosky_core::CancellationToken;
use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_core::frame::RawFrame;
use parking_lot::Mutex;
use tokio::sync::{mpsc, watch};

use super::core::{Actor, ActorCmd, ActorCtx, Core, Interrupt, Reply, StepEnd, spawn_actor};
use crate::handle::CameraHandle;
use crate::remote::RemoteCamera;
use crate::state::{CameraActivity, CameraCaps, CameraStatus, ExposureProgress, TemperatureRamp};
use crate::traits::camera::{
    CameraConfig, CameraDriver, CameraWrap, ExposureRequest, FrameSink, ImageRules, StreamRequest,
};
use crate::traits::mount::GuideDirection;

pub(crate) use super::core::CommonCmd;

/// Commands of the camera actor.
#[doc(hidden)]
pub enum CameraCmd {
    Common(CommonCmd),
    Configure {
        cfg: CameraConfig,
        reply: Reply<()>,
    },
    Expose {
        req: ExposureRequest,
        ct: CancellationToken,
        reply: Reply<RawFrame>,
    },
    Stream {
        req: StreamRequest,
        frames: FrameSink,
        ct: CancellationToken,
        reply: Reply<()>,
    },
    Ramp(Ramp),
    SetCooler {
        on: bool,
        reply: Reply<()>,
    },
    Abort {
        reply: Reply<()>,
    },
    PulseGuide {
        direction: GuideDirection,
        duration: Duration,
        ct: CancellationToken,
        reply: Reply<()>,
    },
}

/// A change of the sensor temperature over time.
#[doc(hidden)]
pub struct Ramp {
    start_c: f64,
    target_c: f64,
    began: Instant,
    duration: Duration,
    /// Cool down; else warm up and switch the cooler off at the end.
    cooling: bool,
    ct: CancellationToken,
    reply: Reply<()>,
}

impl Ramp {
    pub(crate) fn new(
        start_c: f64,
        target_c: f64,
        duration: Duration,
        cooling: bool,
        ct: CancellationToken,
        reply: Reply<()>,
    ) -> Self {
        Self {
            start_c,
            target_c,
            began: Instant::now(),
            duration,
            cooling,
            ct,
            reply,
        }
    }
}

impl From<CommonCmd> for CameraCmd {
    fn from(c: CommonCmd) -> Self {
        Self::Common(c)
    }
}

/// How often the status is read while the camera streams.
const STREAM_STATUS: Duration = Duration::from_secs(1);

/// How long a camera may take to have the image ready, besides twice the exposure time, unless the
/// rules of the camera say otherwise.
const IMAGE_GRACE: Duration = Duration::from_secs(120);

fn busy() -> DeviceError {
    DeviceError::busy("camera is busy with another operation")
}

impl ActorCmd for CameraCmd {
    fn reject_busy(self) {
        match self {
            Self::Common(c) => c.reject_busy(),
            Self::Configure { reply, .. }
            | Self::Stream { reply, .. }
            | Self::Ramp(Ramp { reply, .. })
            | Self::SetCooler { reply, .. }
            | Self::Abort { reply }
            | Self::PulseGuide { reply, .. } => {
                let _ = reply.send(Err(busy()));
            }
            Self::Expose { reply, .. } => {
                let _ = reply.send(Err(busy()));
            }
        }
    }

    fn into_interrupt(self) -> Result<Interrupt, Self> {
        match self {
            Self::Abort { reply } => Ok(Interrupt::Abort(reply)),
            Self::Common(c) => c.into_interrupt().map_err(Self::Common),
            other => Err(other),
        }
    }
}

struct CameraActor<D: CameraDriver> {
    core: Core<CameraWrap<D>>,
    ramp: Option<Ramp>,
    /// The running ramp as the status shows it.
    shown_ramp: Arc<Mutex<Option<TemperatureRamp>>>,
    rules: ImageRules,
}

/// Spawn a camera actor on the current tokio runtime. The device starts disconnected; call
/// [`CameraHandle::connect`].
pub fn spawn_camera<D: CameraDriver>(driver: D, ctx: ActorCtx) -> CameraHandle {
    let (cmd_tx, cmd_rx) = mpsc::channel(32);
    let (state_tx, state_rx) =
        watch::channel(Core::<CameraWrap<D>>::initial_state(ctx.descriptor.clone()));
    let state_tx = Arc::new(state_tx);
    let handle = CameraHandle::new(cmd_tx, state_rx, ctx.kind, ctx.descriptor.clone());
    if let Some(slot) = &ctx.driver_slot {
        slot.fill(RemoteCamera(driver));
        return handle;
    }
    let shown_ramp = Arc::new(Mutex::new(None::<TemperatureRamp>));
    let shown = shown_ramp.clone();
    let show_ramp = move |s: &mut CameraStatus| {
        if let Some(ramp) = &*shown.lock() {
            s.temperature_ramp = ramp.clone();
        }
    };
    let actor = CameraActor {
        core: Core::new(
            CameraWrap(driver),
            ctx.clone(),
            state_tx.clone(),
            Some(Box::new(show_ramp)),
        ),
        ramp: None,
        shown_ramp,
        rules: ImageRules::default(),
    };
    spawn_actor(actor, cmd_rx, &ctx, state_tx);
    handle
}

impl<D: CameraDriver> CameraActor<D> {
    fn caps(&self) -> DeviceResult<CameraCaps> {
        self.core.caps().ok_or_else(DeviceError::not_connected)
    }

    async fn configure(&mut self, cfg: CameraConfig) -> DeviceResult<()> {
        self.core.require_connected()?;
        let caps = self.caps()?;
        if let Some(rules) = cfg.image_rules {
            self.rules = rules;
        }
        if let Some(g) = cfg.gain {
            if caps.gain.can_set && !(caps.gain.min..=caps.gain.max).contains(&g) {
                return Err(DeviceError::invalid(format!("gain {g} out of range")));
            }
            self.core.drv.0.set_gain(g).await?;
        }
        if let Some(o) = cfg.offset {
            if caps.offset.can_set && !(caps.offset.min..=caps.offset.max).contains(&o) {
                return Err(DeviceError::invalid(format!("offset {o} out of range")));
            }
            self.core.drv.0.set_offset(o).await?;
        }
        if let Some(b) = cfg.binning {
            if !caps.binning_modes.contains(&b) {
                return Err(DeviceError::invalid(format!("binning {b} not supported")));
            }
            self.core.drv.0.set_binning(b).await?;
        }
        if let Some(m) = cfg.readout_mode {
            if !caps.readout_modes.is_empty() && m as usize >= caps.readout_modes.len() {
                return Err(DeviceError::invalid(format!("readout mode {m} unknown")));
            }
            self.core.drv.0.set_readout_mode(m).await?;
        }
        if let Some(u) = cfg.usb_limit {
            self.core.drv.0.set_usb_limit(u).await?;
        }
        if let Some(on) = cfg.dew_heater_on {
            self.core.drv.0.set_dew_heater(on).await?;
        }
        if let Some(on) = cfg.cooler_on {
            self.set_cooler(on).await?;
        }
        let _ = self.core.refresh().await;
        Ok(())
    }

    fn with_rules(&self, mut frame: RawFrame) -> RawFrame {
        if let Some(sensor_type) = self.rules.sensor_type {
            frame.sensor_type = sensor_type;
        }
        frame
    }

    /// Switch the cooler. Switching it off ends a running ramp.
    async fn set_cooler(&mut self, on: bool) -> DeviceResult<()> {
        self.core.require_connected()?;
        if !on {
            self.end_ramp(Err(DeviceError::cancelled())).await;
        }
        self.core.drv.0.set_cooler(on).await
    }

    async fn expose(
        &mut self,
        req: ExposureRequest,
        ct: CancellationToken,
        rx: &mut mpsc::Receiver<CameraCmd>,
    ) -> DeviceResult<RawFrame> {
        self.core.require_connected()?;
        check_duration(&self.caps()?, req.duration, req.light)?;
        if ct.is_cancelled() {
            return Err(DeviceError::cancelled());
        }
        self.core.drv.0.start_exposure(&req).await?;
        let started_at = self.core.ctx.clock.now();
        let ends_at = started_at.checked_add(req.duration).unwrap_or(started_at);
        let progress = ExposureProgress {
            started_at,
            duration: req.duration,
            ends_at,
        };
        self.core.overlay = Some(Box::new(move |s: &mut CameraStatus| {
            s.state = CameraActivity::Exposing;
            s.exposure = Some(progress.clone());
        }));
        let _ = self.core.refresh().await;

        let mut interrupt = None;
        let result = self
            .expose_inner(req.duration, &ct, rx, &mut interrupt)
            .await;
        self.core.overlay = None;
        let _ = self.core.refresh().await;
        if let Some(i) = interrupt {
            self.core.settle(i).await;
        }
        result
    }

    async fn expose_inner(
        &mut self,
        duration: Duration,
        ct: &CancellationToken,
        rx: &mut mpsc::Receiver<CameraCmd>,
        interrupt: &mut Option<Interrupt>,
    ) -> DeviceResult<RawFrame> {
        let started = tokio::time::Instant::now();
        let end = started + duration;
        // Some cameras take a dark frame of the same length after a long exposure.
        let deadline = started + duration * 2 + self.rules.patience.unwrap_or(IMAGE_GRACE);
        let busy = self.core.ctx.busy_interval();
        let mut status_failed = false;
        loop {
            let wait = end
                .saturating_duration_since(tokio::time::Instant::now())
                .min(busy);
            let wait = if wait.is_zero() {
                Duration::from_millis(5).min(busy)
            } else {
                wait
            };
            match self.step_beside_exposure(rx, ct, wait).await {
                Ok(_) => {}
                Err(StepEnd::Int(i)) => {
                    let _ = self.core.drv.0.abort_exposure().await;
                    *interrupt = Some(i);
                    return Err(DeviceError::cancelled());
                }
                Err(StepEnd::Dev(e)) if e.kind == ErrorKind::Disconnected => return Err(e),
                Err(StepEnd::Dev(e)) if e.kind == ErrorKind::NotConnected => {
                    let _ = self.core.drv.0.abort_exposure().await;
                    return Err(e);
                }
                // The sensor integrates all the same.
                Err(StepEnd::Dev(error)) => {
                    if !std::mem::replace(&mut status_failed, true) {
                        tracing::warn!(%error, "cannot read the camera status while exposing");
                    }
                }
            }
            let now = tokio::time::Instant::now();
            if now >= end && self.core.drv.0.image_ready().await? {
                break;
            }
            if now >= deadline {
                let _ = self.core.drv.0.abort_exposure().await;
                return Err(DeviceError::new(
                    ErrorKind::Timeout,
                    "the camera did not deliver the image in time",
                ));
            }
        }
        self.core.overlay = Some(Box::new(|s: &mut CameraStatus| {
            s.state = CameraActivity::Reading;
            s.exposure = None;
        }));
        let _ = self.core.refresh().await;
        let pool = self.core.ctx.frame_pool.clone();
        let result = tokio::select! {
            biased;
            () = ct.cancelled() => Err(Interrupt::Cancelled),
            () = self.core.ctx.shutdown.cancelled() => Err(Interrupt::Shutdown),
            result = self.core.drv.0.download(&pool) => Ok(result),
        };
        match result {
            Ok(frame) => frame.map(|frame| self.with_rules(frame)),
            Err(reason) => {
                let _ = self.core.drv.0.abort_exposure().await;
                *interrupt = Some(reason);
                Err(DeviceError::cancelled())
            }
        }
    }

    async fn stream(
        &mut self,
        req: StreamRequest,
        frames: FrameSink,
        ct: CancellationToken,
        rx: &mut mpsc::Receiver<CameraCmd>,
    ) -> DeviceResult<()> {
        self.core.require_connected()?;
        let caps = self.caps()?;
        check_duration(&caps, req.duration, true)?;
        let before = self.core.status();
        let bin = req
            .binning
            .or(before.as_ref().map(|status| status.binning))
            .unwrap_or(1)
            .max(1);
        if let Some(sub) = req.subframe {
            let inside = |start: u32, size: u32, all: u32| {
                size > 0
                    && start
                        .checked_add(size)
                        .is_some_and(|end| end <= all / u32::from(bin))
            };
            if !inside(sub.x, sub.width, caps.width) || !inside(sub.y, sub.height, caps.height) {
                return Err(DeviceError::invalid("sub-frame outside the sensor"));
            }
            if !caps.can_subframe {
                return Err(DeviceError::not_supported("sub-frame"));
            }
        }
        if ct.is_cancelled() {
            return Err(DeviceError::cancelled());
        }
        self.configure(CameraConfig {
            gain: req.gain,
            offset: req.offset,
            usb_limit: req.usb_limit,
            binning: req.binning,
            ..CameraConfig::default()
        })
        .await?;

        let mut interrupt = None;
        let result = match self.core.drv.0.start_stream(&req).await {
            Ok(()) => {
                let result = self
                    .stream_video(&req, &frames, &ct, rx, &mut interrupt)
                    .await;
                // The SDKs forget their count when the video mode ends.
                self.count_sdk_losses(&frames).await;
                let stopped = self.core.drv.0.stop_stream().await;
                result.and(stopped)
            }
            Err(e) if e.kind == ErrorKind::NotSupported => {
                self.stream_singles(&req, &frames, &ct, rx, &mut interrupt)
                    .await
            }
            Err(e) => Err(e),
        };
        // The next exposure expects the camera as it was.
        if let Some(before) = before
            && self.core.connected()
        {
            let restore = CameraConfig {
                gain: req.gain.and(before.gain),
                offset: req.offset.and(before.offset),
                usb_limit: req.usb_limit.and(before.usb_limit),
                binning: req.binning.and(Some(before.binning.max(1))),
                ..CameraConfig::default()
            };
            if let Err(error) = self.configure(restore).await {
                tracing::warn!(%error, "cannot restore the camera after a stream");
            }
        }
        self.core.overlay = None;
        let _ = self.core.refresh().await;
        if let Some(i) = interrupt {
            self.core.settle(i).await;
        }
        result
    }

    fn show_streaming(&mut self) {
        self.core.overlay = Some(Box::new(|s: &mut CameraStatus| {
            s.state = CameraActivity::Exposing;
        }));
    }

    /// The video mode of the driver.
    async fn stream_video(
        &mut self,
        req: &StreamRequest,
        frames: &FrameSink,
        ct: &CancellationToken,
        rx: &mut mpsc::Receiver<CameraCmd>,
        interrupt: &mut Option<Interrupt>,
    ) -> DeviceResult<()> {
        enum Next {
            Frame(DeviceResult<RawFrame>),
            Cmd(Option<CameraCmd>),
            Late,
        }
        self.show_streaming();
        let pool = self.core.ctx.frame_pool.clone();
        let _ = self.core.refresh().await;
        let mut status_at = Instant::now() + STREAM_STATUS;
        // A camera that sends nothing for this long has a problem.
        let patience = req.duration * 2 + Duration::from_secs(10);
        loop {
            let next = tokio::select! {
                biased;
                () = ct.cancelled() => {
                    *interrupt = Some(Interrupt::Cancelled);
                    return Err(DeviceError::cancelled());
                }
                () = self.core.ctx.shutdown.cancelled() => {
                    *interrupt = Some(Interrupt::Shutdown);
                    return Err(DeviceError::cancelled());
                }
                cmd = rx.recv() => Next::Cmd(cmd),
                frame = self.core.drv.0.next_stream_frame(&pool) => Next::Frame(frame),
                () = tokio::time::sleep(patience) => Next::Late,
            };
            match next {
                Next::Frame(frame) => {
                    if !frames.hand_over(self.with_rules(frame?)) {
                        return Ok(());
                    }
                }
                Next::Late => {
                    return Err(DeviceError::new(
                        ErrorKind::Timeout,
                        "the camera sends no frames",
                    ));
                }
                Next::Cmd(None) => {
                    *interrupt = Some(Interrupt::Shutdown);
                    return Err(DeviceError::cancelled());
                }
                Next::Cmd(Some(cmd)) => {
                    if let Some(other) = self.serve_beside_exposure(cmd).await {
                        match other.into_interrupt() {
                            Ok(i) => {
                                *interrupt = Some(i);
                                return Err(DeviceError::cancelled());
                            }
                            Err(other) => other.reject_busy(),
                        }
                    }
                }
            }
            if Instant::now() >= status_at {
                self.advance_ramp().await;
                self.count_sdk_losses(frames).await;
                self.core.refresh().await?;
                status_at = Instant::now() + STREAM_STATUS;
            }
        }
    }

    async fn count_sdk_losses(&mut self, frames: &FrameSink) {
        // A camera that is gone cannot tell; the stream already ends with its error.
        if let Ok(total) = self.core.drv.0.stream_lost().await {
            frames.lost_in_sdk(total);
        }
    }

    /// One exposure after the other, for drivers without video mode.
    async fn stream_singles(
        &mut self,
        req: &StreamRequest,
        frames: &FrameSink,
        ct: &CancellationToken,
        rx: &mut mpsc::Receiver<CameraCmd>,
        interrupt: &mut Option<Interrupt>,
    ) -> DeviceResult<()> {
        let single = ExposureRequest {
            duration: req.duration,
            light: true,
            subframe: req.subframe,
        };
        loop {
            self.show_streaming();
            self.core.drv.0.start_exposure(&single).await?;
            let frame = self.expose_inner(req.duration, ct, rx, interrupt).await?;
            if !frames.hand_over(frame) {
                return Ok(());
            }
        }
    }

    /// Like [`Core::step`], but an ST4 pulse that arrives while an exposure runs is carried out
    /// at once instead of being rejected as busy: guiding must be able to correct while the
    /// guide camera integrates. The pulse delays the exposure bookkeeping by its duration only;
    /// the sensor keeps integrating. Cooling also starts and goes on during an exposure.
    async fn step_beside_exposure(
        &mut self,
        rx: &mut mpsc::Receiver<CameraCmd>,
        ct: &CancellationToken,
        wait: Duration,
    ) -> Result<CameraStatus, StepEnd> {
        let deadline = tokio::time::Instant::now() + wait;
        loop {
            let cmd = tokio::select! {
                biased;
                () = ct.cancelled() => return Err(StepEnd::Int(Interrupt::Cancelled)),
                () = self.core.ctx.shutdown.cancelled() => {
                    return Err(StepEnd::Int(Interrupt::Shutdown));
                }
                () = tokio::time::sleep_until(deadline) => break,
                cmd = rx.recv() => cmd,
            };
            match cmd {
                None => return Err(StepEnd::Int(Interrupt::Shutdown)),
                Some(cmd) => {
                    if let Some(other) = self.serve_beside_exposure(cmd).await {
                        match other.into_interrupt() {
                            Ok(i) => return Err(StepEnd::Int(i)),
                            Err(other) => other.reject_busy(),
                        }
                    }
                }
            }
        }
        self.advance_ramp().await;
        self.core.refresh().await.map_err(StepEnd::Dev)
    }

    /// Start a temperature ramp. It runs beside exposures: [`Self::advance_ramp`] moves the set
    /// point from the poll and from the status steps of an exposure.
    async fn start_ramp(&mut self, ramp: Ramp) {
        // A cancelled ramp makes room at once for the one that replaces it.
        if self.ramp.as_ref().is_some_and(|old| old.ct.is_cancelled()) {
            self.end_ramp(Err(DeviceError::cancelled())).await;
        }
        if self.ramp.is_some() {
            let _ = ramp.reply.send(Err(busy()));
            return;
        }
        let ready = async {
            self.core.require_connected()?;
            if !self.caps()?.can_set_temperature {
                return Err(DeviceError::not_supported("cooling"));
            }
            if ramp.cooling {
                self.core.drv.0.set_cooler(true).await?;
            }
            Ok(())
        }
        .await;
        if let Err(error) = ready {
            let _ = ramp.reply.send(Err(error));
            return;
        }
        let clock = &self.core.ctx.clock;
        *self.shown_ramp.lock() = Some(TemperatureRamp {
            active: true,
            target_c: Some(ramp.target_c),
            ends_at: Some(
                clock
                    .now()
                    .checked_add(ramp.duration)
                    .unwrap_or_else(|_| clock.now()),
            ),
        });
        self.ramp = Some(ramp);
        self.advance_ramp().await;
        if self.ramp.is_some() {
            let _ = self.core.refresh().await;
        }
    }

    /// Move the set point of a running ramp and finish the ramp at its end.
    async fn advance_ramp(&mut self) {
        let Some(ramp) = &self.ramp else { return };
        if ramp.ct.is_cancelled() || !self.core.connected() {
            self.end_ramp(Err(DeviceError::cancelled())).await;
            return;
        }
        let part = if ramp.duration.is_zero() {
            1.0
        } else {
            (ramp.began.elapsed().as_secs_f64() / ramp.duration.as_secs_f64()).min(1.0)
        };
        let set_point = ramp.start_c + (ramp.target_c - ramp.start_c) * part;
        let cooling = ramp.cooling;
        if let Err(error) = self.core.drv.0.set_target_temperature(set_point).await {
            self.end_ramp(Err(error)).await;
        } else if part >= 1.0 {
            if !cooling {
                let _ = self.core.drv.0.set_cooler(false).await;
            }
            self.end_ramp(Ok(())).await;
        }
    }

    async fn end_ramp(&mut self, result: DeviceResult<()>) {
        let Some(ramp) = self.ramp.take() else { return };
        *self.shown_ramp.lock() = None;
        if self.core.connected() {
            let _ = self.core.refresh().await;
        }
        let _ = ramp.reply.send(result);
    }

    /// Commands that an exposure does not have to wait for. Returns every other command.
    async fn serve_beside_exposure(&mut self, cmd: CameraCmd) -> Option<CameraCmd> {
        match cmd {
            CameraCmd::PulseGuide {
                direction,
                duration,
                ct,
                reply,
            } => {
                let r = self.pulse_guide(direction, duration, ct).await;
                let _ = reply.send(r);
                None
            }
            CameraCmd::Ramp(ramp) => {
                self.start_ramp(ramp).await;
                None
            }
            other => Some(other),
        }
    }

    async fn pulse_guide(
        &mut self,
        direction: GuideDirection,
        duration: Duration,
        ct: CancellationToken,
    ) -> DeviceResult<()> {
        self.core.require_connected()?;
        tokio::select! {
            r = self.core.drv.0.pulse_guide(direction, duration) => r,
            () = ct.cancelled() => Err(DeviceError::cancelled()),
        }
    }
}

/// The minimum counts for light frames only: a bias or dark frame may be shorter, down to zero.
fn check_duration(caps: &CameraCaps, duration: Duration, light: bool) -> DeviceResult<()> {
    let secs = duration.as_secs_f64();
    if (light && secs < caps.exposure_min_s)
        || (caps.exposure_max_s > 0.0 && secs > caps.exposure_max_s)
    {
        return Err(DeviceError::invalid(format!(
            "exposure {secs} s outside {}..{} s",
            caps.exposure_min_s, caps.exposure_max_s
        )));
    }
    Ok(())
}

impl<D: CameraDriver> Actor for CameraActor<D> {
    type Cmd = CameraCmd;

    async fn handle(&mut self, cmd: CameraCmd, rx: &mut mpsc::Receiver<CameraCmd>) {
        match cmd {
            CameraCmd::Common(c) => self.core.common(c).await,
            CameraCmd::Configure { cfg, reply } => {
                let r = self.configure(cfg).await;
                let _ = reply.send(r);
            }
            CameraCmd::Expose { req, ct, reply } => {
                let r = self.expose(req, ct, rx).await;
                let _ = reply.send(r);
            }
            CameraCmd::Stream {
                req,
                frames,
                ct,
                reply,
            } => {
                let r = self.stream(req, frames, ct, rx).await;
                let _ = reply.send(r);
            }
            CameraCmd::Ramp(ramp) => self.start_ramp(ramp).await,
            CameraCmd::SetCooler { on, reply } => {
                let r = self.set_cooler(on).await;
                let _ = self.core.refresh().await;
                let _ = reply.send(r);
            }
            CameraCmd::Abort { reply } => {
                let _ = reply.send(Err(DeviceError::new(
                    ErrorKind::Conflict,
                    "camera is not exposing",
                )));
            }
            CameraCmd::PulseGuide {
                direction,
                duration,
                ct,
                reply,
            } => {
                let r = self.pulse_guide(direction, duration, ct).await;
                let _ = reply.send(r);
            }
        }
        if !self.core.connected() {
            self.end_ramp(Err(DeviceError::cancelled())).await;
        }
    }

    async fn poll(&mut self) {
        self.advance_ramp().await;
        if self.core.connected() {
            let _ = self.core.refresh().await;
        }
    }

    fn stopping(&self) -> bool {
        self.core.stop
    }

    async fn shutdown(&mut self) {
        self.core
            .disconnect(crate::descriptor::DisconnectReason::Shutdown)
            .await;
    }
}
