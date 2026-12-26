// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Field rotator actor.

use ferrosky_core::CancellationToken;
use ferrosky_core::error::{DeviceError, DeviceResult};
use tokio::sync::mpsc;

use super::core::{
    ActorCmd, ActorCtx, CommandDriver, CommonCmd, Core, Interrupt, MotionDriver, Reply,
    spawn_device,
};
use crate::handle::RotatorHandle;
use crate::traits::rotator::{RotatorDriver, RotatorWrap};

/// Commands of the rotator actor.
#[doc(hidden)]
pub enum RotatorCmd {
    Common(CommonCmd),
    Move {
        angle_deg: f64,
        mechanical: bool,
        ct: CancellationToken,
        reply: Reply<()>,
    },
    Sync {
        angle_deg: f64,
        reply: Reply<()>,
    },
    Halt {
        reply: Reply<()>,
    },
    Reverse {
        reversed: bool,
        reply: Reply<()>,
    },
}

impl From<CommonCmd> for RotatorCmd {
    fn from(cmd: CommonCmd) -> Self {
        Self::Common(cmd)
    }
}

impl ActorCmd for RotatorCmd {
    fn reject_busy(self) {
        match self {
            Self::Common(cmd) => cmd.reject_busy(),
            Self::Move { reply, .. }
            | Self::Sync { reply, .. }
            | Self::Halt { reply }
            | Self::Reverse { reply, .. } => {
                let _ = reply.send(Err(DeviceError::busy("rotator is moving")));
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

/// Spawn a rotator actor on the current Tokio runtime.
pub fn spawn_rotator<D: RotatorDriver>(driver: D, ctx: ActorCtx) -> RotatorHandle {
    RotatorHandle::from(spawn_device(RotatorWrap(driver), ctx))
}

fn validate_angle(angle_deg: f64) -> DeviceResult<()> {
    if (0.0..360.0).contains(&angle_deg) {
        Ok(())
    } else {
        Err(DeviceError::invalid(
            "rotator angle must be in [0, 360) degrees",
        ))
    }
}

async fn rotate<D: RotatorDriver>(
    core: &mut Core<RotatorWrap<D>>,
    angle_deg: f64,
    mechanical: bool,
    ct: &CancellationToken,
    rx: &mut mpsc::Receiver<RotatorCmd>,
) -> DeviceResult<()> {
    core.require_capability(
        |caps| {
            if mechanical {
                caps.can_move_mechanical
            } else {
                caps.can_move
            }
        },
        if mechanical {
            "mechanical rotation"
        } else {
            "logical rotation"
        },
    )?;
    validate_angle(angle_deg)?;
    if ct.is_cancelled() {
        return Err(DeviceError::cancelled());
    }
    let started = if mechanical {
        core.drv.0.move_mechanical(angle_deg).await
    } else {
        core.drv.0.move_to(angle_deg).await
    };
    if let Err(error) = started {
        core.report_error(&error).await;
        return Err(error);
    }
    let can_halt = core.caps().is_some_and(|caps| caps.can_halt);
    core.wait_for_motion(rx, ct, can_halt, |status| Ok(!status.moving))
        .await
}

async fn sync<D: RotatorDriver>(
    core: &mut Core<RotatorWrap<D>>,
    angle_deg: f64,
) -> DeviceResult<()> {
    core.require_capability(|caps| caps.can_sync, "rotator sync")?;
    validate_angle(angle_deg)?;
    let result = core.drv.0.sync(angle_deg).await;
    core.finish_command(result).await
}

async fn halt<D: RotatorDriver>(core: &mut Core<RotatorWrap<D>>) -> DeviceResult<()> {
    core.require_capability(|caps| caps.can_halt, "rotator halt")?;
    let result = core.drv.0.halt().await;
    core.finish_command(result).await
}

async fn reverse<D: RotatorDriver>(
    core: &mut Core<RotatorWrap<D>>,
    reversed: bool,
) -> DeviceResult<()> {
    core.require_capability(|caps| caps.can_reverse, "rotator reverse")?;
    let result = core.drv.0.set_reverse(reversed).await;
    core.finish_command(result).await
}

impl<D: RotatorDriver> MotionDriver for RotatorWrap<D> {
    async fn halt_motion(&mut self) -> DeviceResult<()> {
        self.0.halt().await
    }
}

impl<D: RotatorDriver> CommandDriver for RotatorWrap<D> {
    type Cmd = RotatorCmd;

    async fn handle_command(
        core: &mut Core<Self>,
        cmd: Self::Cmd,
        rx: &mut mpsc::Receiver<Self::Cmd>,
    ) {
        match cmd {
            RotatorCmd::Common(cmd) => core.common(cmd).await,
            RotatorCmd::Move {
                angle_deg,
                mechanical,
                ct,
                reply,
            } => {
                let _ = reply.send(rotate(core, angle_deg, mechanical, &ct, rx).await);
            }
            RotatorCmd::Sync { angle_deg, reply } => {
                let _ = reply.send(sync(core, angle_deg).await);
            }
            RotatorCmd::Halt { reply } => {
                let _ = reply.send(halt(core).await);
            }
            RotatorCmd::Reverse { reversed, reply } => {
                let _ = reply.send(reverse(core, reversed).await);
            }
        }
    }
}
