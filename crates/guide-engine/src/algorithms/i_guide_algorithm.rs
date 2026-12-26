// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Algorithms/IGuideAlgorithm.cs

//! Per-axis guide algorithm (port of PHD2 `GuideAlgorithm`). Input/output in mount-axis pixels.

use std::any::Any;

use super::guide_algorithm_base::GuideAlgorithmKind;
use crate::core::clock::Time;

/// Per-axis guide algorithm (C# `IGuideAlgorithm`, API contract).
///
/// The default lifecycle methods are those of the C# interface (started/stopped = reset, the
/// rest no-ops). The PHD2 ports inherit different defaults from `GuideAlgorithmBase`; see
/// [`GuideAlgorithmBase`](super::guide_algorithm_base::GuideAlgorithmBase) and the
/// `guide_algorithm_base_lifecycle!` macro.
pub trait GuideAlgorithm: Send + Any {
    /// PHD2 class name (`GetGuideAlgorithmClassName`), e.g. "Hysteresis".
    fn name(&self) -> &'static str;

    /// Algorithm kind (an addition to the C# interface; C# reads it from the base class).
    fn kind(&self) -> GuideAlgorithmKind;

    /// Minimum move in pixels; -1 when the algorithm has none (PHD2 convention).
    fn min_move(&self) -> f64;

    /// Sets the minimum move; an invalid value applies PHD2's fallback.
    fn set_min_move(&mut self, v: f64);

    /// Returns the correction (pixels) for the measured axis error.
    fn result(&mut self, input: f64) -> f64;

    /// [`result`](Self::result) with the time of the measurement, for model-based algorithms
    /// that need the time between frames. The PHD2 algorithms ignore it.
    fn result_at(&mut self, input: f64, _t: Time) -> f64 {
        self.result(input)
    }

    /// The correction that actually went out for the last step (pixels, the amount by which a
    /// positive offset is reduced): after the max-duration clamp, the Dec guide mode and backlash
    /// compensation, 0 when no pulse was sent. Model-based algorithms use it as the known input of
    /// their model.
    fn correction_applied(&mut self, _amount: f64) {}

    /// Correction to apply when no measurement is available (dark guiding). 0 by default.
    fn deduce_result(&mut self) -> f64 {
        0.0
    }

    /// Clears the history.
    fn reset(&mut self);

    /// Guiding started.
    fn guiding_started(&mut self) {
        self.reset();
    }

    /// Guiding stopped.
    fn guiding_stopped(&mut self) {
        self.reset();
    }

    /// Guiding paused.
    fn guiding_paused(&mut self) {}

    /// Guiding output re-enabled: discard history accumulated while disabled (C#
    /// `GuideAlgorithmBase.GuidingEnabled`; the axis corrector resets algorithms outside the base
    /// class, which is the same default).
    fn guiding_enabled(&mut self) {
        self.reset();
    }

    /// Guiding output disabled: history keeps accumulating by default (C#
    /// `GuideAlgorithmBase.GuidingDisabled`).
    fn guiding_disabled(&mut self) {}

    /// Guiding resumed.
    fn guiding_resumed(&mut self) {}

    /// A dither of `amount` px was applied.
    fn guiding_dithered(&mut self, _amount: f64) {}

    /// Settling after a dither finished.
    fn guiding_dither_settle_done(&mut self, _ok: bool) {}

    /// A direct move (bypassing the algorithm) of `amount` px was applied.
    fn direct_move_applied(&mut self, _amount: f64) {}

    /// PHD2 parameter names.
    fn param_names(&self) -> &[&'static str];

    /// Reads a parameter by its PHD2 name.
    fn try_get_param(&self, name: &str) -> Option<f64>;

    /// Sets a parameter by its PHD2 name. Returns false for unknown names or out-of-range values;
    /// like PHD2, an out-of-range value still applies the algorithm's fallback value.
    fn try_set_param(&mut self, name: &str, v: f64) -> bool;

    /// Downcast support.
    fn as_any(&self) -> &dyn Any;

    /// Downcast support.
    fn as_any_mut(&mut self) -> &mut dyn Any;
}
