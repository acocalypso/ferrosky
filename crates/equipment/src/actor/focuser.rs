// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Focuser actor.

use std::sync::Arc;

use ferrosky_core::CancellationToken;
use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use tokio::sync::{mpsc, watch};

use super::core::{
    Actor, ActorCmd, ActorCtx, CommonCmd, Core, Interrupt, Reply, StepEnd, spawn_actor,
};
use crate::event::EquipmentEvent;
use crate::handle::FocuserHandle;
use crate::remote::RemoteFocuser;
use crate::traits::focuser::{FocuserDriver, FocuserWrap};

/// Commands of the focuser actor.
#[doc(hidden)]
pub enum FocuserCmd {
    Common(CommonCmd),
    MoveTo {
        position: i32,
        ct: CancellationToken,
        reply: Reply<i32>,
    },
    MoveBy {
        delta: i32,
        ct: CancellationToken,
        reply: Reply<i32>,
    },
    Halt {
        reply: Reply<()>,
    },
    SetTempComp {
        enabled: bool,
        reply: Reply<()>,
    },
}

impl From<CommonCmd> for FocuserCmd {
    fn from(c: CommonCmd) -> Self {
        Self::Common(c)
    }
}

fn busy() -> DeviceError {
    DeviceError::busy("focuser is busy with another operation")
}

impl ActorCmd for FocuserCmd {
    fn reject_busy(self) {
        match self {
            Self::Common(c) => c.reject_busy(),
            Self::MoveTo { reply, .. } | Self::MoveBy { reply, .. } => {
                let _ = reply.send(Err(busy()));
            }
            Self::Halt { reply } | Self::SetTempComp { reply, .. } => {
                let _ = reply.send(Err(busy()));
            }
        }
    }

    fn into_interrupt(self) -> Result<Interrupt, Self> {
        match self {
            Self::Halt { reply } => Ok(Interrupt::Abort(reply)),
            Self::Common(c) => c.into_interrupt().map_err(Self::Common),
            other => Err(other),
        }
    }
}

struct FocuserActor<D: FocuserDriver> {
    core: Core<FocuserWrap<D>>,
}

/// Spawn a focuser actor on the current tokio runtime.
pub fn spawn_focuser<D: FocuserDriver>(driver: D, ctx: ActorCtx) -> FocuserHandle {
    let (cmd_tx, cmd_rx) = mpsc::channel(32);
    let (state_tx, state_rx) = watch::channel(Core::<FocuserWrap<D>>::initial_state(
        ctx.descriptor.clone(),
    ));
    let state_tx = Arc::new(state_tx);
    let handle = FocuserHandle::new(cmd_tx, state_rx, ctx.kind, ctx.descriptor.clone());
    if let Some(slot) = &ctx.driver_slot {
        slot.fill(RemoteFocuser(driver));
        return handle;
    }
    let actor = FocuserActor {
        core: Core::new(FocuserWrap(driver), ctx.clone(), state_tx.clone(), None),
    };
    spawn_actor(actor, cmd_rx, &ctx, state_tx);
    handle
}

impl<D: FocuserDriver> FocuserActor<D> {
    async fn move_to(
        &mut self,
        position: i32,
        ct: CancellationToken,
        rx: &mut mpsc::Receiver<FocuserCmd>,
    ) -> DeviceResult<i32> {
        self.core.require_connected()?;
        let caps = self.core.caps().ok_or_else(DeviceError::not_connected)?;
        if position < 0 || (caps.max_step > 0 && position > caps.max_step) {
            return Err(DeviceError::invalid(format!(
                "position {position} outside 0..={}",
                caps.max_step
            ))
            .with_reason("focuser-position-range")
            .with_arg("max", caps.max_step.to_string()));
        }
        if ct.is_cancelled() {
            return Err(DeviceError::cancelled());
        }
        let from = self.core.status().map_or(0, |s| s.position);
        self.core.drv.0.move_to(position).await?;
        let _ = self.core.refresh().await;
        let busy = self.core.ctx.busy_interval();
        loop {
            match self.core.step(rx, &ct, busy).await {
                Ok(st) if !st.moving => {
                    self.core.emit(EquipmentEvent::FocuserMoved {
                        from,
                        to: st.position,
                    });
                    return Ok(st.position);
                }
                Ok(_) => {}
                Err(StepEnd::Int(i)) => {
                    let _ = self.core.drv.0.halt().await;
                    let _ = self.core.refresh().await;
                    self.core.settle(i).await;
                    return Err(DeviceError::cancelled());
                }
                Err(StepEnd::Dev(e)) => {
                    if e.kind != ErrorKind::Disconnected {
                        let _ = self.core.drv.0.halt().await;
                    }
                    return Err(e);
                }
            }
        }
    }
}

impl<D: FocuserDriver> Actor for FocuserActor<D> {
    type Cmd = FocuserCmd;

    async fn handle(&mut self, cmd: FocuserCmd, rx: &mut mpsc::Receiver<FocuserCmd>) {
        match cmd {
            FocuserCmd::Common(c) => self.core.common(c).await,
            FocuserCmd::MoveTo {
                position,
                ct,
                reply,
            } => {
                let r = self.move_to(position, ct, rx).await;
                let _ = reply.send(r);
            }
            FocuserCmd::MoveBy { delta, ct, reply } => {
                let r = match self.core.status() {
                    Some(s) => match s.position.checked_add(delta) {
                        Some(p) => self.move_to(p, ct, rx).await,
                        None => Err(DeviceError::invalid("position overflow")),
                    },
                    None => Err(DeviceError::not_connected()),
                };
                let _ = reply.send(r);
            }
            FocuserCmd::Halt { reply } => {
                // Not moving: halting is a harmless no-op that still tells the driver.
                let r = match self.core.require_connected() {
                    Ok(()) => self.core.drv.0.halt().await,
                    Err(e) => Err(e),
                };
                let _ = self.core.refresh().await;
                let _ = reply.send(r);
            }
            FocuserCmd::SetTempComp { enabled, reply } => {
                let r = match self.core.require_connected() {
                    Ok(()) => self.core.drv.0.set_temperature_compensation(enabled).await,
                    Err(e) => Err(e),
                };
                let _ = self.core.refresh().await;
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
