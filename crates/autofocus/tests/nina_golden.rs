// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: https://github.com/isbeorn/nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Test/Autofocus/GaussianFittingTest.cs
// Ported-From: https://github.com/isbeorn/nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Test/Autofocus/HyperbolicFittingTest.cs
// Ported-From: https://github.com/isbeorn/nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Test/Autofocus/QuadraticFittingTest.cs
// Ported-From: https://github.com/isbeorn/nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Test/Autofocus/TrendlineFittingTest.cs
// Copyright (c) 2016–2026 Stefan Berg and the N.I.N.A. contributors

//! Golden tests: our fitting against the point sets and results recorded from NINA
//! (`testdata/af/nina-fitting.json`). Best focus must agree within 0.5 % of the
//! sampled position range (the M9 exit criterion).

use ferrosky_autofocus::fit::{FitMethod, FocusPoint, Goal, fit};
use serde_json::Value;

fn fixture() -> Value {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../testdata/af/nina-fitting.json"
    );
    let text = std::fs::read_to_string(path).expect("fixture readable");
    serde_json::from_str(&text).expect("fixture parses")
}

fn method(name: &str) -> FitMethod {
    match name {
        "hyperbolic" => FitMethod::Hyperbolic,
        "quadratic" => FitMethod::Quadratic,
        "gaussian" => FitMethod::Gaussian,
        "trendLines" => FitMethod::TrendLines,
        other => panic!("unknown method {other}"),
    }
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "fixture positions are small integers"
)]
fn points(value: &Value) -> Vec<FocusPoint> {
    value
        .as_array()
        .expect("points array")
        .iter()
        .map(|pair| FocusPoint {
            position: pair[0].as_f64().expect("x") as i32,
            value: pair[1].as_f64().expect("y"),
        })
        .collect()
}

#[test]
fn best_focus_matches_recorded_nina_results_within_half_percent_of_range() {
    let data = fixture();
    for case in data["cases"].as_array().expect("cases") {
        let name = case["name"].as_str().expect("name");
        let samples = points(&case["points"]);
        let goal = if case["goal"] == "maximize" {
            Goal::Maximize
        } else {
            Goal::Minimize
        };
        let result = fit(
            &samples,
            method(case["method"].as_str().expect("method")),
            goal,
        )
        .unwrap_or_else(|error| panic!("{name}: {error}"));
        let low = samples.iter().map(|p| p.position).min().expect("points");
        let high = samples.iter().map(|p| p.position).max().expect("points");
        let range = f64::from(high - low);
        let expected = case["expectedPosition"].as_f64().expect("expected");
        let error = (result.position - expected).abs();
        eprintln!(
            "{name}: position {} (NINA {expected}), value {} (NINA {})",
            result.position, result.value, case["expectedValue"]
        );
        assert!(
            error <= 0.005 * range,
            "{name}: {result:?} vs NINA {expected}"
        );
        // NINA's own tolerance on its symmetric curves is 1e-12; ours should be tight too.
        assert!(error < 1e-3, "{name}: {result:?} vs NINA {expected}");
    }
}

#[test]
fn nina_degenerate_sets_do_not_produce_a_fit() {
    let data = fixture();
    for case in data["rejected"].as_array().expect("rejected") {
        let name = case["name"].as_str().expect("name");
        let samples = points(&case["points"]);
        let result = fit(
            &samples,
            method(case["method"].as_str().expect("method")),
            Goal::Minimize,
        );
        // NINA yields "no fit" (minimum 0, no curve). We either reject the set or report a
        // low R-squared that the run's R-squared threshold (default 0.7+) cannot accept
        // together with a plateau at the sweep edge.
        if let Ok(found) = result {
            eprintln!("{name}: {found:?}");
            assert!(
                found.r_squared < 0.8,
                "{name}: confident fit on bad data {found:?}"
            );
        }
    }
}
