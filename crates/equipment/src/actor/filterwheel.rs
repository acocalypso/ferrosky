// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Filter wheel actor.

use std::sync::Arc;

use ferrosky_core::CancellationToken;
use ferrosky_core::error::{DeviceError, DeviceResult};
use tokio::sync::{mpsc, watch};

use super::core::{
    Actor, ActorCmd, ActorCtx, CommonCmd, Core, Interrupt, Reply, StepEnd, spawn_actor,
};
use crate::event::{EquipmentEvent, FilterSlot};
use crate::handle::FilterWheelHandle;
use crate::remote::RemoteFilterWheel;
use crate::traits::filterwheel::{FilterWheelDriver, FilterWheelWrap};

/// Commands of the filter wheel actor.
#[doc(hidden)]
pub enum FilterWheelCmd {
    Common(CommonCmd),
    Select {
        slot: u16,
        ct: CancellationToken,
        reply: Reply<u16>,
    },
}

impl From<CommonCmd> for FilterWheelCmd {
    fn from(c: CommonCmd) -> Self {
        Self::Common(c)
    }
}

impl ActorCmd for FilterWheelCmd {
    fn reject_busy(self) {
        match self {
            Self::Common(c) => c.reject_busy(),
            Self::Select { reply, .. } => {
                let _ = reply.send(Err(DeviceError::busy("filter wheel is moving")));
            }
        }
    }

    fn into_interrupt(self) -> Result<Interrupt, Self> {
        match self {
            Self::Common(c) => c.into_interrupt().map_err(Self::Common),
            other @ Self::Select { .. } => Err(other),
        }
    }
}

struct FilterWheelActor<D: FilterWheelDriver> {
    core: Core<FilterWheelWrap<D>>,
}

/// Spawn a filter wheel actor on the current tokio runtime.
pub fn spawn_filter_wheel<D: FilterWheelDriver>(driver: D, ctx: ActorCtx) -> FilterWheelHandle {
    let (cmd_tx, cmd_rx) = mpsc::channel(32);
    let (state_tx, state_rx) = watch::channel(Core::<FilterWheelWrap<D>>::initial_state(
        ctx.descriptor.clone(),
    ));
    let state_tx = Arc::new(state_tx);
    let handle = FilterWheelHandle::new(cmd_tx, state_rx, ctx.kind, ctx.descriptor.clone());
    if let Some(slot) = &ctx.driver_slot {
        slot.fill(RemoteFilterWheel(driver));
        return handle;
    }
    let actor = FilterWheelActor {
        core: Core::new(FilterWheelWrap(driver), ctx.clone(), state_tx.clone(), None),
    };
    spawn_actor(actor, cmd_rx, &ctx, state_tx);
    handle
}

impl<D: FilterWheelDriver> FilterWheelActor<D> {
    fn slot_of(&self, slot: Option<u16>) -> Option<FilterSlot> {
        let slot = slot?;
        let name = self
            .core
            .caps()
            .and_then(|c| c.names.get(usize::from(slot)).cloned())
            .unwrap_or_default();
        Some(FilterSlot { slot, name })
    }

    async fn select(
        &mut self,
        slot: u16,
        ct: CancellationToken,
        rx: &mut mpsc::Receiver<FilterWheelCmd>,
    ) -> DeviceResult<u16> {
        self.core.require_connected()?;
        let mut caps = self.core.caps().ok_or_else(DeviceError::not_connected)?;
        if usize::from(slot) >= caps.names.len() {
            // The slots may have grown since the wheel connected: a manual wheel follows the profile.
            self.core.reload_caps().await?;
            caps = self.core.caps().ok_or_else(DeviceError::not_connected)?;
        }
        if usize::from(slot) >= caps.names.len() {
            return Err(DeviceError::invalid(format!(
                "slot {slot} outside 0..{}",
                caps.names.len()
            )));
        }
        if ct.is_cancelled() {
            return Err(DeviceError::cancelled());
        }
        let from = self.slot_of(self.core.status().and_then(|s| s.slot));
        self.core.drv.0.set_slot(slot).await?;
        let _ = self.core.refresh().await;
        let busy = self.core.ctx.busy_interval();
        loop {
            match self.core.step(rx, &ct, busy).await {
                Ok(st) if !st.moving && st.slot.is_some() => {
                    let to = self.slot_of(st.slot);
                    if let Some(to) = to {
                        self.core
                            .emit(EquipmentEvent::FilterWheelChanged { from, to });
                    }
                    return Ok(st.slot.unwrap_or(slot));
                }
                Ok(_) => {}
                Err(StepEnd::Int(i)) => {
                    if self.core.drv.0.cancel_move().await.is_ok() {
                        let _ = self.core.refresh().await;
                    }
                    self.core.settle(i).await;
                    return Err(DeviceError::cancelled());
                }
                Err(StepEnd::Dev(e)) => return Err(e),
            }
        }
    }
}

impl<D: FilterWheelDriver> Actor for FilterWheelActor<D> {
    type Cmd = FilterWheelCmd;

    async fn handle(&mut self, cmd: FilterWheelCmd, rx: &mut mpsc::Receiver<FilterWheelCmd>) {
        match cmd {
            FilterWheelCmd::Common(c) => self.core.common(c).await,
            FilterWheelCmd::Select { slot, ct, reply } => {
                let r = self.select(slot, ct, rx).await;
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
