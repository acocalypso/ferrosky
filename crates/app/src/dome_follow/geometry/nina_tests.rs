// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2016–2026 Stefan Berg and the N.I.N.A. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: https://github.com/isbeorn/nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Test/Dome/DomeSynchronizationTest.cs

//! Golden cases from N.I.N.A.'s `DomeSynchronizationTest`.
//!
//! Upstream converts a horizontal pointing into JNOW RA/Dec with the current sidereal time and
//! lets `TargetDomeCoordinates` derive the hour angle again. These ports feed the equivalent
//! hour angle and declination directly. The celestial pole is singular in that round trip; the
//! upstream expectations there describe the counterweight-down position, hour angle +6 h,
//! which [`pole`] supplies explicitly.

use super::*;

/// Upstream `DEGREES_EPSILON`.
const EPSILON_DEG: f64 = 0.1;

/// `MountTypeEnum.EQUATORIAL` maps to a German mount, `FORK_ON_WEDGE` to a polar fork.
const EQUATORIAL: AlignmentMode = AlignmentMode::GermanPolar;
const FORK_ON_WEDGE: AlignmentMode = AlignmentMode::Polar;

/// Upstream `Initialize` arguments with their defaults.
#[derive(Clone, Copy)]
struct Site {
    mode: AlignmentMode,
    radius: f64,
    gem: f64,
    dec_offset: f64,
    lateral: f64,
    north: f64,
    east: f64,
    up: f64,
    latitude: f64,
}

impl Default for Site {
    fn default() -> Self {
        Self {
            mode: EQUATORIAL,
            radius: 1000.0,
            gem: 0.0,
            dec_offset: 0.0,
            lateral: 0.0,
            north: 0.0,
            east: 0.0,
            up: 0.0,
            latitude: 41.3,
        }
    }
}

/// Telescope pointing as hour angle and declination in degrees.
#[derive(Clone, Copy)]
struct Pointing {
    hour_angle: f64,
    declination: f64,
}

impl Site {
    fn settings(self) -> DomeSettings {
        DomeSettings {
            radius_mm: self.radius,
            mount_north_mm: self.north,
            mount_east_mm: self.east,
            mount_up_mm: self.up,
            gem_axis_mm: self.gem,
            dec_offset_mm: self.dec_offset,
            lateral_axis_mm: self.lateral,
            ..DomeSettings::default()
        }
    }

    /// Upstream `GetCoordinatesFromAltAz`, without refraction.
    fn pointing_at(self, altitude: f64, azimuth: f64) -> Pointing {
        let (lat, alt, az) = (
            self.latitude.to_radians(),
            altitude.to_radians(),
            azimuth.to_radians(),
        );
        let declination = (alt.sin() * lat.sin() + alt.cos() * lat.cos() * az.cos()).asin();
        let hour_angle =
            (-az.sin() * alt.cos()).atan2(lat.cos() * alt.sin() - lat.sin() * alt.cos() * az.cos());
        Pointing {
            hour_angle: hour_angle.to_degrees(),
            declination: declination.to_degrees(),
        }
    }

    /// The celestial pole above this site in the counterweight-down position.
    fn pole(self) -> Pointing {
        Pointing {
            hour_angle: 90.0,
            declination: 90.0_f64.copysign(self.latitude),
        }
    }

    /// Upstream `CalculateCoordinates`.
    fn calculate(self, pointing: Pointing, pier: PierSide) -> DomePoint {
        target_coordinates(
            &self.settings(),
            self.mode,
            Angle::from_deg(self.latitude),
            Angle::from_deg(pointing.hour_angle),
            Angle::from_deg(pointing.declination),
            pier,
        )
        .unwrap()
    }

    fn azimuth(self, pointing: Pointing, pier: PierSide) -> f64 {
        self.calculate(pointing, pier).azimuth_deg.unwrap()
    }
}

const PIERS: [PierSide; 2] = [PierSide::East, PierSide::West];

/// Upstream `Angle.Equals(that, tolerance)`: compares on the circle.
fn assert_angle(actual: f64, expected: f64, context: &str) {
    let difference = (actual - expected + 180.0).rem_euclid(360.0) - 180.0;
    assert!(
        difference.abs() <= EPSILON_DEG,
        "{context}: got {actual}°, expected {expected}°"
    );
}

#[test]
fn centered_scope_altitude_preserves_elevation_and_sign() {
    let site = Site {
        latitude: 0.0,
        ..Site::default()
    };
    for (sidereal_hours, expected) in [
        (4.0, 30.0),
        (20.0, 30.0),
        (8.0, -30.0),
        (16.0, -30.0),
        (6.0, 0.0),
        (18.0, 0.0),
        (0.0, 90.0),
        (12.0, -90.0),
    ] {
        // Coordinates (0 h, 0°) at the given sidereal time.
        let pointing = Pointing {
            hour_angle: sidereal_hours * 15.0,
            declination: 0.0,
        };
        for pier in PIERS {
            let altitude = site.calculate(pointing, pier).altitude_deg;
            assert!(
                (altitude - expected).abs() < 0.001,
                "LST {sidereal_hours} h {pier:?}: got {altitude}°, expected {expected}°"
            );
        }
    }
}

#[test]
fn meridian_alt_az() {
    let site = Site::default();
    let pointing = site.pointing_at(site.latitude.abs() + 10.0, 0.0);
    for pier in PIERS {
        let result = site.calculate(pointing, pier);
        assert_angle(result.azimuth_deg.unwrap(), 0.0, "azimuth");
        assert_angle(result.altitude_deg, site.latitude.abs() + 10.0, "altitude");
    }
}

#[test]
fn meridian_alt_az_southern_hemisphere() {
    let site = Site {
        latitude: -41.3,
        ..Site::default()
    };
    let pointing = site.pointing_at(site.latitude.abs() + 10.0, 180.0);
    for pier in PIERS {
        assert_angle(site.azimuth(pointing, pier), 180.0, "azimuth");
    }
}

#[test]
fn meridian_eq() {
    for length in [200.0, 400.0, 600.0] {
        let site = Site {
            gem: length,
            ..Site::default()
        };
        let pointing = site.pointing_at(site.latitude.abs() + 10.0, 0.0);
        let east = site.azimuth(pointing, PierSide::East);
        let west = site.azimuth(pointing, PierSide::West);
        assert_angle(east, -west, &format!("GEM {length} mirrored"));
        assert!((0.0..=90.0).contains(&east), "GEM {length}: east {east}°");
    }
}

#[test]
fn meridian_eq_southern_hemisphere() {
    // Upstream keeps the default northern site here and points due south.
    for length in [200.0, 400.0, 600.0] {
        let site = Site {
            gem: length,
            ..Site::default()
        };
        let pointing = site.pointing_at(site.latitude.abs() + 10.0, 180.0);
        let east = site.azimuth(pointing, PierSide::East);
        let west = site.azimuth(pointing, PierSide::West);
        assert_angle(east, -west, &format!("GEM {length} mirrored"));
        assert!((90.0..=180.0).contains(&east), "GEM {length}: east {east}°");
    }
}

fn celestial_equator(latitude: f64) {
    let site = Site {
        latitude,
        ..Site::default()
    };
    for azimuth in [15.0, -15.0, 35.0, -40.0, 80.0, 90.0, -90.0] {
        let pointing = site.pointing_at(0.0, azimuth);
        for pier in PIERS {
            assert_angle(
                site.azimuth(pointing, pier),
                azimuth,
                &format!("latitude {latitude} azimuth {azimuth} {pier:?}"),
            );
        }
    }
}

#[test]
fn celestial_equator_alt_az() {
    celestial_equator(41.3);
}

#[test]
fn celestial_equator_alt_az_southern_hemisphere() {
    celestial_equator(-41.3);
}

#[test]
fn north_offset_alt_az() {
    let site = Site {
        north: 500.0,
        ..Site::default()
    };
    for (azimuth, expected) in [(90.0, 60.0), (-90.0, -60.0)] {
        let pointing = site.pointing_at(0.0, azimuth);
        for pier in PIERS {
            assert_angle(
                site.azimuth(pointing, pier),
                expected,
                &format!("{azimuth} {pier:?}"),
            );
        }
    }
}

#[test]
fn lateral_offset_celestial_pole() {
    let (radius, lateral) = (1000.0_f64, 500.0_f64);
    let site = Site {
        lateral,
        ..Site::default()
    };
    let distance = (radius * radius - lateral * lateral).sqrt();
    let north = distance * site.latitude.to_radians().cos();
    let expected = lateral.atan2(north).to_degrees();
    let east = site.calculate(site.pole(), PierSide::East);
    let west = site.calculate(site.pole(), PierSide::West);
    assert_angle(east.azimuth_deg.unwrap(), expected, "east");
    assert_angle(west.azimuth_deg.unwrap(), -expected, "west");
    let altitude = (distance * site.latitude.to_radians().sin() / radius)
        .asin()
        .to_degrees();
    assert_angle(east.altitude_deg, altitude, "east altitude");
    assert_angle(west.altitude_deg, altitude, "west altitude");
}

#[test]
fn lateral_offset_celestial_pole_southern_hemisphere() {
    let (radius, lateral) = (1000.0_f64, 500.0_f64);
    let site = Site {
        lateral,
        latitude: -41.3,
        ..Site::default()
    };
    let distance = (radius * radius - lateral * lateral).sqrt();
    let south = distance * site.latitude.to_radians().cos();
    let expected = (lateral / south).atan().to_degrees();
    assert_angle(
        site.azimuth(site.pole(), PierSide::East),
        180.0 + expected,
        "east",
    );
    assert_angle(
        site.azimuth(site.pole(), PierSide::West),
        180.0 - expected,
        "west",
    );
}

#[test]
fn north_offset_alt_az_at_the_pole() {
    for length in [0.0, 200.0, 400.0] {
        let site = Site {
            gem: length,
            north: 500.0,
            ..Site::default()
        };
        for pier in PIERS {
            assert_angle(
                site.azimuth(site.pole(), pier),
                0.0,
                &format!("GEM {length} {pier:?}"),
            );
        }
    }
}

#[test]
fn fork_on_wedge_straight() {
    let site = Site {
        mode: FORK_ON_WEDGE,
        ..Site::default()
    };
    for pier in PIERS {
        assert_angle(site.azimuth(site.pole(), pier), 0.0, &format!("{pier:?}"));
    }
}

#[test]
fn fork_on_wedge_straight_horizontal_offset() {
    let radius = 1000.0_f64;
    for offset in [-500.0_f64, -250.0, 250.0, 500.0] {
        let site = Site {
            mode: FORK_ON_WEDGE,
            dec_offset: offset,
            ..Site::default()
        };
        // Upstream sets RA to the sidereal time so the fork is not rotated about the RA axis.
        let pointing = Pointing {
            hour_angle: 0.0,
            declination: 90.0,
        };
        let distance = (radius * radius - offset * offset).sqrt();
        let projected = site.latitude.to_radians().cos() * distance;
        let expected = (offset / projected).atan().to_degrees();
        for pier in PIERS {
            assert_angle(
                site.azimuth(pointing, pier),
                expected,
                &format!("offset {offset} {pier:?}"),
            );
        }
    }
}

#[test]
fn dome_too_small() {
    // Upstream only checks that this configuration computes without an error.
    let site = Site {
        gem: 370.0,
        north: -30.0,
        east: 35.0,
        up: 40.0,
        ..Site::default()
    };
    let result = site.calculate(site.pointing_at(64.0, 208.0), PierSide::West);
    assert!(result.azimuth_deg.is_some_and(f64::is_finite));
}
