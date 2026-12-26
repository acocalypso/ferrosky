// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Switch actor.

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use tokio::sync::mpsc;

use super::core::{
    ActorCmd, ActorCtx, CommandDriver, CommonCmd, Core, Interrupt, Reply, spawn_device,
};
use crate::handle::SwitchHandle;
use crate::traits::switch::{SwitchDriver, SwitchWrap};

/// Commands of the switch actor.
#[doc(hidden)]
pub enum SwitchCmd {
    Common(CommonCmd),
    SetChannel {
        id: String,
        value: f64,
        reply: Reply<()>,
    },
}

impl From<CommonCmd> for SwitchCmd {
    fn from(cmd: CommonCmd) -> Self {
        Self::Common(cmd)
    }
}

impl ActorCmd for SwitchCmd {
    fn reject_busy(self) {
        match self {
            Self::Common(cmd) => cmd.reject_busy(),
            Self::SetChannel { reply, .. } => {
                let _ = reply.send(Err(DeviceError::busy("switch is busy")));
            }
        }
    }

    fn into_interrupt(self) -> Result<Interrupt, Self> {
        match self {
            Self::Common(cmd) => cmd.into_interrupt().map_err(Self::Common),
            other @ Self::SetChannel { .. } => Err(other),
        }
    }
}

/// Spawn a switch actor on the current Tokio runtime.
pub fn spawn_switch<D: SwitchDriver>(driver: D, ctx: ActorCtx) -> SwitchHandle {
    SwitchHandle::from(spawn_device(SwitchWrap(driver), ctx))
}

async fn set_channel<D: SwitchDriver>(
    core: &mut Core<SwitchWrap<D>>,
    id: &str,
    value: f64,
) -> DeviceResult<()> {
    core.require_connected()?;
    let status = core.status().ok_or_else(DeviceError::not_connected)?;
    let channel = status
        .channels
        .iter()
        .find(|channel| channel.id == id)
        .ok_or_else(|| {
            DeviceError::new(ErrorKind::NotFound, format!("unknown switch channel {id}"))
        })?;
    if !channel.writable {
        return Err(DeviceError::not_supported("writes to this switch channel"));
    }
    if !channel.min.is_finite() || !channel.max.is_finite() || channel.min > channel.max {
        return Err(DeviceError::new(
            ErrorKind::Driver,
            format!("invalid range of switch channel {id}"),
        ));
    }
    if !(channel.min..=channel.max).contains(&value) {
        return Err(DeviceError::invalid(format!(
            "switch channel {id} value {value} outside {}..={}",
            channel.min, channel.max
        )));
    }
    let result = core.drv.0.set_channel(id, value).await;
    core.finish_command(result).await
}

impl<D: SwitchDriver> CommandDriver for SwitchWrap<D> {
    type Cmd = SwitchCmd;

    async fn handle_command(
        core: &mut Core<Self>,
        cmd: Self::Cmd,
        _rx: &mut mpsc::Receiver<Self::Cmd>,
    ) {
        match cmd {
            SwitchCmd::Common(cmd) => core.common(cmd).await,
            SwitchCmd::SetChannel { id, value, reply } => {
                let _ = reply.send(set_channel(core, &id, value).await);
            }
        }
    }
}
