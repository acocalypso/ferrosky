// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Judging a sweep while it runs: which steps can be trusted, and whether it needs more.

use crate::fit::Goal;
use crate::run::{FocusStep, RunOptions};

/// A step with fewer stars than this share of the best step's is suspicious.
const SCARCE: f64 = 0.1;

/// Mark the steps that must not take part in the fit.
///
/// Far from focus the stars fade into the background. The few detections left are noise or the
/// cores of single bright stars, and they look small: the curve seems to turn down again. Going
/// outwards from the step with the most stars, a step is excluded when it has hardly any stars
/// and is still smaller than its inner neighbour, and so is every scarce step beyond it. A step
/// without stars is always excluded. Steps without a star count (the contrast metric) stay.
#[must_use]
pub fn unreliable(steps: &[FocusStep]) -> Vec<bool> {
    let count = |index: usize| steps[index].star_count.unwrap_or(u32::MAX);
    let mut marks: Vec<bool> = steps
        .iter()
        .map(|step| step.star_count == Some(0) || !step.value.is_finite())
        .collect();
    let mut order: Vec<usize> = (0..steps.len()).filter(|index| !marks[*index]).collect();
    if order.iter().any(|index| steps[*index].star_count.is_none()) {
        return marks;
    }
    order.sort_by_key(|index| steps[*index].position);
    let Some(peak) = (0..order.len()).max_by_key(|at| count(order[*at])) else {
        return marks;
    };
    let scarce = f64::from(count(order[peak])) * SCARCE;
    let mut walk = |side: &mut dyn Iterator<Item = usize>| {
        let mut inner = steps[order[peak]].value;
        let mut broken = false;
        for index in side {
            let few = f64::from(count(index)) < scarce;
            broken = few && (broken || steps[index].value < inner);
            if broken {
                marks[index] = true;
            } else {
                inner = steps[index].value;
            }
        }
    };
    walk(&mut order[..peak].iter().rev().copied());
    walk(&mut order[peak + 1..].iter().copied());
    marks
}

/// The next position to measure when the best step lies too close to an end of the sweep.
///
/// Returns `None` when both sides have enough steps, when the short side ends at the travel
/// limit or in steps that cannot be measured, or when the sweep has doubled already.
#[must_use]
pub fn extension(
    steps: &[FocusStep],
    options: &RunOptions,
    minimum: i32,
    maximum: i32,
) -> Option<i32> {
    if steps.len() >= usize::from(options.samples) * 2 {
        return None;
    }
    let marks = unreliable(steps);
    let mut kept: Vec<&FocusStep> = steps
        .iter()
        .zip(&marks)
        .filter_map(|(step, unreliable)| (!unreliable).then_some(step))
        .collect();
    kept.sort_by_key(|step| step.position);
    let worth = |step: &FocusStep| match options.metric.goal() {
        Goal::Minimize => step.value,
        Goal::Maximize => -step.value,
    };
    let best = (0..kept.len()).min_by(|a, b| worth(kept[*a]).total_cmp(&worth(kept[*b])))?;
    let needed = usize::from(options.samples / 4).max(2);
    let (below, above) = (best, kept.len() - 1 - best);
    let step = i64::from(options.step_size);
    let lowest = steps.iter().map(|step| step.position).min()?;
    let highest = steps.iter().map(|step| step.position).max()?;
    // A side that ends in excluded steps gains nothing from going further out.
    let next = |kept_end: i32, end: i32, step: i64| {
        (kept_end == end)
            .then(|| i32::try_from(i64::from(end) + step).ok())
            .flatten()
            .filter(|position| (minimum..=maximum).contains(position))
    };
    let down = (below < needed)
        .then(|| next(kept[0].position, lowest, -step))
        .flatten();
    let up = (above < needed)
        .then(|| next(kept[kept.len() - 1].position, highest, step))
        .flatten();
    if below <= above {
        down.or(up)
    } else {
        up.or(down)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fit::{FocusPoint, fit};
    use crate::run::Metric;

    fn steps(data: &[(i32, f64, u32)]) -> Vec<FocusStep> {
        data.iter()
            .zip(0..)
            .map(|(&(position, value, stars), index)| FocusStep {
                index,
                position,
                value,
                star_count: Some(stars),
                hfr_px: Some(value),
                fwhm_px: None,
                exposure_s: 1.0,
                rejected: false,
                preview: None,
            })
            .collect()
    }

    /// Measured with Sky Simulator on a Raspberry Pi 5: the two outer steps saw noise.
    const NOISY: [(i32, f64, u32); 9] = [
        (23100, 1.767, 1),
        (23400, 3.193, 6),
        (23700, 4.221, 15),
        (24000, 3.895, 33),
        (24300, 3.123, 55),
        (24600, 2.452, 84),
        (24900, 1.312, 270),
        (25200, 1.324, 260),
        (25500, 2.218, 90),
    ];

    #[test]
    fn noise_far_from_focus_is_left_out_and_the_rest_fits() {
        let steps = steps(&NOISY);
        let marks = unreliable(&steps);
        assert_eq!(
            marks,
            [true, true, false, false, false, false, false, false, false]
        );
        let points: Vec<FocusPoint> = steps
            .iter()
            .zip(&marks)
            .filter(|(_, mark)| !**mark)
            .map(|(step, _)| FocusPoint {
                position: step.position,
                value: step.value,
            })
            .collect();
        let options = RunOptions::default();
        let fitted = fit(&points, options.fit, Goal::Minimize).unwrap();
        assert!(
            (24_950.0..25_150.0).contains(&fitted.position),
            "{fitted:?}"
        );
        assert!(fitted.r_squared > options.min_r_squared, "{fitted:?}");
    }

    #[test]
    fn a_sparse_field_and_a_plain_curve_keep_every_step() {
        // Few stars everywhere, and a rich field whose edge steps are scarce but still large.
        for data in [
            &[
                (1, 5.0, 3),
                (2, 3.0, 4),
                (3, 2.0, 5),
                (4, 3.0, 4),
                (5, 2.9, 3),
            ],
            &[
                (1, 9.0, 5),
                (2, 6.0, 40),
                (3, 2.0, 400),
                (4, 6.0, 40),
                (5, 9.0, 5),
            ],
        ] {
            assert!(!unreliable(&steps(data)).contains(&true), "{data:?}");
        }
    }

    #[test]
    fn steps_without_stars_never_count_and_contrast_is_untouched() {
        let mut data = steps(&[(1, 0.0, 0), (2, 3.0, 9), (3, 2.0, 9)]);
        assert_eq!(unreliable(&data), [true, false, false]);
        for step in &mut data {
            step.star_count = None;
        }
        assert!(!unreliable(&data).contains(&true));
    }

    #[test]
    fn a_sweep_that_ends_near_the_optimum_goes_on_until_both_sides_are_covered() {
        let options = RunOptions::default();
        let value = |x: i32| 1.0 + f64::from((x - 50_000).abs()) / 100.0;
        let mut data: Vec<_> = (0..9)
            .map(|i| 49_100 + i * 100)
            .map(|x| (x, value(x), 100))
            .collect();
        let mut added = Vec::new();
        while let Some(next) = extension(&steps(&data), &options, 0, 100_000) {
            added.push(next);
            data.push((next, value(next), 100));
        }
        assert_eq!(added, [50_000, 50_100, 50_200]);
    }

    #[test]
    fn extending_stops_at_the_travel_limit_at_noise_and_after_twice_the_samples() {
        let options = RunOptions {
            samples: 5,
            ..RunOptions::default()
        };
        let falling: Vec<_> = (0..5).map(|i| (i * 100, 9.0 - f64::from(i), 100)).collect();
        assert_eq!(extension(&steps(&falling), &options, 0, 1000), Some(500));
        assert_eq!(extension(&steps(&falling), &options, 0, 450), None);
        let long: Vec<_> = (0..10)
            .map(|i| (i * 100, 99.0 - f64::from(i), 100))
            .collect();
        assert_eq!(extension(&steps(&long), &options, 0, 9000), None);
        // The best step is the last usable one and the step beyond it saw no stars.
        let dark = [
            (0, 9.0, 90),
            (100, 8.0, 95),
            (200, 7.0, 99),
            (300, 6.0, 100),
            (400, 0.0, 0),
        ];
        assert_eq!(extension(&steps(&dark), &options, 0, 9000), None);
        let contrast = RunOptions {
            metric: Metric::Contrast,
            ..options
        };
        assert_eq!(
            extension(&steps(&falling), &contrast, -500, 1000),
            Some(-100)
        );
    }
}
