// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Weather and safety monitor actors.

use tokio::sync::mpsc;

use super::core::{ActorCtx, CommandDriver, CommonCmd, Core, spawn_device};
use crate::handle::{SafetyMonitorHandle, WeatherHandle};
use crate::traits::safety_monitor::{SafetyMonitorDriver, SafetyMonitorWrap};
use crate::traits::weather::{WeatherDriver, WeatherWrap};

/// Spawn a weather actor on the current Tokio runtime.
pub fn spawn_weather<D: WeatherDriver>(driver: D, ctx: ActorCtx) -> WeatherHandle {
    WeatherHandle::from(spawn_device(WeatherWrap(driver), ctx))
}

/// Spawn a safety monitor actor on the current Tokio runtime.
pub fn spawn_safety_monitor<D: SafetyMonitorDriver>(
    driver: D,
    ctx: ActorCtx,
) -> SafetyMonitorHandle {
    SafetyMonitorHandle::from(spawn_device(SafetyMonitorWrap(driver), ctx))
}

impl<D: WeatherDriver> CommandDriver for WeatherWrap<D> {
    type Cmd = CommonCmd;

    async fn handle_command(
        core: &mut Core<Self>,
        cmd: Self::Cmd,
        _rx: &mut mpsc::Receiver<Self::Cmd>,
    ) {
        core.common(cmd).await;
    }
}

impl<D: SafetyMonitorDriver> CommandDriver for SafetyMonitorWrap<D> {
    type Cmd = CommonCmd;

    async fn handle_command(
        core: &mut Core<Self>,
        cmd: Self::Cmd,
        _rx: &mut mpsc::Receiver<Self::Cmd>,
    ) {
        core.common(cmd).await;
    }
}
