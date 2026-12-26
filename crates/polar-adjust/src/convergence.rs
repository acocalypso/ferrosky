// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) the MLAstroRPA contributors
// Ported-From: nina.plugin.MLAstroRPA@f818062d28171c1aa8762943bbc01c03acbd35bd MLAstroRPA-broker/Broker/BridgeRunner.cs (TrackAxisError, HandleAxisGrowthAsync)

//! Do the corrections of an axis make its error smaller?
//!
//! A move the wrong way keeps the sign of the first error and lets it grow; a move the right way
//! makes it smaller or takes it to the other side.

/// Growing errors in a row that show a wrong direction.
const WRONG_DIRECTION: u32 = 2;
/// Growing errors in a row that end a run whose direction is known to be right.
const NOT_CONVERGING: u32 = 3;

/// What the errors of one axis say about its moves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    Fine,
    WrongDirection,
    NotConverging,
}

/// Follows the error of one axis through a run.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct AxisTracker {
    reference: Option<f64>,
    growing: u32,
    confirmed: bool,
    commanded: bool,
}

impl AxisTracker {
    /// The last step moved this axis or left it alone.
    pub(crate) fn commanded(&mut self, moved: bool) {
        self.commanded = moved;
    }

    /// The axis now turns the other way; its direction has to prove itself again.
    pub(crate) fn turned_round(&mut self) {
        self.confirmed = false;
        self.growing = 0;
    }

    /// Judge the next measured error. Within the tolerance its sign is noise, and an axis that
    /// was not moved says nothing about its direction.
    pub(crate) fn observe(&mut self, error: f64, tolerance: f64) -> Verdict {
        let Some(reference) = self.reference else {
            self.reference = Some(error);
            return Verdict::Fine;
        };
        if error.abs() <= tolerance {
            self.growing = 0;
            return Verdict::Fine;
        }
        if !self.commanded {
            return Verdict::Fine;
        }
        if error * reference <= 0.0 {
            self.confirmed = true;
            self.growing = 0;
            self.reference = Some(error);
            return Verdict::Fine;
        }
        if error.abs() <= reference.abs() {
            self.confirmed = true;
            self.growing = 0;
            return Verdict::Fine;
        }
        self.growing += 1;
        match (self.confirmed, self.growing) {
            (false, WRONG_DIRECTION..) => Verdict::WrongDirection,
            (true, NOT_CONVERGING..) => Verdict::NotConverging,
            _ => Verdict::Fine,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn follow(errors: &[f64]) -> (AxisTracker, Vec<Verdict>) {
        let mut tracker = AxisTracker::default();
        let verdicts = errors
            .iter()
            .map(|error| {
                let verdict = tracker.observe(*error, 1.0);
                tracker.commanded(true);
                verdict
            })
            .collect();
        (tracker, verdicts)
    }

    #[test]
    fn two_growing_errors_mean_a_wrong_direction() {
        let (mut tracker, verdicts) = follow(&[10.0, 17.0, 30.0]);
        assert_eq!(
            verdicts,
            [Verdict::Fine, Verdict::Fine, Verdict::WrongDirection]
        );
        tracker.turned_round();
        assert_eq!(tracker.observe(8.0, 1.0), Verdict::Fine);
    }

    #[test]
    fn a_proven_direction_gets_one_more_chance() {
        let (_, verdicts) = follow(&[10.0, 4.0, 11.0, 12.0, 13.0]);
        assert_eq!(verdicts[..4], [Verdict::Fine; 4]);
        assert_eq!(verdicts[4], Verdict::NotConverging);
    }

    #[test]
    fn an_overshoot_moves_the_reference_to_the_other_side() {
        let (_, verdicts) = follow(&[10.0, -29.0, 6.0, -5.0, 0.5, -4.0]);
        assert_eq!(verdicts, [Verdict::Fine; 6]);
    }

    #[test]
    fn an_axis_left_alone_is_not_judged() {
        let mut tracker = AxisTracker::default();
        for error in [2.0, 3.0, 4.0, 5.0, 6.0] {
            assert_eq!(tracker.observe(error, 1.0), Verdict::Fine);
            tracker.commanded(false);
        }
    }
}
