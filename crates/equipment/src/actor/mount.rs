// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Mount actor.

use std::sync::Arc;
use std::time::Duration;

use ferrosky_core::CancellationToken;
use ferrosky_core::coords::{Equatorial, Horizontal, PierSide, Site};
use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use tokio::sync::{mpsc, watch};

use super::core::{
    Actor, ActorCmd, ActorCtx, CommonCmd, Core, Interrupt, Reply, StepEnd, spawn_actor,
};
use crate::event::{EquipmentEvent, SlewTarget};
use crate::handle::MountHandle;
use crate::state::{MountStatus, TrackingMode, TrackingOffset};
use crate::traits::mount::{GuideDirection, MountAxis, MountDriver, MountWrap};

/// How long a park waits for `AtPark` after the mount stopped slewing.
const PARK_FLAG_GRACE: Duration = Duration::from_secs(10);

/// A slew further than this from where the mount points goes to another object, which the
/// rate of a comet or asteroid does not fit.
const OFFSET_KEPT_WITHIN_DEG: f64 = 1.0;

/// Commands of the mount actor.
#[doc(hidden)]
pub enum MountCmd {
    Common(CommonCmd),
    Slew {
        target: SlewTarget,
        ct: CancellationToken,
        reply: Reply<()>,
    },
    Sync {
        target: Equatorial,
        reply: Reply<()>,
    },
    /// Set the mount's clock to the daemon clock.
    SetClock {
        reply: Reply<()>,
    },
    SetSite {
        site: Site,
        reply: Reply<()>,
    },
    Park {
        ct: CancellationToken,
        reply: Reply<()>,
    },
    Unpark {
        reply: Reply<()>,
    },
    FindHome {
        ct: CancellationToken,
        reply: Reply<()>,
    },
    SetParkPosition {
        reply: Reply<()>,
    },
    Flip {
        ct: CancellationToken,
        reply: Reply<bool>,
    },
    Stop {
        reply: Reply<()>,
    },
    SetTracking {
        mode: TrackingMode,
        reply: Reply<()>,
    },
    SetTrackingOffset {
        ra_arcsec_per_s: f64,
        dec_arcsec_per_s: f64,
        reply: Reply<()>,
    },
    PulseGuide {
        direction: GuideDirection,
        duration: Duration,
        ct: CancellationToken,
        /// Answer before the post-pulse status refresh instead of after it.
        lean: bool,
        reply: Reply<()>,
    },
    MoveAxis {
        axis: MountAxis,
        rate_deg_s: f64,
        reply: Reply<()>,
    },
}

impl From<CommonCmd> for MountCmd {
    fn from(c: CommonCmd) -> Self {
        Self::Common(c)
    }
}

fn busy() -> DeviceError {
    DeviceError::busy("mount is busy with another operation")
}

impl MountCmd {
    /// Answer a write command with `error` instead of running it. Common commands (connect,
    /// disconnect, refresh) are returned unchanged.
    fn refuse_write(self, error: impl Fn() -> DeviceError) -> Option<Self> {
        match self {
            Self::Common(_) => Some(self),
            Self::Flip { reply, .. } => {
                let _ = reply.send(Err(error()));
                None
            }
            Self::Slew { reply, .. }
            | Self::Sync { reply, .. }
            | Self::SetClock { reply }
            | Self::SetSite { reply, .. }
            | Self::Park { reply, .. }
            | Self::Unpark { reply }
            | Self::FindHome { reply, .. }
            | Self::SetParkPosition { reply }
            | Self::Stop { reply }
            | Self::SetTracking { reply, .. }
            | Self::SetTrackingOffset { reply, .. }
            | Self::PulseGuide { reply, .. }
            | Self::MoveAxis { reply, .. } => {
                let _ = reply.send(Err(error()));
                None
            }
        }
    }
}

impl ActorCmd for MountCmd {
    fn reject_busy(self) {
        match self {
            Self::Common(c) => c.reject_busy(),
            Self::Flip { reply, .. } => {
                let _ = reply.send(Err(busy()));
            }
            Self::Slew { reply, .. }
            | Self::Sync { reply, .. }
            | Self::SetClock { reply }
            | Self::SetSite { reply, .. }
            | Self::Park { reply, .. }
            | Self::Unpark { reply }
            | Self::FindHome { reply, .. }
            | Self::SetParkPosition { reply }
            | Self::Stop { reply }
            | Self::SetTracking { reply, .. }
            | Self::SetTrackingOffset { reply, .. }
            | Self::PulseGuide { reply, .. }
            | Self::MoveAxis { reply, .. } => {
                let _ = reply.send(Err(busy()));
            }
        }
    }

    fn into_interrupt(self) -> Result<Interrupt, Self> {
        match self {
            Self::Stop { reply } => Ok(Interrupt::Abort(reply)),
            Self::Common(c) => c.into_interrupt().map_err(Self::Common),
            other => Err(other),
        }
    }
}

#[derive(Copy, Clone)]
enum Motion {
    Equ(Equatorial),
    AltAz(Horizontal),
    Park,
    Home,
    Flip(PierSide),
}

struct MountActor<D: MountDriver> {
    core: Core<MountWrap<D>>,
}

/// Spawn a mount actor on the current tokio runtime.
pub fn spawn_mount<D: MountDriver>(driver: D, ctx: ActorCtx) -> MountHandle {
    let (cmd_tx, cmd_rx) = mpsc::channel(32);
    let (state_tx, state_rx) =
        watch::channel(Core::<MountWrap<D>>::initial_state(ctx.descriptor.clone()));
    let state_tx = Arc::new(state_tx);
    let handle = MountHandle::new(cmd_tx, state_rx, ctx.kind, ctx.descriptor.clone())
        .with_stopper(driver.stopper());
    let clock = ctx.clock.clone();
    let conv = ctx.to_j2000.clone();
    let fix: Box<dyn Fn(&mut MountStatus) + Send> = Box::new(move |s| {
        let now = clock.now();
        if s.pointing_known {
            s.coordinates_j2000 = conv(s.coordinates, now);
        }
        s.clock_offset_s = s.utc.map(|utc| utc.duration_since(now).as_secs_f64());
    });
    let actor = MountActor {
        core: Core::new(MountWrap(driver), ctx.clone(), state_tx.clone(), Some(fix)),
    };
    spawn_actor(actor, cmd_rx, &ctx, state_tx);
    handle
}

impl<D: MountDriver> MountActor<D> {
    fn check_can_move(&self) -> DeviceResult<MountStatus> {
        self.core.require_connected()?;
        let st = self.core.status().ok_or_else(DeviceError::not_connected)?;
        if st.at_park {
            return Err(DeviceError::new(ErrorKind::Conflict, "mount is parked"));
        }
        Ok(st)
    }

    /// Stop a rate offset, when one is active. A failure leaves it visible in the status.
    async fn clear_tracking_offset(&mut self) -> DeviceResult<()> {
        if self
            .core
            .status()
            .is_none_or(|s| s.tracking_offset.is_none())
        {
            return Ok(());
        }
        let result = self
            .simple(async |d| d.set_tracking_offset(0.0, 0.0).await)
            .await;
        if let Err(error) = &result {
            tracing::warn!(%error, "the tracking rate offset could not be cleared");
        }
        result
    }

    async fn set_tracking_offset(&mut self, ra: f64, dec: f64) -> DeviceResult<()> {
        self.core.require_connected()?;
        if !self
            .core
            .caps()
            .is_some_and(|caps| caps.can_set_tracking_offset)
        {
            return Err(DeviceError::not_supported("a tracking rate offset"));
        }
        if TrackingOffset::new(ra, dec).is_some() {
            let status = self.check_can_move()?;
            // The offset is relative to sidereal, and only that rate takes it.
            if !status.tracking || status.tracking_mode != TrackingMode::Sidereal {
                self.set_tracking(TrackingMode::Sidereal).await?;
            }
        }
        self.simple(async |d| d.set_tracking_offset(ra, dec).await)
            .await
    }

    /// Whether `target` is another object than the one the mount points at.
    fn another_target(&self, target: &SlewTarget, status: &MountStatus) -> bool {
        let SlewTarget::Equatorial(target) = *target else {
            return true;
        };
        if !status.pointing_known {
            return true;
        }
        let target = (self.core.ctx.to_j2000)(target, self.core.ctx.clock.now());
        let here = status.coordinates_j2000;
        let cos = target.dec.rad().sin() * here.dec.rad().sin()
            + target.dec.rad().cos() * here.dec.rad().cos() * (target.ra - here.ra).rad().cos();
        cos.clamp(-1.0, 1.0).acos().to_degrees() > OFFSET_KEPT_WITHIN_DEG
    }

    async fn start(&mut self, m: Motion) -> DeviceResult<()> {
        if matches!(m, Motion::Park | Motion::Home) {
            let _ = self.clear_tracking_offset().await;
        }
        match m {
            Motion::Equ(e) => self.core.drv.0.slew_to(e).await,
            Motion::AltAz(h) => self.core.drv.0.slew_to_alt_az(h).await,
            Motion::Park => self.core.drv.0.park().await,
            Motion::Home => self.core.drv.0.find_home().await,
            Motion::Flip(side) => self.core.drv.0.set_pier_side(side).await,
        }
    }

    async fn stop_motion(&mut self) -> DeviceResult<()> {
        let parked = self.core.status().is_some_and(|status| status.at_park);
        self.simple(async |driver| {
            let mut status = driver.abort_slew().await;
            if !parked {
                for axis in [MountAxis::Primary, MountAxis::Secondary] {
                    if let Err(error) = driver.move_axis(axis, 0.0).await
                        && error.kind != ErrorKind::NotSupported
                    {
                        status = status.and(Err(error));
                    }
                }
            }
            status
        })
        .await
    }

    /// Start a motion and wait until the mount stops slewing.
    async fn motion(
        &mut self,
        m: Motion,
        ct: CancellationToken,
        rx: &mut mpsc::Receiver<MountCmd>,
    ) -> DeviceResult<()> {
        if ct.is_cancelled() {
            return Err(DeviceError::cancelled());
        }
        self.start(m).await?;
        let _ = self.core.refresh().await;
        let busy = self.core.ctx.busy_interval();
        loop {
            match self.core.step(rx, &ct, busy).await {
                Ok(st) if !st.slewing => return Ok(()),
                Ok(_) => {}
                Err(StepEnd::Int(Interrupt::Abort(reply))) => {
                    let _ = reply.send(self.stop_motion().await);
                    return Err(DeviceError::cancelled());
                }
                Err(StepEnd::Int(i)) => {
                    let _ = self.core.drv.0.abort_slew().await;
                    let _ = self.core.refresh().await;
                    self.core.settle(i).await;
                    return Err(DeviceError::cancelled());
                }
                Err(StepEnd::Dev(e)) => {
                    if e.kind != ErrorKind::Disconnected {
                        let _ = self.core.drv.0.abort_slew().await;
                    }
                    return Err(e);
                }
            }
        }
    }

    /// ASCOM and Alpaca mounts go to sky coordinates only while tracking and to a direction above
    /// the horizon only while not tracking, so switch it first as the target needs it.
    async fn set_tracking_for(
        &mut self,
        target: &SlewTarget,
        status: &MountStatus,
    ) -> DeviceResult<()> {
        let mode = match target {
            SlewTarget::Equatorial(_) if !status.tracking => TrackingMode::Sidereal,
            SlewTarget::AltAz(_) if status.tracking => TrackingMode::Stopped,
            _ => return Ok(()),
        };
        // A mount that cannot be switched decides itself what it accepts.
        if !self.core.caps().is_some_and(|caps| caps.can_set_tracking) {
            return Ok(());
        }
        self.set_tracking(mode).await
    }

    async fn set_tracking(&mut self, mode: TrackingMode) -> DeviceResult<()> {
        // Every change of the mode ends a rate offset, while the mount still takes the write.
        // Stopping must work even when the offset cannot be cleared.
        let cleared = self.clear_tracking_offset().await;
        let mut result = self.simple(async |d| d.set_tracking(mode).await).await;
        if mode != TrackingMode::Stopped {
            result = result.and(cleared);
        }
        if result.is_ok() {
            self.core.emit(EquipmentEvent::TrackingChanged {
                tracking: mode != TrackingMode::Stopped,
                mode,
            });
        }
        result
    }

    async fn slew(
        &mut self,
        target: SlewTarget,
        ct: CancellationToken,
        rx: &mut mpsc::Receiver<MountCmd>,
    ) -> DeviceResult<()> {
        let before = self.check_can_move()?;
        let m = match target {
            SlewTarget::Equatorial(e) => Motion::Equ(e),
            SlewTarget::AltAz(h) => Motion::AltAz(h),
        };
        if self.another_target(&target, &before) {
            let _ = self.clear_tracking_offset().await;
        }
        self.set_tracking_for(&target, &before).await?;
        self.core.emit(EquipmentEvent::SlewStarted { target });
        let r = self.motion(m, ct, rx).await;
        if r.is_ok() {
            let to = self
                .core
                .status()
                .map_or(before.coordinates, |s| s.coordinates);
            self.core.emit(EquipmentEvent::SlewFinished {
                from: before.coordinates,
                to,
            });
        }
        r
    }

    async fn park(
        &mut self,
        ct: CancellationToken,
        rx: &mut mpsc::Receiver<MountCmd>,
    ) -> DeviceResult<()> {
        self.core.require_connected()?;
        if self.core.status().is_some_and(|s| s.at_park) {
            return Ok(());
        }
        self.motion(Motion::Park, ct.clone(), rx).await?;
        self.await_park_flag(&ct, rx).await?;
        self.core.emit(EquipmentEvent::Parked);
        Ok(())
    }

    /// Some drivers (the ASCOM Sky Simulator among them) clear `Slewing` before they raise
    /// `AtPark`. Allow the flag to reach the snapshot before reporting completion.
    ///
    /// When the grace period ends without `AtPark` and the mount reports `CanPark`, the park is
    /// unconfirmed: a warning is logged and the park fails with `Conflict` instead of reporting
    /// `Parked`. Drivers without `CanPark` keep the plain completion after the grace period.
    /// The wait honours `ct` and the abort command like the motion itself.
    async fn await_park_flag(
        &mut self,
        ct: &CancellationToken,
        rx: &mut mpsc::Receiver<MountCmd>,
    ) -> DeviceResult<()> {
        let deadline = tokio::time::Instant::now() + PARK_FLAG_GRACE;
        let busy = self.core.ctx.busy_interval();
        while !self.core.status().is_some_and(|s| s.at_park) {
            if ct.is_cancelled() {
                return Err(DeviceError::cancelled());
            }
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                if self.core.caps().is_some_and(|c| c.can_park) {
                    tracing::warn!(
                        device = %self.core.ctx.descriptor.id,
                        grace_s = PARK_FLAG_GRACE.as_secs(),
                        "mount stopped slewing but never reported AtPark; park unconfirmed"
                    );
                    return Err(DeviceError::new(
                        ErrorKind::Conflict,
                        format!(
                            "park unconfirmed: the mount stopped moving but did not report AtPark within {} s",
                            PARK_FLAG_GRACE.as_secs()
                        ),
                    ));
                }
                break;
            }
            match self.core.step(rx, ct, busy.min(remaining)).await {
                Ok(_) => {}
                Err(StepEnd::Int(Interrupt::Abort(reply))) => {
                    let _ = reply.send(self.stop_motion().await);
                    return Err(DeviceError::cancelled());
                }
                Err(StepEnd::Int(i)) => {
                    self.core.settle(i).await;
                    return Err(DeviceError::cancelled());
                }
                Err(StepEnd::Dev(e)) => return Err(e),
            }
        }
        Ok(())
    }

    async fn find_home(
        &mut self,
        ct: CancellationToken,
        rx: &mut mpsc::Receiver<MountCmd>,
    ) -> DeviceResult<()> {
        self.check_can_move()?;
        self.motion(Motion::Home, ct, rx).await?;
        self.core.emit(EquipmentEvent::Homed);
        Ok(())
    }

    async fn flip(
        &mut self,
        ct: CancellationToken,
        rx: &mut mpsc::Receiver<MountCmd>,
    ) -> DeviceResult<bool> {
        let st = self.check_can_move()?;
        let wanted = match st.pier_side {
            PierSide::East => PierSide::West,
            PierSide::West => PierSide::East,
            PierSide::Unknown => {
                return Err(DeviceError::invalid("pier side unknown, cannot flip"));
            }
        };
        self.core.emit(EquipmentEvent::FlipStarted);
        self.motion(Motion::Flip(wanted), ct, rx).await?;
        self.core.emit(EquipmentEvent::FlipFinished);
        Ok(self.core.status().is_some_and(|s| s.pier_side == wanted))
    }

    async fn pulse(
        &mut self,
        direction: GuideDirection,
        duration: Duration,
        ct: &CancellationToken,
        lean: bool,
        reply: Reply<()>,
    ) {
        let r = match self.core.require_connected() {
            Ok(()) => {
                tokio::select! {
                    r = self.core.drv.0.pulse_guide(direction, duration) => r,
                    () = ct.cancelled() => Err(DeviceError::cancelled()),
                }
            }
            Err(e) => Err(e),
        };
        if lean {
            // The guider only needs to know the pulse has ended; the status read (a
            // dozen driver calls on ASCOM or Alpaca) follows after the reply.
            let _ = reply.send(r);
            let _ = self.core.refresh().await;
        } else {
            let _ = self.core.refresh().await;
            let _ = reply.send(r);
        }
    }

    async fn simple<F>(&mut self, f: F) -> DeviceResult<()>
    where
        F: AsyncFnOnce(&mut D) -> DeviceResult<()>,
    {
        self.core.require_connected()?;
        let r = f(&mut self.core.drv.0).await;
        let _ = self.core.refresh().await;
        r
    }
}

impl<D: MountDriver> Actor for MountActor<D> {
    type Cmd = MountCmd;

    async fn handle(&mut self, cmd: MountCmd, rx: &mut mpsc::Receiver<MountCmd>) {
        // A read-only mount (a mirrored `peer:mount`, or an Alpaca or INDI mount opened with
        // `readOnly`) refuses every write before the driver or the status checks see it.
        let cmd = if self.core.ctx.descriptor.read_only {
            match cmd.refuse_write(|| DeviceError::peer_read_only(None)) {
                Some(cmd) => cmd,
                None => return,
            }
        } else {
            cmd
        };
        match cmd {
            MountCmd::Common(c) => self.core.common(c).await,
            MountCmd::Slew { target, ct, reply } => {
                let r = self.slew(target, ct, rx).await;
                let _ = reply.send(r);
            }
            MountCmd::Sync { target, reply } => {
                let r = match self.check_can_move() {
                    Ok(_) => self.simple(async |d| d.sync(target).await).await,
                    Err(e) => Err(e),
                };
                let _ = reply.send(r);
            }
            MountCmd::SetClock { reply } => {
                let clock = self.core.ctx.clock.clone();
                // Read the clock last: a command waiting in the queue must not make it stale.
                let r = self.simple(async |d| d.set_utc(clock.now()).await).await;
                let _ = reply.send(r);
            }
            MountCmd::SetSite { site, reply } => {
                let r = self.simple(async |d| d.set_site(site).await).await;
                let _ = reply.send(r);
            }
            MountCmd::Park { ct, reply } => {
                let r = self.park(ct, rx).await;
                let _ = reply.send(r);
            }
            MountCmd::Unpark { reply } => {
                let r = self.simple(async |d| d.unpark().await).await;
                if r.is_ok() {
                    self.core.emit(EquipmentEvent::Unparked);
                }
                let _ = reply.send(r);
            }
            MountCmd::FindHome { ct, reply } => {
                let r = self.find_home(ct, rx).await;
                let _ = reply.send(r);
            }
            MountCmd::SetParkPosition { reply } => {
                let r = self.simple(async |d| d.set_park_position().await).await;
                let _ = reply.send(r);
            }
            MountCmd::Flip { ct, reply } => {
                let r = self.flip(ct, rx).await;
                let _ = reply.send(r);
            }
            MountCmd::Stop { reply } => {
                let r = self.stop_motion().await;
                let _ = reply.send(r);
            }
            MountCmd::SetTracking { mode, reply } => {
                let _ = reply.send(self.set_tracking(mode).await);
            }
            MountCmd::SetTrackingOffset {
                ra_arcsec_per_s,
                dec_arcsec_per_s,
                reply,
            } => {
                let r = self
                    .set_tracking_offset(ra_arcsec_per_s, dec_arcsec_per_s)
                    .await;
                let _ = reply.send(r);
            }
            MountCmd::PulseGuide {
                direction,
                duration,
                ct,
                lean,
                reply,
            } => self.pulse(direction, duration, &ct, lean, reply).await,
            MountCmd::MoveAxis {
                axis,
                rate_deg_s,
                reply,
            } => {
                let r = self
                    .simple(async |d| d.move_axis(axis, rate_deg_s).await)
                    .await;
                let _ = reply.send(r);
            }
        }
    }

    async fn poll(&mut self) {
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
