// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Algorithms/IBacklashCompensation.cs

//! Dec backlash compensation contract used by the axis corrector.
//!
//! Note for T52: the PHD2 port `BacklashCompensation` (struct, `backlash_compensation.rs`) shares
//! its name with this trait; refer to the trait by path
//! (`impl super::i_backlash_compensation::BacklashCompensation for BacklashCompensation`).

use std::any::Any;

use serde::{Deserialize, Serialize};

use super::move_options::MoveOptions;
use crate::core::clock::Time;
use crate::core::directions::GuideDirection;

/// Which Dec backlash compensation the guider uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum BacklashModel {
    /// PHD2's fixed pulse at every Dec reversal, adjusted slowly (`BacklashCompensation`).
    #[default]
    Fixed,
    /// The gear's position inside its play is tracked, a pulse that has to take up play is made
    /// only when the offset clearly needs it, and it is lengthened by the play that is left
    /// (`PlayModelBacklash`, M7).
    PlayModel,
}

/// Dec backlash compensation as used by the axis corrector (C# `IBacklashCompensation`).
///
/// Call order per move: [`track_results`](Self::track_results) with the raw Dec offset, the guide
/// algorithm, [`hold_move`](Self::hold_move), [`apply`](Self::apply), then
/// [`pulse_sent`](Self::pulse_sent) with the Dec pulse as computed. C# `now = default` arguments
/// are passed explicitly.
pub trait BacklashCompensation: Send + Any {
    /// True when compensation is on.
    fn is_enabled(&self) -> bool;

    /// The pulse a reversal gets now (ms): the fixed pulse, or the play model's estimate of the
    /// play a reversal from the side the gear rests on would take up.
    fn pulse_width_ms(&self) -> i32;

    /// Last Dec direction a move went (`None` = none or unknown).
    fn last_direction(&self) -> Option<GuideDirection>;

    /// The raw Dec offset (mount px) of the frame before the guide algorithm runs.
    fn track_results(
        &mut self,
        o: MoveOptions,
        y_raw_offset: f64,
        dec_min_move: f64,
        y_rate: f64,
        now: Time,
    );

    /// True when a Dec move of `y_guide_distance` (px, after the algorithm) is to be skipped
    /// because it would first have to take up play (a reversal, or a gear floating inside its
    /// play) and the offset does not need it. False by default.
    fn hold_move(
        &mut self,
        _o: MoveOptions,
        _y_guide_distance: f64,
        _y_rate: f64,
        _now: Time,
    ) -> bool {
        false
    }

    /// Adds the compensation to `y_amount_ms` and returns the amount added (ms).
    fn apply(
        &mut self,
        o: MoveOptions,
        y_guide_distance: f64,
        y_amount_ms: &mut i32,
        now: Time,
    ) -> i32;

    /// Pulse time (ms) of `duration_ms` that moves the star, given the `comp_ms` that
    /// [`apply`](Self::apply) added: by default all but the compensation, which only takes up
    /// slack.
    fn effective_ms(&self, _d: GuideDirection, duration_ms: i32, comp_ms: i32) -> f64 {
        f64::from((duration_ms - comp_ms).max(0))
    }

    /// A Dec pulse that moves the gear (sent or about to be sent). Ignored by default.
    fn pulse_sent(&mut self, _d: GuideDirection, _ms: i32) {}

    /// The gear was driven far enough in `d` to rest against that side (end of a calibration).
    /// Ignored by default.
    fn gear_engaged(&mut self, _d: GuideDirection) {}

    /// Forgets where the gear is (the mount may have moved it unaccounted).
    fn reset_state(&mut self);

    /// Downcast support.
    fn as_any(&self) -> &dyn Any;
}
