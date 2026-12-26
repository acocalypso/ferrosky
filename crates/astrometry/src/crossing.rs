// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Crossing predictions for altitude, twilight and an azimuth-dependent horizon.

use std::fmt;
use std::time::Duration;

use ferrosky_core::units::Angle;
use jiff::Timestamp;

const MAX_EVALUATIONS: u32 = 4096;
const ONE_SECOND_NANOS: i128 = 1_000_000_000;

/// Direction in which the clearance crosses the requested threshold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CrossingDirection {
    /// Moves from below the threshold to above it.
    Rising,
    /// Moves from above the threshold to below it.
    Falling,
}

/// Time and direction of a threshold crossing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Crossing {
    /// Predicted UTC instant, refined to within one second of the crossing.
    pub at: Timestamp,
    /// Direction of the crossing.
    pub direction: CrossingDirection,
}

/// Why an observing-window calculation could not be completed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CrossingError {
    /// The time range or requested scan step is invalid.
    InvalidWindow,
    /// The operation would exceed the 4096-evaluation limit.
    EvaluationLimit,
    /// The ephemeris or horizon did not yield a finite clearance at this instant.
    Unavailable(Timestamp),
}

impl fmt::Display for CrossingError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidWindow => out.write_str("invalid crossing search window"),
            Self::EvaluationLimit => out.write_str("crossing search exceeded its evaluation limit"),
            Self::Unavailable(at) => write!(out, "crossing clearance unavailable at {at}"),
        }
    }
}

impl std::error::Error for CrossingError {}

/// Find sign changes of an angular clearance in a time window.
///
/// Clearance is the predicted altitude minus the threshold at that time and azimuth. A positive
/// value is above the threshold. The scan step must be no shorter than one second and short
/// enough to bracket the crossings of interest. The search can miss crossings in opposite
/// directions within one scan step, and disregards tangent contacts that never change sign.
/// Crossings are in chronological order. A zero exactly at a window endpoint is excluded.
///
/// # Errors
///
/// Returns an error when the time range or step is invalid, the clearance callback is
/// unavailable, or scanning and refinement would require more than 4096 evaluations.
pub fn find_crossings(
    start: Timestamp,
    end: Timestamp,
    step: Duration,
    mut clearance: impl FnMut(Timestamp) -> Option<Angle>,
) -> Result<Vec<Crossing>, CrossingError> {
    let step = i128::try_from(step.as_nanos()).map_err(|_| CrossingError::InvalidWindow)?;
    if start >= end || step < ONE_SECOND_NANOS {
        return Err(CrossingError::InvalidWindow);
    }
    let mut remaining = MAX_EVALUATIONS;
    let mut evaluate = |nanos| {
        if remaining == 0 {
            return Err(CrossingError::EvaluationLimit);
        }
        remaining -= 1;
        let at = timestamp(nanos)?;
        clearance(at)
            .map(Angle::rad)
            .filter(|angle| angle.is_finite())
            .ok_or(CrossingError::Unavailable(at))
    };

    let mut crossings = Vec::new();
    let last = end.as_nanosecond();
    let mut instant = start.as_nanosecond();
    let mut previous: Option<(i128, bool)> = None;
    loop {
        let value = evaluate(instant)?;
        if value != 0.0 {
            let above = value > 0.0;
            if let Some((before, was_above)) = previous
                && above != was_above
            {
                let at = refine(before, instant, was_above, &mut evaluate)?;
                let direction = if above {
                    CrossingDirection::Rising
                } else {
                    CrossingDirection::Falling
                };
                crossings.push(Crossing {
                    at: timestamp(at)?,
                    direction,
                });
            }
            previous = Some((instant, above));
        }
        if instant == last {
            break;
        }
        instant = instant.saturating_add(step).min(last);
    }
    Ok(crossings)
}

fn timestamp(nanos: i128) -> Result<Timestamp, CrossingError> {
    Timestamp::from_nanosecond(nanos).map_err(|_| CrossingError::InvalidWindow)
}

fn refine(
    mut start: i128,
    mut end: i128,
    start_above: bool,
    evaluate: &mut impl FnMut(i128) -> Result<f64, CrossingError>,
) -> Result<i128, CrossingError> {
    while end - start > ONE_SECOND_NANOS {
        let midpoint = start.midpoint(end);
        let value = evaluate(midpoint)?;
        if value == 0.0 {
            return Ok(midpoint);
        }
        if (value > 0.0) == start_above {
            start = midpoint;
        } else {
            end = midpoint;
        }
    }
    Ok(start.midpoint(end))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seconds(value: i64) -> Timestamp {
        Timestamp::from_second(value).unwrap()
    }

    #[test]
    fn refines_crossings_and_reports_direction() {
        let events = find_crossings(seconds(0), seconds(50), Duration::from_secs(10), |at| {
            let seconds = at.as_second() as f64 + f64::from(at.subsec_nanosecond()) * 1e-9;
            Some(Angle::from_deg((seconds - 12.5) * (31.75 - seconds)))
        })
        .unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].direction, CrossingDirection::Rising);
        assert_eq!(events[1].direction, CrossingDirection::Falling);
        assert!((events[0].at.as_nanosecond() - 12_500_000_000).abs() <= ONE_SECOND_NANOS);
        assert!((events[1].at.as_nanosecond() - 31_750_000_000).abs() <= ONE_SECOND_NANOS);
    }

    #[test]
    fn ignores_tangencies_and_always_up_or_down_targets() {
        let start = seconds(0);
        let end = seconds(20);
        let step = Duration::from_secs(5);
        let tangent = |at: Timestamp| {
            let delta = f64::from(i32::try_from(at.as_second()).unwrap()) - 10.0;
            Some(Angle::from_deg(delta * delta))
        };
        assert_eq!(find_crossings(start, end, step, tangent).unwrap(), []);
        for clearance in [-10.0, 10.0] {
            let constant = |_| Some(Angle::from_deg(clearance));
            assert_eq!(find_crossings(start, end, step, constant).unwrap(), []);
        }
    }

    #[test]
    fn rejects_bad_windows_and_unavailable_samples() {
        let start = seconds(0);
        let end = seconds(20);
        let step = Duration::from_secs(5);
        assert_eq!(
            find_crossings(end, start, step, |_| None),
            Err(CrossingError::InvalidWindow)
        );
        assert_eq!(
            find_crossings(start, end, step, |_| None),
            Err(CrossingError::Unavailable(start))
        );
        assert_eq!(
            find_crossings(start, seconds(5000), Duration::from_secs(1), |_| Some(
                Angle::ZERO
            )),
            Err(CrossingError::EvaluationLimit)
        );
    }
}
