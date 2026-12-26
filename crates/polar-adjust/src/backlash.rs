// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) the N.I.N.A. Three Point Polar Alignment contributors
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a PolarAlignment/BacklashCompensationPlanner.cs

//! Backlash compensation that keeps an axis under a positive mechanical preload.

use crate::adjuster::Direction;

/// The overtravel and return after a move in `direction`; `None` when the axis already rests on
/// its positive side or has no play configured.
pub(crate) fn compensation(play: f64, direction: Direction) -> Option<[f64; 2]> {
    let magnitude = play.abs();
    (magnitude > 0.0 && direction == Direction::Negative).then_some([-magnitude, magnitude])
}

#[cfg(test)]
#[allow(clippy::float_cmp, reason = "the values are exact")]
mod tests {
    //! Port of `BacklashCompensationPlannerTest`.

    use super::*;

    struct LostMotionAxis {
        play: f64,
        position: f64,
        loaded: Direction,
    }

    impl LostMotionAxis {
        fn new(play: f64) -> Self {
            Self {
                play,
                position: 0.0,
                loaded: Direction::Positive,
            }
        }

        fn travel(&mut self, distance: f64) {
            let direction = Direction::of(distance);
            if direction == self.loaded {
                self.position += distance;
                return;
            }
            self.position += (distance.abs() - self.play).max(0.0).copysign(distance);
            if distance.abs() >= self.play {
                self.loaded = direction;
            }
        }

        fn compensated(&mut self, distance: f64) -> usize {
            self.travel(distance);
            let Some(moves) = compensation(self.play, Direction::of(distance)) else {
                return 0;
            };
            for leg in moves {
                self.travel(leg);
            }
            2
        }
    }

    #[test]
    fn negative_movement_delivers_the_requested_movement() {
        let mut axis = LostMotionAxis::new(3.0);
        axis.compensated(-10.0);
        assert_eq!(axis.position, -10.0);
        assert_eq!(axis.loaded, Direction::Positive);
    }

    #[test]
    fn positive_or_zero_play_adds_no_moves() {
        assert_eq!(compensation(3.0, Direction::Positive), None);
        assert_eq!(compensation(0.0, Direction::Negative), None);
    }

    #[test]
    fn negative_play_is_a_magnitude() {
        assert_eq!(compensation(-3.0, Direction::Negative), Some([-3.0, 3.0]));
    }

    #[test]
    fn alternating_moves_compensate_only_the_negative_ones() {
        let mut axis = LostMotionAxis::new(3.0);
        let count: usize = [-10.0, 10.0, -10.0, 10.0]
            .into_iter()
            .map(|distance| axis.compensated(distance))
            .sum();
        assert_eq!(axis.position, 0.0);
        assert_eq!(axis.loaded, Direction::Positive);
        assert_eq!(count, 4);
    }

    #[test]
    fn repeated_negative_moves_each_restore_the_preload() {
        let mut axis = LostMotionAxis::new(3.0);
        assert_eq!(axis.compensated(-10.0), 2);
        assert_eq!(axis.compensated(-10.0), 2);
        assert_eq!(axis.position, -20.0);
        assert_eq!(axis.loaded, Direction::Positive);
    }
}
