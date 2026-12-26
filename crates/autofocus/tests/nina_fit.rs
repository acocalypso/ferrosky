// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: https://github.com/isbeorn/nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Test/Autofocus/GaussianFittingTest.cs
// Ported-From: https://github.com/isbeorn/nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Test/Autofocus/HyperbolicFittingTest.cs
// Ported-From: https://github.com/isbeorn/nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Test/Autofocus/QuadraticFittingTest.cs
// Copyright (c) 2016–2026 Stefan Berg and the N.I.N.A. contributors

use ferrosky_autofocus::fit::{FitMethod, FocusPoint, Goal, fit};

fn points(values: [f64; 9]) -> Vec<FocusPoint> {
    (1..=9)
        .zip(values)
        .map(|(position, value)| FocusPoint { position, value })
        .collect()
}

#[test]
fn nina_reference_curves_locate_the_same_focus() {
    let valley = points([18.0, 11.0, 6.0, 3.0, 2.0, 3.0, 6.0, 11.0, 18.0]);
    let peak = points([2.0, 3.0, 6.0, 11.0, 19.0, 11.0, 6.0, 3.0, 2.0]);
    for (samples, method, goal) in [
        (&valley, FitMethod::Quadratic, Goal::Minimize),
        (&valley, FitMethod::Hyperbolic, Goal::Minimize),
        (&peak, FitMethod::Gaussian, Goal::Maximize),
    ] {
        let result = fit(samples, method, goal).unwrap();
        // These upstream samples are symmetric, so any optimizer should agree
        // much more closely than the positions are spaced.
        assert!(
            (result.position - 5.0).abs() < 0.04,
            "{method:?}: {result:?}"
        );
    }
}
