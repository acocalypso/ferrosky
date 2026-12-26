// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/TestSupport/WallClockGuard.cs

//! Wall-clock limit of a closed-loop run in virtual time, scaled to the simulated duration. The
//! simulator needs about 1 s of wall time per simulated minute on an x86 desktop; the guard allows
//! 15 times that plus a minute, so slower CI and ARM hosts don't fail while a loop that hangs
//! still does.
//!
//! Note: like the C# `Task.WhenAny`, the guard can only fire while the run yields; a run that
//! completes synchronously in virtual time is bounded by its own cancellation token.

use std::future::Future;
use std::time::Duration;

/// The wall time allowed for a run of `simulated` virtual time.
pub fn for_duration(simulated: Duration) -> Duration {
    Duration::from_secs(60)
        + Duration::from_secs_f64(15.0 * (simulated.as_secs_f64() / 60.0).max(0.0))
}

/// Awaits `run`; panics when it takes longer than [`for_duration`] of `simulated` (C# `Within`).
pub async fn within<F: Future>(run: F, simulated: Duration) -> F::Output {
    match tokio::time::timeout(for_duration(simulated), run).await {
        Ok(v) => v,
        Err(elapsed) => panic!(
            "the virtual-time run must finish in reasonable wall time ({simulated:?} simulated): {elapsed}"
        ),
    }
}
