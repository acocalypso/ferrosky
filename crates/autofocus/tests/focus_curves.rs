// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use ferrosky_autofocus::fit::{FitError, FitMethod, FocusPoint, Goal, fit};

fn sweep(center: i32, shape: impl Fn(f64) -> f64) -> Vec<FocusPoint> {
    (-5..=5)
        .map(|step| FocusPoint {
            position: center + step * 25,
            value: shape(f64::from(step)),
        })
        .collect()
}

#[test]
fn all_models_locate_a_bracketed_extremum() {
    let center = 1_800_000_000;
    let samples = sweep(center, |x| 2.7 + 0.35 * x * x);
    for (method, prediction) in [
        (FitMethod::TrendLines, 0.85),
        (FitMethod::Quadratic, 0.999_999),
        (FitMethod::TrendQuadratic, 0.9),
        (FitMethod::Hyperbolic, 0.9),
        (FitMethod::TrendHyperbolic, 0.9),
        (FitMethod::Gaussian, 0.95),
    ] {
        let result = fit(&samples, method, Goal::Minimize).unwrap();
        assert!(
            (result.position - f64::from(center)).abs() < 0.001,
            "{method:?}: {result:?}"
        );
        assert!(result.r_squared >= prediction, "{method:?}: {result:?}");
    }
}

#[test]
fn nonlinear_models_resolve_off_grid_curve_vertices_and_quality() {
    let center = 31_000;
    let valley = sweep(center, |x| 2.0 * ((x + 0.28) / 1.65).hypot(1.0));
    let peak = sweep(center, |x| {
        0.7 + 4.0 * (-0.5 * ((x - 0.36) / 1.45).powi(2)).exp()
    });
    for (samples, method, goal, position, value) in [
        (
            &valley,
            FitMethod::Hyperbolic,
            Goal::Minimize,
            30_993.0,
            2.0,
        ),
        (&peak, FitMethod::Gaussian, Goal::Maximize, 31_009.0, 4.7),
    ] {
        let result = fit(samples, method, goal).unwrap();
        assert!((result.position - position).abs() < 0.001, "{result:?}");
        assert!((result.value - value).abs() < 0.0001, "{result:?}");
        assert!(result.r_squared > 0.999_999, "{result:?}");
    }
}

#[test]
fn maximization_and_repeated_positions_work_for_the_trend_and_quadratic_families() {
    let mut peak = sweep(-400, |x| 10.0 - x.abs());
    peak.reverse();
    peak.extend([
        FocusPoint {
            position: -400,
            value: 9.0,
        },
        FocusPoint {
            position: -400,
            value: 11.0,
        },
    ]);
    let result = fit(&peak, FitMethod::TrendLines, Goal::Maximize).unwrap();
    assert!((result.position + 400.0).abs() < 1e-8);
    assert!((result.value - 10.0).abs() < 1e-8);
    assert!(result.r_squared > 0.999_999);
    for method in [
        FitMethod::Quadratic,
        FitMethod::TrendQuadratic,
        FitMethod::TrendHyperbolic,
    ] {
        let result = fit(&peak, method, Goal::Maximize).unwrap();
        assert!((result.position + 400.0).abs() < 1e-3, "{result:?}");
    }
}

#[test]
fn degenerate_or_unbracketed_observations_return_explanatory_errors() {
    let flat = sweep(150, |_| 1.5);
    let monotonic = sweep(150, |x| x + 7.0);
    let points = sweep(150, |x| x * x);
    assert_eq!(
        fit(&flat, FitMethod::Hyperbolic, Goal::Minimize),
        Err(FitError::Flat)
    );
    assert_eq!(
        fit(&monotonic, FitMethod::Quadratic, Goal::Minimize),
        Err(FitError::Unbracketed)
    );
    assert_eq!(
        fit(&points[..4], FitMethod::Gaussian, Goal::Minimize),
        Err(FitError::InsufficientPoints {
            required: 5,
            actual: 4
        })
    );
    assert_eq!(
        fit(
            &[FocusPoint {
                position: 100,
                value: f64::NAN
            }],
            FitMethod::Quadratic,
            Goal::Minimize
        ),
        Err(FitError::NonFinite { position: 100 })
    );
    let low_signal = sweep(i32::MIN + 130, |x| (2.0 + x * x) * 1e-250);
    let result = fit(&low_signal, FitMethod::Quadratic, Goal::Minimize).unwrap();
    assert!((result.position - f64::from(i32::MIN + 130)).abs() < 1e-7);
    assert!((result.value / 1e-250 - 2.0).abs() < 1e-8);
}

#[test]
fn the_sampled_curve_covers_the_sweep_and_touches_the_optimum() {
    use ferrosky_autofocus::fit::fit_with_curve;
    let samples = sweep(30_000, |x| 2.7 + 0.35 * x * x);
    let (result, curve) = fit_with_curve(&samples, FitMethod::Quadratic, Goal::Minimize).unwrap();
    assert_eq!(
        result,
        fit(&samples, FitMethod::Quadratic, Goal::Minimize).unwrap()
    );
    assert_eq!(curve.samples.len(), 64);
    assert_eq!(curve.samples[0][0], 29_875.0);
    assert_eq!(curve.samples[63][0], 30_125.0);
    let lowest = curve
        .samples
        .iter()
        .map(|sample| sample[1])
        .fold(f64::MAX, f64::min);
    assert!((lowest - 2.7).abs() < 0.01, "{lowest}");
    assert!((curve.samples[0][1] - (2.7 + 0.35 * 25.0)).abs() < 1e-6);
}
