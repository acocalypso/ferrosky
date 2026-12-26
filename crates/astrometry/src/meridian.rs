// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Hour angle, meridian crossing, pier side and airmass.

use ferrosky_core::coords::PierSide;
use ferrosky_core::units::Angle;
use std::time::Duration;

/// Sidereal seconds per solar second.
const SIDEREAL_RATE: f64 = 1.002_737_909_350_795;

/// Hour angle `LST - RA` wrapped into `[-180, 180)` degrees.
#[must_use]
pub fn hour_angle(ra: Angle, lst: Angle) -> Angle {
    (lst - ra).wrap_pm180()
}

/// Solar time until the next meridian transit, in `[0, 24h)` sidereal scaled by the sidereal rate.
#[must_use]
pub fn time_to_meridian(ra_jnow: Angle, lst: Angle) -> Duration {
    let sidereal_hours = (ra_jnow - lst).wrap_0_360().hours();
    let secs = sidereal_hours * 3600.0 / SIDEREAL_RATE;
    Duration::from_secs_f64(secs.max(0.0))
}

/// Pier side a German equatorial mount is expected to take: HA in `[0, 12h)` is west.
#[must_use]
pub fn expected_pier_side(ra_jnow: Angle, lst: Angle) -> PierSide {
    if hour_angle(ra_jnow, lst).deg() >= 0.0 {
        PierSide::West
    } else {
        PierSide::East
    }
}

/// Relative airmass (Kasten and Young 1989); `None` below the horizon.
#[must_use]
pub fn airmass(alt: Angle) -> Option<f64> {
    let h = alt.deg();
    if h.is_nan() || h < 0.0 {
        return None;
    }
    Some(1.0 / (alt.rad().sin() + 0.505_72 * (h + 6.079_95).powf(-1.6364)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hour_angle_and_side() {
        let ha = hour_angle(Angle::from_hours(10.0), Angle::from_hours(12.0));
        assert!((ha.hours() - 2.0).abs() < 1e-12);
        assert_eq!(
            expected_pier_side(Angle::from_hours(10.0), Angle::from_hours(12.0)),
            PierSide::West
        );
        assert_eq!(
            expected_pier_side(Angle::from_hours(14.0), Angle::from_hours(12.0)),
            PierSide::East
        );
        assert_eq!(
            expected_pier_side(Angle::from_hours(12.0), Angle::from_hours(12.0)),
            PierSide::West
        );
        let wrapped = hour_angle(Angle::from_hours(23.0), Angle::from_hours(1.0));
        assert!((wrapped.hours() - 2.0).abs() < 1e-12);
    }

    #[test]
    fn meridian_timing() {
        let d = time_to_meridian(Angle::from_hours(13.0), Angle::from_hours(12.0));
        assert!((d.as_secs_f64() - 3600.0 / SIDEREAL_RATE).abs() < 1e-6);
        let d = time_to_meridian(Angle::from_hours(11.0), Angle::from_hours(12.0));
        assert!((d.as_secs_f64() - 23.0 * 3600.0 / SIDEREAL_RATE).abs() < 1e-6);
        assert_eq!(
            time_to_meridian(Angle::from_hours(5.0), Angle::from_hours(5.0)),
            Duration::ZERO
        );
    }

    #[test]
    fn airmass_values() {
        assert!((airmass(Angle::from_deg(90.0)).unwrap() - 1.0).abs() < 2e-3);
        assert!((airmass(Angle::from_deg(30.0)).unwrap() - 2.0).abs() < 0.01);
        assert!(airmass(Angle::from_deg(-1.0)).is_none());
    }
}
