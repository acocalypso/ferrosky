// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Core/Sidereal.cs

//! Sidereal time constants shared by the engine and the simulator.

/// Length of a sidereal day in SI seconds (23 h 56 min 4.0905 s).
pub const DAY_SECONDS: f64 = 86164.0905;

/// Length of a sidereal hour in SI seconds.
pub const HOUR_SECONDS: f64 = DAY_SECONDS / 24.0;

/// The sidereal rate (1× tracking) in arcsec of RA axis angle per SI second, rounded: 360° per
/// sidereal day is 15.0410686″/s. The 5 ppm are far below the accuracy of any guide rate, and the
/// simulator's tuned test results depend on this exact value.
pub const ARCSEC_PER_SECOND: f64 = 15.041;
