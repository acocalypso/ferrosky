// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Algorithms/DecGuideModeFilterTests.cs

//! Port of `Algorithms/DecGuideModeFilterTests.cs`.

use ferrosky_guide_engine::algorithms::dec_guide_mode_filter;
use ferrosky_guide_engine::core::{DecGuideMode, GuideDirection};

#[test]
fn filters_algorithm_moves() {
    use DecGuideMode as M;
    use GuideDirection as D;
    let cases = [
        (M::Off, D::North, 0),
        (M::Off, D::South, 0),
        (M::Auto, D::North, 300),
        (M::Auto, D::South, 300),
        (M::North, D::North, 300),
        (M::North, D::South, 0),
        (M::South, D::North, 0),
        (M::South, D::South, 300),
        (M::Off, D::East, 300),
        (M::North, D::West, 300),
    ];
    for (mode, dir, expected) in cases {
        assert_eq!(
            dec_guide_mode_filter::apply(mode, dir, 300, true),
            expected,
            "{mode:?} {dir:?}"
        );
    }
}

#[test]
fn does_not_filter_calibration_or_manual_moves() {
    assert_eq!(
        dec_guide_mode_filter::apply(DecGuideMode::Off, GuideDirection::North, 300, false),
        300
    );
}
