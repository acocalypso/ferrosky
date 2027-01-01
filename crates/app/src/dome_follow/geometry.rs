// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016–2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: https://github.com/isbeorn/nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/Equipment/MyDome/DomeSynchronization.cs

//! Project the offset optical axis onto the dome sphere.

use std::f64::consts::{FRAC_PI_2, PI};

use ferrosky_core::{coords::PierSide, units::Angle};
use ferrosky_equipment::AlignmentMode;
use ferrosky_profile::settings::DomeSettings;

#[derive(Clone, Copy)]
struct Vector {
    x: f64,
    y: f64,
    z: f64,
}

impl Vector {
    const fn new(x: f64, y: f64, z: f64) -> Self {
        Self { x, y, z }
    }

    fn rotate_x(self, angle: f64) -> Self {
        let (s, c) = angle.sin_cos();
        Self::new(self.x, c * self.y - s * self.z, s * self.y + c * self.z)
    }

    fn rotate_y(self, angle: f64) -> Self {
        let (s, c) = angle.sin_cos();
        Self::new(c * self.x + s * self.z, self.y, -s * self.x + c * self.z)
    }

    fn rotate_z(self, angle: f64) -> Self {
        let (s, c) = angle.sin_cos();
        Self::new(c * self.x - s * self.y, s * self.x + c * self.y, self.z)
    }

    fn shifted(self, other: Self) -> Self {
        Self::new(self.x + other.x, self.y + other.y, self.z + other.z)
    }

    fn scaled(self, value: f64) -> Self {
        Self::new(self.x * value, self.y * value, self.z * value)
    }

    fn dot(self, other: Self) -> f64 {
        self.x * other.x + self.y * other.y + self.z * other.z
    }
}

/// Dome azimuth that centres the slit on the optical axis, or `None` at the zenith where any
/// azimuth is aligned.
pub(super) fn target_azimuth(
    geometry: &DomeSettings,
    mode: AlignmentMode,
    latitude: Angle,
    hour_angle: Angle,
    declination: Angle,
    pier: PierSide,
) -> Result<Option<f64>, String> {
    target_coordinates(geometry, mode, latitude, hour_angle, declination, pier)
        .map(|point| point.azimuth_deg)
}

/// Where the optical axis leaves the dome sphere, seen from the dome centre.
#[derive(Clone, Copy, Debug)]
pub(super) struct DomePoint {
    /// Azimuth from north through east, `None` at the zenith.
    pub azimuth_deg: Option<f64>,
    /// Elevation of the intersection above the dome's horizontal plane. The follower only
    /// needs the azimuth; the ported N.I.N.A. cases check the altitude.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "checked by the ported N.I.N.A. golden cases")
    )]
    pub altitude_deg: f64,
}

/// Project the optical axis onto the dome sphere (NINA `TargetDomeCoordinates`).
pub(super) fn target_coordinates(
    geometry: &DomeSettings,
    mode: AlignmentMode,
    latitude: Angle,
    hour_angle: Angle,
    declination: Angle,
    pier: PierSide,
) -> Result<DomePoint, String> {
    let latitude = latitude.rad();
    let hemisphere = if latitude < 0.0 { -1.0 } else { 1.0 };
    let ra_rotation = -hour_angle.rad() * hemisphere;
    let dec_rotation = FRAC_PI_2 - declination.rad() * hemisphere;
    let transform = |point: Vector| point.rotate_y(-latitude.abs());
    let unit_x = Vector::new(1.0, 0.0, 0.0);
    let (aperture, direction) = match mode {
        AlignmentMode::GermanPolar => {
            let pier_factor = match pier {
                PierSide::East => hemisphere,
                PierSide::West => -hemisphere,
                PierSide::Unknown
                    if geometry.gem_axis_mm == 0.0 && geometry.lateral_axis_mm == 0.0 =>
                {
                    hemisphere
                }
                PierSide::Unknown => {
                    return Err("dome geometry requires the current pier side".into());
                }
            };
            let ra = ra_rotation + pier_factor * FRAC_PI_2;
            let dec = dec_rotation * pier_factor;
            let rotate = |point: Vector| transform(point.rotate_z(dec).rotate_x(ra));
            (
                rotate(Vector::new(
                    0.0,
                    -geometry.lateral_axis_mm,
                    geometry.gem_axis_mm,
                )),
                rotate(unit_x),
            )
        }
        AlignmentMode::AltAz | AlignmentMode::Polar => {
            let dec_offset =
                Vector::new(0.0, 0.0, geometry.lateral_axis_mm).rotate_y(-dec_rotation);
            let axis_offset = Vector::new(0.0, -geometry.dec_offset_mm, 0.0);
            (
                transform(dec_offset.shifted(axis_offset).rotate_x(ra_rotation)),
                transform(unit_x.rotate_y(-dec_rotation).rotate_x(ra_rotation)),
            )
        }
    };
    let origin = aperture.shifted(Vector::new(
        geometry.mount_north_mm * hemisphere,
        -geometry.mount_east_mm * hemisphere,
        geometry.mount_up_mm,
    ));
    let r2 = geometry.radius_mm.powi(2);
    let origin2 = origin.dot(origin);
    if !r2.is_finite() || r2 <= 0.0 || !origin2.is_finite() || origin2 >= r2 {
        return Err("the optical axis origin is outside the configured dome sphere".into());
    }
    let projection = direction.dot(origin);
    let distance = -projection + (projection.powi(2) - origin2 + r2).sqrt();
    let intersection = origin.shifted(direction.scaled(distance));
    if !intersection.x.is_finite() || !intersection.y.is_finite() {
        return Err("telescope coordinates are unavailable for dome geometry".into());
    }
    let horizontal = intersection.x.hypot(intersection.y);
    let altitude_deg = intersection.z.atan2(horizontal).to_degrees();
    if horizontal < geometry.radius_mm * 1.0e-8 {
        return Ok(DomePoint {
            azimuth_deg: None,
            altitude_deg,
        });
    }
    let zero = if hemisphere < 0.0 { PI } else { 0.0 };
    let azimuth = zero - intersection.y.atan2(intersection.x);
    Ok(DomePoint {
        azimuth_deg: Some(full_circle(azimuth)),
        altitude_deg,
    })
}

/// An angle in radians as degrees from 0 up to, but not including, 360. `rem_euclid` alone gives
/// 360 for a tiny negative angle, which happens with a mount parked at the pole.
fn full_circle(angle: f64) -> f64 {
    Angle::from_rad(angle).wrap_0_360().deg()
}

#[cfg(test)]
mod nina_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;

    fn geometry() -> DomeSettings {
        DomeSettings {
            radius_mm: 1000.0,
            ..DomeSettings::default()
        }
    }

    #[test]
    fn north_is_never_360_degrees() {
        for angle in [-1e-17, -1e-300, -0.0, 0.0, TAU] {
            assert!(full_circle(angle).abs() < f64::EPSILON, "{angle}");
        }
        assert!((full_circle(-FRAC_PI_2) - 270.0).abs() < 1e-9);
    }

    #[test]
    fn centered_geometry_matches_nina_for_both_hemispheres() {
        for (lat, az) in [(41.3, 0.0), (-41.3, 180.0)] {
            for mode in [AlignmentMode::GermanPolar, AlignmentMode::Polar] {
                let result = target_azimuth(
                    &geometry(),
                    mode,
                    Angle::from_deg(lat),
                    Angle::from_deg(0.0),
                    Angle::from_deg(80.0_f64.copysign(lat)),
                    PierSide::East,
                )
                .unwrap()
                .unwrap();
                let error: f64 = (result - az + 180.0).rem_euclid(360.0) - 180.0;
                assert!(error.abs() < 0.001, "got {result}, expected {az}");
            }
        }
    }

    #[test]
    fn north_meridian_gem_moves_in_opposite_directions_on_either_pier_side() {
        let mut settings = geometry();
        settings.gem_axis_mm = 200.0;
        let angle = |pier| {
            target_azimuth(
                &settings,
                AlignmentMode::GermanPolar,
                Angle::from_deg(41.3),
                Angle::from_deg(0.0),
                Angle::from_deg(80.0),
                pier,
            )
            .unwrap()
            .unwrap()
        };
        let expected = 200.0_f64
            .atan2((1000.0_f64.powi(2) - 200.0_f64.powi(2)).sqrt() * 51.3_f64.to_radians().cos())
            .to_degrees();
        assert!((angle(PierSide::East) - expected).abs() < 0.001);
        assert!((360.0 - angle(PierSide::West) - expected).abs() < 0.001);
        assert!(
            target_azimuth(
                &settings,
                AlignmentMode::GermanPolar,
                Angle::from_deg(41.3),
                Angle::from_deg(0.0),
                Angle::from_deg(80.0),
                PierSide::Unknown,
            )
            .is_err()
        );
    }

    #[test]
    fn aperture_outside_the_sphere_is_an_error() {
        let mut settings = geometry();
        settings.mount_up_mm = 1200.0;
        assert!(
            target_azimuth(
                &settings,
                AlignmentMode::Polar,
                Angle::from_deg(41.3),
                Angle::from_deg(0.0),
                Angle::from_deg(80.0),
                PierSide::Unknown,
            )
            .is_err()
        );
    }
}
