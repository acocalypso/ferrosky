// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Shared test support for the integration tests (`mod support;`), ported from
//! `NINA.GuideEngine.Test/{TestSupport, Simulation/SimTestHelpers.cs, Golden/GoldenData.cs}`.

#![allow(
    dead_code,
    unreachable_pub,
    reason = "shared by many test binaries; each uses only a subset"
)]
#![allow(
    clippy::cast_sign_loss,
    clippy::many_single_char_names,
    reason = "faithful port of the C# test helpers: their casts and variable names"
)]

pub mod closed_loop;
pub mod closed_loop_cases;
pub mod coach_harness;
pub mod dec_drift;
pub mod dec_play_loop;
pub mod golden_data;
pub mod kinematic_mount;
pub mod measurement_noise;
pub mod periodic_error_harness;
pub mod sim_test_helpers;
pub mod star_field_renderer;
pub mod umi_night;
pub mod wall_clock_guard;
