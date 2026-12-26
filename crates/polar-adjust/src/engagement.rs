// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) the N.I.N.A. Three Point Polar Alignment contributors
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a PolarAlignment/AxisEngagementState.cs

//! Which side of its play each axis rests on.

use std::collections::HashMap;
use std::sync::Arc;

use parking_lot::Mutex;

use crate::adjuster::{AdjusterKind, Axis, Direction};

/// Remembers the engaged side per adjuster family and axis; clones share the memory.
///
/// The mechanism keeps its position while driver objects come and go, so an owner that rebuilds
/// adjusters passes the same state to each. An axis nothing has driven yet counts as positive.
#[derive(Clone, Debug, Default)]
pub struct EngagementState(Arc<Mutex<HashMap<(AdjusterKind, Axis), Direction>>>);

impl EngagementState {
    /// The side `axis` rests on.
    #[must_use]
    pub fn get(&self, kind: AdjusterKind, axis: Axis) -> Direction {
        self.known(kind, axis).unwrap_or_default()
    }

    /// Like [`get`](Self::get), but `None` for an axis nothing has driven yet.
    pub(crate) fn known(&self, kind: AdjusterKind, axis: Axis) -> Option<Direction> {
        self.0.lock().get(&(kind, axis)).copied()
    }

    /// Record the direction of a move.
    pub fn set(&self, kind: AdjusterKind, axis: Axis, direction: Direction) {
        self.0.lock().insert((kind, axis), direction);
    }

    /// Forget one adjuster family.
    pub fn forget(&self, kind: AdjusterKind) {
        self.0.lock().retain(|(known, _), _| *known != kind);
    }
}

#[cfg(test)]
mod tests {
    //! Port of `AxisEngagementStateTest`; the production path is in `motor_tests`.

    use super::*;

    #[test]
    fn remembers_per_axis_and_per_system() {
        let state = EngagementState::default();
        let oapa = AdjusterKind::Oapa;
        assert_eq!(state.get(oapa, Axis::Azimuth), Direction::Positive);
        state.set(oapa, Axis::Azimuth, Direction::Negative);
        assert_eq!(state.get(oapa, Axis::Azimuth), Direction::Negative);
        assert_eq!(state.get(oapa, Axis::Altitude), Direction::Positive);
        assert_eq!(
            state.get(AdjusterKind::AvalonUpa, Axis::Azimuth),
            Direction::Positive
        );
    }
}
