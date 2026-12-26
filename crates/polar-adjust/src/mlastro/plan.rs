// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) the MLAstroRPA contributors
// Ported-From: nina.plugin.MLAstroRPA@f818062d28171c1aa8762943bbc01c03acbd35bd MLAstroRPA-broker/Broker/BridgeEngine.cs (CreatePlan)
// Ported-From: nina.plugin.MLAstroRPA@f818062d28171c1aa8762943bbc01c03acbd35bd MLAstroRPA-broker/Broker/BridgePayloads.cs (directions)

//! From a measured error to one move of both axes.

use super::{AxisMode, MlastroSettings, Overshoot};

/// A planned move in arcminutes: right and up are positive.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Plan {
    pub(crate) azimuth: f64,
    pub(crate) altitude: f64,
    /// An axis is within the tolerance and stays where it is.
    pub(crate) holds: bool,
    /// The overshoot may look like a finished alignment.
    pub(crate) small_overshoot: bool,
}

/// Plan the correction of `error` (azimuth, altitude) when the total error is above `tolerance`,
/// all in arcminutes. `southern`: the mount stands south of the equator.
pub(crate) fn plan(
    error: [f64; 2],
    tolerance: f64,
    southern: bool,
    settings: &MlastroSettings,
) -> Plan {
    let [mut azimuth, mut altitude] = error.map(f64::abs);
    // A passing axis is not corrected again. When both pass and only their sum does not, the
    // larger one goes on.
    let inside = [azimuth < tolerance, altitude < tolerance];
    let azimuth_leads = azimuth >= altitude;
    match inside {
        [true, true] if azimuth_leads => altitude = 0.0,
        [true, _] => azimuth = 0.0,
        [_, true] => altitude = 0.0,
        [false, false] if settings.axis_mode == AxisMode::Larger => {
            if azimuth_leads {
                altitude = 0.0;
            } else {
                azimuth = 0.0;
            }
        }
        [false, false] => {}
    }

    let step = |error: f64| (error * settings.fraction).min(settings.max_step);
    let up = (error[1] < 0.0) != southern;
    let overshoot = match settings.overshoot {
        Overshoot::Up if up => Some(settings.overshoot_up),
        Overshoot::Down if !up => Some(settings.overshoot_down),
        _ => None,
    }
    .filter(|_| altitude > 0.0);
    let altitude = match overshoot {
        Some(overshoot) => (altitude + overshoot).min(settings.max_step),
        None => step(altitude),
    };
    let rounded = |amount: f64| (amount * 1000.0).round() / 1000.0;
    let signed = |amount: f64, positive: bool| {
        let amount = rounded(amount);
        if positive || amount.abs() <= 0.0 {
            amount
        } else {
            -amount
        }
    };
    Plan {
        // A positive error is corrected to the left.
        azimuth: signed(step(azimuth), error[0] < 0.0),
        altitude: signed(altitude, up),
        holds: inside[0] || inside[1],
        small_overshoot: overshoot.is_some_and(|overshoot| overshoot <= tolerance),
    }
}

#[cfg(test)]
#[allow(clippy::float_cmp, reason = "the values are exact")]
mod tests {
    use super::*;

    fn plain() -> MlastroSettings {
        MlastroSettings {
            overshoot: Overshoot::Off,
            ..MlastroSettings::default()
        }
    }

    fn moves(error: [f64; 2], southern: bool, settings: &MlastroSettings) -> [f64; 2] {
        let plan = plan(error, 1.0, southern, settings);
        [plan.azimuth, plan.altitude]
    }

    #[test]
    fn three_quarters_of_the_error_up_to_the_limit() {
        let settings = plain();
        assert_eq!(moves([20.0, 40.0], false, &settings), [-15.0, -30.0]);
        assert_eq!(moves([-20.0, -40.0], false, &settings), [15.0, 30.0]);
        assert_eq!(moves([20.0, 40.0], true, &settings), [-15.0, 30.0]);
        assert_eq!(moves([200.0, -400.0], false, &settings), [-120.0, 120.0]);
        assert_eq!(moves([1.2345, 0.0], false, &settings), [-0.926, 0.0]);
    }

    #[test]
    fn an_axis_within_the_tolerance_is_held() {
        let settings = plain();
        assert_eq!(moves([0.9, 4.0], false, &settings), [0.0, -3.0]);
        assert_eq!(moves([4.0, 0.9], false, &settings), [-3.0, 0.0]);
        // Only the sum is above the tolerance.
        assert_eq!(moves([0.8, 0.9], false, &settings), [0.0, -0.675]);
        assert_eq!(moves([0.9, 0.8], false, &settings), [-0.675, 0.0]);
        assert!(plan([0.9, 4.0], 1.0, false, &settings).holds);
    }

    #[test]
    fn only_the_larger_error_when_asked() {
        let settings = MlastroSettings {
            axis_mode: AxisMode::Larger,
            ..plain()
        };
        assert_eq!(moves([4.0, 8.0], false, &settings), [0.0, -6.0]);
        assert_eq!(moves([8.0, 4.0], false, &settings), [-6.0, 0.0]);
    }

    #[test]
    fn altitude_overshoots_in_the_chosen_direction() {
        let settings = MlastroSettings::default();
        assert_eq!(moves([4.0, 10.0], false, &settings), [-3.0, -40.0]);
        assert_eq!(moves([4.0, -10.0], false, &settings), [-3.0, 7.5]);
        assert_eq!(moves([4.0, -10.0], true, &settings), [-3.0, -40.0]);
        assert_eq!(moves([0.0, 100.0], false, &settings), [0.0, -120.0]);
        assert_eq!(moves([4.0, 0.0], false, &settings), [-3.0, 0.0]);
        let up = MlastroSettings {
            overshoot: Overshoot::Up,
            ..settings
        };
        assert_eq!(moves([0.0, -10.0], false, &up), [0.0, 15.0]);
        assert!(plan([0.0, -10.0], 5.0, false, &up).small_overshoot);
        assert!(!plan([0.0, -10.0], 1.0, false, &up).small_overshoot);
    }
}
