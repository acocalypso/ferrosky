// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Guiding/ClosedLoopTests.cs

//! Closed-loop simulator suite with each case's configured algorithms.

#![allow(
    clippy::assert_is_empty,
    clippy::unwrap_used,
    clippy::float_cmp,
    clippy::too_many_lines,
    clippy::cast_precision_loss,
    reason = "test code: literal ports of the C# assertions"
)]

mod support;

closed_loop_cases!(None);
