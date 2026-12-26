// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Motorized two-axis polar alignment adjusters: Avalon UPA, OAPA, `MLAstro` RPA and AAPA.
//!
//! [`create_adjuster`] gives the hardware behind the [`PolarAdjuster`] trait. [`AdjustmentRun`]
//! closes the loop: it takes the measured polar error and moves the axes, or hands the error to a
//! controller that aligns by itself (OAPA).
//!
//! Safety: connecting moves nothing, a stop is written without waiting for a pending reply, and a
//! move or a run that is cancelled, fails or is dropped stops both axes.

pub mod aapa;
mod adjuster;
mod avalon;
mod backlash;
mod controller;
mod convergence;
mod engagement;
mod factory;
mod frame;
pub mod mlastro;
mod motor;
pub mod oapa;
mod port;
mod run;
mod session;
mod settings;
mod websocket;
mod wire;

#[cfg(test)]
mod aapa_tests;
#[cfg(test)]
mod fake;
#[cfg(test)]
mod fake_board;
#[cfg(test)]
mod motor_tests;
#[cfg(test)]
mod run_tests;

pub use aapa::{AapaAxis, AapaSettings, StepMoves};
pub use adjuster::{
    AdjusterIdentity, AdjusterKind, AdjusterStatus, Axis, Capabilities, Direction, MotionPermit,
    MoveOutcome, PolarAdjuster, StopSupport,
};
pub use controller::{AutomatedAdjustmentController, AutomatedAdjustmentPlan};
pub use engagement::EngagementState;
pub use factory::create_adjuster;
pub use mlastro::{AxisMode, MlastroAdjuster, MlastroSettings, Overshoot};
pub use motor::MotorAdjuster;
pub use port::Address;
pub use run::{AdjustmentRun, AdjustmentSample, AdjustmentStep, SkipReason};
pub use settings::{
    AdjusterSettings, AxisSettings, BacklashMode, GearTrain, OapaAxis, OapaSettings,
    ParameterSource, SUPPORTED_MICROSTEPS,
};
