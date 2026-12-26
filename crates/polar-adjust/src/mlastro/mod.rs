// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) the MLAstroRPA contributors
// Ported-From: nina.plugin.MLAstroRPA@f818062d28171c1aa8762943bbc01c03acbd35bd MLAstroRPA-navigation/Settings/PluginSettings.cs (defaults of the correction)
// Ported-From: nina.plugin.MLAstroRPA@f818062d28171c1aa8762943bbc01c03acbd35bd MLAstroRPA-broker/Broker/BridgeEngine.cs (settings and their limits)

//! `MLAstro` RPA (Robotic Polar Alignment): a controller that takes angles, over USB or Wi-Fi.

mod link;
mod motion;
mod plan;
mod protocol;
#[cfg(test)]
mod tests;

use ferrosky_core::error::DeviceResult;

use crate::settings::limited;

pub use motion::MlastroAdjuster;
pub(crate) use plan::plan;

/// The name the controller announces in the network.
pub const DEFAULT_HOST: &str = "MLAstroRPA.local";
/// Port of the WebSocket.
pub const DEFAULT_WS_PORT: u16 = 80;
/// Path of the WebSocket.
pub const DEFAULT_WS_PATH: &str = "/ws";

const FRACTION: (f64, f64) = (0.05, 1.0);
const MAX_STEP: (f64, f64) = (1.0, 600.0);
const OVERSHOOT: (f64, f64) = (0.0, 120.0);

/// Which axes a correction moves.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AxisMode {
    /// Both together.
    #[default]
    Both,
    /// Only the one with the larger error.
    Larger,
}

/// The direction in which the altitude axis goes past its target, which takes the play out of it.
/// The next measurement corrects what is left.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Overshoot {
    /// Never.
    Off,
    /// When it moves up.
    Up,
    /// When it moves down.
    #[default]
    Down,
}

/// Settings only `MLAstro` RPA has, all for automated corrections. Angles are in arcminutes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MlastroSettings {
    /// Axes moved per correction.
    pub axis_mode: AxisMode,
    /// Part of the measured error corrected at once, 0.05 to 1.
    pub fraction: f64,
    /// Largest correction of an axis.
    pub max_step: f64,
    /// When the altitude axis overshoots. It then corrects the whole error, not the fraction.
    pub overshoot: Overshoot,
    /// Overshoot upwards; should be larger than the tolerance of the alignment.
    pub overshoot_up: f64,
    /// Overshoot downwards; should be larger than the tolerance of the alignment.
    pub overshoot_down: f64,
    /// Turn an axis round once per run when its error grows from the start. Otherwise the run ends
    /// with an error.
    pub auto_reverse: bool,
}

impl Default for MlastroSettings {
    fn default() -> Self {
        Self {
            axis_mode: AxisMode::Both,
            fraction: 0.75,
            max_step: 120.0,
            overshoot: Overshoot::Down,
            overshoot_up: 5.0,
            overshoot_down: 30.0,
            auto_reverse: false,
        }
    }
}

impl MlastroSettings {
    pub(crate) fn normalized(mut self) -> DeviceResult<Self> {
        self.fraction = limited("fraction", self.fraction, FRACTION)?;
        self.max_step = limited("largest correction", self.max_step, MAX_STEP)?;
        self.overshoot_up = limited("overshoot", self.overshoot_up, OVERSHOOT)?;
        self.overshoot_down = limited("overshoot", self.overshoot_down, OVERSHOOT)?;
        Ok(self)
    }
}
