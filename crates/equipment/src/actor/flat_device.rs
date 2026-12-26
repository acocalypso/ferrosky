// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Flat device actor.

use ferrosky_core::CancellationToken;
use ferrosky_core::error::{DeviceError, DeviceResult};
use tokio::sync::mpsc;

use super::core::{
    ActorCmd, ActorCtx, CommandDriver, CommonCmd, Core, Interrupt, MotionDriver, Reply,
    spawn_device,
};
use ferrosky_core::error::ErrorKind;

use crate::handle::FlatDeviceHandle;
use crate::state::CoverState;
use crate::traits::flat_device::{FlatDeviceDriver, FlatDeviceWrap};

/// Commands of the flat device actor.
#[doc(hidden)]
pub enum FlatDeviceCmd {
    Common(CommonCmd),
    Cover {
        open: bool,
        ct: CancellationToken,
        reply: Reply<()>,
    },
    HaltCover {
        reply: Reply<()>,
    },
    Light {
        on: bool,
        reply: Reply<()>,
    },
    Brightness {
        brightness: u32,
        reply: Reply<()>,
    },
}

impl From<CommonCmd> for FlatDeviceCmd {
    fn from(cmd: CommonCmd) -> Self {
        Self::Common(cmd)
    }
}

impl ActorCmd for FlatDeviceCmd {
    fn reject_busy(self) {
        match self {
            Self::Common(cmd) => cmd.reject_busy(),
            Self::Cover { reply, .. }
            | Self::HaltCover { reply }
            | Self::Light { reply, .. }
            | Self::Brightness { reply, .. } => {
                let _ = reply.send(Err(DeviceError::busy("cover is moving")));
            }
        }
    }

    fn into_interrupt(self) -> Result<Interrupt, Self> {
        match self {
            Self::Common(cmd) => cmd.into_interrupt().map_err(Self::Common),
            Self::HaltCover { reply } => Ok(Interrupt::Abort(reply)),
            other => Err(other),
        }
    }
}

/// Spawn a flat device actor on the current Tokio runtime.
pub fn spawn_flat_device<D: FlatDeviceDriver>(driver: D, ctx: ActorCtx) -> FlatDeviceHandle {
    FlatDeviceHandle::from(spawn_device(FlatDeviceWrap(driver), ctx))
}

async fn move_cover<D: FlatDeviceDriver>(
    core: &mut Core<FlatDeviceWrap<D>>,
    open: bool,
    ct: &CancellationToken,
    rx: &mut mpsc::Receiver<FlatDeviceCmd>,
) -> DeviceResult<()> {
    core.require_capability(|caps| caps.can_set_cover, "cover motion")?;
    if ct.is_cancelled() {
        return Err(DeviceError::cancelled());
    }
    let started = if open {
        core.drv.0.open_cover().await
    } else {
        core.drv.0.close_cover().await
    };
    if let Err(error) = started {
        core.report_error(&error).await;
        return Err(error);
    }
    let can_halt = core.caps().is_some_and(|caps| caps.can_halt_cover);
    core.wait_for_motion(rx, ct, can_halt, |status| match status.cover {
        Some(CoverState::Open) if open => Ok(true),
        Some(CoverState::Closed) if !open => Ok(true),
        Some(CoverState::Moving) => Ok(false),
        _ => Err(DeviceError::new(
            ErrorKind::Driver,
            "cover did not reach its target",
        )),
    })
    .await
}

async fn halt_cover<D: FlatDeviceDriver>(core: &mut Core<FlatDeviceWrap<D>>) -> DeviceResult<()> {
    core.require_capability(|caps| caps.can_halt_cover, "cover halt")?;
    let result = core.drv.0.halt_cover().await;
    core.finish_command(result).await
}

async fn set_light<D: FlatDeviceDriver>(
    core: &mut Core<FlatDeviceWrap<D>>,
    on: bool,
) -> DeviceResult<()> {
    core.require_capability(|caps| caps.can_set_light, "calibrator power")?;
    let result = core.drv.0.set_light(on).await;
    core.finish_command(result).await
}

async fn set_brightness<D: FlatDeviceDriver>(
    core: &mut Core<FlatDeviceWrap<D>>,
    brightness: u32,
) -> DeviceResult<()> {
    core.require_connected()?;
    let max = core
        .caps()
        .and_then(|caps| caps.max_brightness)
        .ok_or_else(|| DeviceError::not_supported("calibrator brightness"))?;
    if brightness > max {
        return Err(DeviceError::invalid(format!(
            "brightness {brightness} outside 0..={max}"
        )));
    }
    let result = core.drv.0.set_brightness(brightness).await;
    core.finish_command(result).await
}

impl<D: FlatDeviceDriver> MotionDriver for FlatDeviceWrap<D> {
    async fn halt_motion(&mut self) -> DeviceResult<()> {
        self.0.halt_cover().await
    }
}

impl<D: FlatDeviceDriver> CommandDriver for FlatDeviceWrap<D> {
    type Cmd = FlatDeviceCmd;

    async fn handle_command(
        core: &mut Core<Self>,
        cmd: Self::Cmd,
        rx: &mut mpsc::Receiver<Self::Cmd>,
    ) {
        match cmd {
            FlatDeviceCmd::Common(cmd) => core.common(cmd).await,
            FlatDeviceCmd::Cover { open, ct, reply } => {
                let _ = reply.send(move_cover(core, open, &ct, rx).await);
            }
            FlatDeviceCmd::HaltCover { reply } => {
                let _ = reply.send(halt_cover(core).await);
            }
            FlatDeviceCmd::Light { on, reply } => {
                let _ = reply.send(set_light(core, on).await);
            }
            FlatDeviceCmd::Brightness { brightness, reply } => {
                let _ = reply.send(set_brightness(core, brightness).await);
            }
        }
    }
}
