// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Stats/Phd2GoldenStatsTests.cs

//! Port of `Stats/Phd2GoldenStatsTests.cs`: the `guiding_stats` ports against results of the
//! compiled PHD2 sources (exact comparison).

mod support;

use ferrosky_guide_engine::stats::axis_stats::{AxisStats, WindowedAxisStats};
use ferrosky_guide_engine::stats::descriptive_stats::DescriptiveStats;
use ferrosky_guide_engine::stats::filters::{HighPassFilter, LowPassFilter};
use serde_json::Value;
use support::golden_data::{self, GoldenExt};

fn axis_stats_match_phd2(case_name: &str) {
    let c = golden_data::case("stats", case_name);
    let mut w = WindowedAxisStats::new(c.i("window"));
    let mut n = 0;
    for op in c["ops"].as_array().expect("ops") {
        n += 1;
        match op.s("op").as_str() {
            "add" => w.add_guide_info(op.d("t"), op.d("pos"), op.d("guide")),
            "window" => assert!(w.change_window_size(op.i("size"))),
            "removeOldest" => w.remove_oldest_entry(),
            "state" => assert_state(&w, op, n),
            _ => {}
        }
    }
}

fn assert_state(w: &AxisStats, op: &Value, n: i32) {
    let fit = w.get_linear_fit_results_with_sigma();
    let because = format!("op {n}");
    assert_eq!(w.count(), op.i("count"), "{because}");
    assert_eq!(w.sum(), op.d("sum"), "{because}");
    assert_eq!(w.mean(), op.d("mean"), "{because}");
    assert_eq!(w.variance(), op.d("variance"), "{because}");
    assert_eq!(w.sigma(), op.d("sigma"), "{because}");
    assert_eq!(w.population_sigma(), op.d("popSigma"), "{because}");
    assert_eq!(w.median(), op.d("median"), "{because}");
    assert_eq!(w.min_displacement(), op.d("minDisp"), "{because}");
    assert_eq!(w.max_displacement(), op.d("maxDisp"), "{because}");
    assert_eq!(w.max_delta(), op.d("maxDelta"), "{because}");
    assert_eq!(w.move_count(), op.i("moves"), "{because}");
    assert_eq!(w.reversal_count(), op.i("reversals"), "{because}");
    same(fit.slope, op.d("slope"), &because);
    same(fit.intercept, op.d("intercept"), &because);
    same(fit.sigma, op.d("fitSigma"), &because);
    same(fit.r2, op.d("r2"), &because);
}

fn same(actual: f64, expected: f64, because: &str) {
    if expected.is_nan() {
        assert!(actual.is_nan(), "{because}");
    } else {
        assert_eq!(actual, expected, "{because}");
    }
}

#[test]
fn axis_stats_match_phd2_windowed7() {
    axis_stats_match_phd2("windowed7");
}

#[test]
fn axis_stats_match_phd2_negative() {
    axis_stats_match_phd2("negative");
}

#[test]
fn descriptive_stats_and_filters_match_phd2() {
    let c = golden_data::case("stats", "descriptive");
    let mut ds = DescriptiveStats::new();
    let mut hpf = HighPassFilter::new(1.0, 2.0);
    let mut lpf = LowPassFilter::new(6.0, 2.0);
    let mut hpf2 = HighPassFilter::new(10.0, 0.5);
    let mut lpf2 = LowPassFilter::new(3.0, 0.5);
    for op in c["ops"].as_array().expect("ops") {
        let v = op.d("v");
        ds.add_value(v);
        assert_eq!(hpf.add_value(v), op.d("hpf"));
        assert_eq!(lpf.add_value(v), op.d("lpf"));
        assert_eq!(hpf2.add_value(v), op.d("hpf2"));
        assert_eq!(lpf2.add_value(v), op.d("lpf2"));
        assert_eq!(ds.count(), op.i("count"));
        assert_eq!(ds.mean(), op.d("mean"));
        assert_eq!(ds.sum(), op.d("sum"));
        assert_eq!(ds.minimum(), op.d("min"));
        assert_eq!(ds.maximum(), op.d("max"));
        assert_eq!(ds.variance(), op.d("variance"));
        same(ds.sigma(), op.d("sigma"), "sigma");
        assert_eq!(ds.population_sigma(), op.d("popSigma"));
        assert_eq!(ds.max_delta(), op.d("maxDelta"));
        assert_eq!(ds.last_value(), op.d("last"));
    }
}
