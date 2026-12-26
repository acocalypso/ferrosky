// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: https://github.com/isbeorn/nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Sequencer/Trigger/Autofocus/AutofocusAfterHFRIncreaseTrigger.cs
// Copyright (c) 2016–2026 Stefan Berg and the N.I.N.A. contributors

//! Half-flux radius trend since the last autofocus run.

use std::collections::VecDeque;

const SAMPLE_LIMIT: usize = 1_000;

/// Bounded HFR history preserving the lowest valid measurement since the last focus.
#[derive(Default)]
pub struct HfrTrend {
    recent: VecDeque<f64>,
    lowest: Option<f64>,
}

impl HfrTrend {
    /// Append the next chronological HFR measurement.
    pub fn record(&mut self, hfr: f64) {
        if hfr.is_finite() && hfr > 0.0 {
            self.lowest = Some(self.lowest.map_or(hfr, |value| value.min(hfr)));
            if self.recent.len() == SAMPLE_LIMIT {
                self.recent.pop_front();
            }
            self.recent.push_back(hfr);
        }
    }

    /// Return the percentage above the lowest measured HFR, using a straight-line
    /// fit of the latest `sample_size` valid samples to estimate the current HFR.
    /// At least three measurements are required.
    #[must_use]
    pub fn increase_percent(&self, sample_size: u32) -> Option<f64> {
        increase_percent(self.recent.iter().rev().copied(), sample_size, self.lowest?)
    }
}

fn increase_percent(
    latest_first: impl Iterator<Item = f64>,
    sample_size: u32,
    baseline: f64,
) -> Option<f64> {
    let mut count = 0;
    let mut sum_x = 0.0;
    let mut sum_y = 0.0;
    let mut sum_xx = 0.0;
    let mut sum_xy = 0.0;
    for y in latest_first.take(usize::try_from(sample_size).ok()?) {
        // The latest measurement is at x = 0, so its fitted value is the intercept.
        let x = f64::from(count);
        sum_x += x;
        sum_y += y;
        sum_xx += x * x;
        sum_xy += x * y;
        count += 1;
    }
    if count < 3 {
        return None;
    }
    let count = f64::from(count);
    let slope = (count * sum_xy - sum_x * sum_y) / (count * sum_xx - sum_x * sum_x);
    let current = (sum_y - slope * sum_x) / count;
    let percent = ((current / baseline - 1.0) * 10_000.0).round_ties_even() / 100.0;
    percent.is_finite().then_some(percent)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hfr_trend_uses_the_recent_fit_and_all_valid_measurements_for_baseline() {
        let increase = |samples: &[f64], size| {
            let mut trend = HfrTrend::default();
            for &sample in samples {
                trend.record(sample);
            }
            trend.increase_percent(size)
        };
        assert_eq!(increase(&[1.0, 2.0, 3.0, 4.0, f64::NAN], 3), Some(300.0));
        assert_eq!(increase(&[1.0, 3.0, 1.0], 3), Some(66.67));
        assert_eq!(increase(&[1.0, 0.0, f64::INFINITY, 2.0], 10), None);
        assert_eq!(increase(&[1.0, 2.0, 3.0], 2), None);
    }

    #[test]
    fn rolling_history_keeps_the_baseline_after_evicting_old_measurements() {
        let mut trend = HfrTrend::default();
        trend.record(1.0);
        for _ in 0..SAMPLE_LIMIT {
            trend.record(2.0);
        }
        assert_eq!(trend.recent.len(), SAMPLE_LIMIT);
        assert_eq!(trend.increase_percent(3), Some(100.0));
    }
}
