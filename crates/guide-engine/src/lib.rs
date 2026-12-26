// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Ferrosky native guider engine: a faithful port of the PI.N.S. `NINA.GuideEngine`
//! (`pins@52bd641adc85d55421014d7cd41e164380dfbbe6`), which itself ports large parts of PHD2.
//!
//! The module tree mirrors the C# folders 1:1 (ARCHITECTURE §10.1). It holds the
//! PHD2-parity core, the Predictive algorithm, the pulse and play models, the Dec drift policy,
//! the Guiding Coach and the incident recorder.
//!
//! The engine has no dependency on other Ferrosky crates. Hardware enters through the traits in
//! [`core::hardware`], time through [`core::clock::Clock`].

#![allow(
    clippy::many_single_char_names,
    reason = "faithful port: keeps the C#/PHD2 variable names (l, t, r, b, p, k, ...)"
)]

pub mod algorithms;
pub mod calibration;
pub mod coach;
pub mod core;
pub mod guiding;
pub mod imaging;
pub mod incidents;
pub mod logging;
pub mod multi_star;
pub mod simulation;
pub mod stars;
pub mod stats;

/// Wall-clock instant used throughout the engine (C# `DateTimeOffset`).
pub use crate::core::clock::Time;
