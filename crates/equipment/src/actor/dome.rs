// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Observatory dome actor.

use ferrosky_core::CancellationToken;
use ferrosky_core::error::{DeviceError, DeviceResult};
use tokio::sync::mpsc;

use super::core::{
    ActorCmd, ActorCtx, CommandDriver, CommonCmd, Core, Interrupt, MotionDriver, Reply,
    spawn_device,
};
use ferrosky_core::error::ErrorKind;

use crate::handle::DomeHandle;
use crate::state::{DomeStatus, ShutterState};
use crate::traits::dome::{DomeDriver, DomeWrap};

/// Commands of the dome actor.
#[doc(hidden)]
pub enum DomeCmd {
    Common(CommonCmd),
    Move {
        motion: DomeMotion,
        ct: CancellationToken,
        reply: Reply<()>,
    },
    Sync {
        azimuth_deg: f64,
        reply: Reply<()>,
    },
    Halt {
        reply: Reply<()>,
    },
}

/// An asynchronous dome command.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub enum DomeMotion {
    Shutter(bool),
    Slew(f64),
    Park,
    Home,
}

impl From<CommonCmd> for DomeCmd {
    fn from(cmd: CommonCmd) -> Self {
        Self::Common(cmd)
    }
}

impl ActorCmd for DomeCmd {
    fn reject_busy(self) {
        match self {
            Self::Common(cmd) => cmd.reject_busy(),
            Self::Move { reply, .. } | Self::Sync { reply, .. } | Self::Halt { reply } => {
                let _ = reply.send(Err(DeviceError::busy("dome is moving")));
            }
        }
    }

    fn into_interrupt(self) -> Result<Interrupt, Self> {
        match self {
            Self::Common(cmd) => cmd.into_interrupt().map_err(Self::Common),
            Self::Halt { reply } => Ok(Interrupt::Abort(reply)),
            other => Err(other),
        }
    }
}

/// Spawn a dome actor on the current Tokio runtime.
pub fn spawn_dome<D: DomeDriver>(driver: D, ctx: ActorCtx) -> DomeHandle {
    DomeHandle::from(spawn_device(DomeWrap(driver), ctx))
}

fn validate_azimuth(azimuth_deg: f64) -> DeviceResult<()> {
    if (0.0..360.0).contains(&azimuth_deg) {
        Ok(())
    } else {
        Err(DeviceError::invalid(
            "dome azimuth must be in [0, 360) degrees",
        ))
    }
}

impl DomeMotion {
    fn done(self, status: &DomeStatus) -> DeviceResult<bool> {
        match self {
            Self::Shutter(open) => match status.shutter {
                Some(ShutterState::Open) if open => Ok(true),
                Some(ShutterState::Closed) if !open => Ok(true),
                Some(ShutterState::Opening | ShutterState::Closing) => Ok(false),
                _ => Err(DeviceError::new(
                    ErrorKind::Driver,
                    "dome shutter did not reach its target",
                )),
            },
            Self::Slew(_) => Ok(!status.slewing),
            Self::Park if status.at_park == Some(true) => Ok(true),
            Self::Home if status.at_home == Some(true) => Ok(true),
            Self::Park | Self::Home if status.slewing => Ok(false),
            Self::Park => Err(DeviceError::new(
                ErrorKind::Driver,
                "dome did not reach park",
            )),
            Self::Home => Err(DeviceError::new(
                ErrorKind::Driver,
                "dome did not reach home",
            )),
        }
    }

    fn validate<D: DomeDriver>(self, core: &Core<DomeWrap<D>>) -> DeviceResult<()> {
        match self {
            Self::Shutter(_) => {
                core.require_capability(|caps| caps.can_set_shutter, "dome shutter")
            }
            Self::Slew(azimuth_deg) => {
                core.require_capability(|caps| caps.can_slew, "dome slew")?;
                validate_azimuth(azimuth_deg)
            }
            Self::Park => core.require_capability(|caps| caps.can_park, "dome park"),
            Self::Home => core.require_capability(|caps| caps.can_find_home, "dome home"),
        }
    }

    async fn start<D: DomeDriver>(self, driver: &mut D) -> DeviceResult<()> {
        match self {
            Self::Shutter(true) => driver.open_shutter().await,
            Self::Shutter(false) => driver.close_shutter().await,
            Self::Slew(azimuth_deg) => driver.slew_to(azimuth_deg).await,
            Self::Park => driver.park().await,
            Self::Home => driver.find_home().await,
        }
    }
}

async fn move_dome<D: DomeDriver>(
    core: &mut Core<DomeWrap<D>>,
    motion: DomeMotion,
    ct: &CancellationToken,
    rx: &mut mpsc::Receiver<DomeCmd>,
) -> DeviceResult<()> {
    motion.validate(core)?;
    if ct.is_cancelled() {
        return Err(DeviceError::cancelled());
    }
    if let Err(error) = motion.start(&mut core.drv.0).await {
        core.report_error(&error).await;
        return Err(error);
    }
    let can_halt = core.caps().is_some_and(|caps| caps.can_halt);
    core.wait_for_motion(rx, ct, can_halt, |status| motion.done(status))
        .await
}

async fn sync<D: DomeDriver>(core: &mut Core<DomeWrap<D>>, azimuth_deg: f64) -> DeviceResult<()> {
    core.require_capability(|caps| caps.can_sync, "dome sync")?;
    validate_azimuth(azimuth_deg)?;
    let result = core.drv.0.sync(azimuth_deg).await;
    core.finish_command(result).await
}

async fn halt<D: DomeDriver>(core: &mut Core<DomeWrap<D>>) -> DeviceResult<()> {
    core.require_capability(|caps| caps.can_halt, "dome halt")?;
    let result = core.drv.0.halt().await;
    core.finish_command(result).await
}

impl<D: DomeDriver> MotionDriver for DomeWrap<D> {
    async fn halt_motion(&mut self) -> DeviceResult<()> {
        self.0.halt().await
    }
}

impl<D: DomeDriver> CommandDriver for DomeWrap<D> {
    type Cmd = DomeCmd;

    async fn handle_command(
        core: &mut Core<Self>,
        cmd: Self::Cmd,
        rx: &mut mpsc::Receiver<Self::Cmd>,
    ) {
        match cmd {
            DomeCmd::Common(cmd) => core.common(cmd).await,
            DomeCmd::Move { motion, ct, reply } => {
                let _ = reply.send(move_dome(core, motion, &ct, rx).await);
            }
            DomeCmd::Sync { azimuth_deg, reply } => {
                let _ = reply.send(sync(core, azimuth_deg).await);
            }
            DomeCmd::Halt { reply } => {
                let _ = reply.send(halt(core).await);
            }
        }
    }
}
