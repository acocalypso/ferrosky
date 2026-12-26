// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The axis of the mount from two plate solves near the celestial pole.
//!
//! A solve tells how the camera is oriented on the sky, and its time how it is oriented to the
//! ground. Between two solves the camera turned about the right ascension axis, whatever part of
//! the turn was tracking, so the axis is the one direction that both see at the same place in the
//! camera. It stays at that place while the base of the mount is adjusted: every later solve
//! tells where the axis points.

use ferrosky_astrometry::{Atmosphere, sphere::along};
use ferrosky_core::{
    coords::{Horizontal, Site},
    units::Angle,
};

use super::{
    determination::{PolarError, axis_error},
    position::{Position, ReferenceFrame},
    refraction::RefractionParameters,
    vector3::Vector3,
};

/// Farthest field from the pole, in degrees. Beyond it the angle of the picture, which a solve
/// knows less well than its centre, decides too much about the axis.
pub const MAX_FIELD_DISTANCE_DEG: f64 = 10.0;
/// Smallest turn between the two solves that gives a usable axis, in degrees.
pub const MIN_TURN_DEG: f64 = 20.0;
/// Below this turn the two pictures show the same field: a tracking mount turns this far in
/// eight minutes.
const SAME_FIELD_DEG: f64 = 2.0;
/// No mount stands this far from the pole; the camera turned about something else.
const MAX_AXIS_DISTANCE_DEG: f64 = 20.0;
/// How far from the centre the direction of the picture is taken, in degrees.
const PROBE_DEG: f64 = 1.0 / 6.0;

/// Why two solves give no axis.
#[derive(Clone, Copy, Debug, PartialEq, thiserror::Error)]
pub enum PoleError {
    /// The field is too far from the pole.
    #[error("the field is {0:.0} degrees from the celestial pole")]
    FarFromPole(f64),
    /// Both pictures show the same field.
    #[error("the right ascension axis did not turn between the two pictures")]
    SameField,
    /// The turn is too small for a usable axis.
    #[error("the right ascension axis turned by only {0:.0} degrees")]
    SmallTurn(f64),
    /// The camera turned about something else than the right ascension axis.
    #[error("the camera turned about a direction {0:.0} degrees from the celestial pole")]
    OtherAxis(f64),
}

/// How the camera stands over the ground at the time of a solve.
///
/// The three directions are fixed to the camera. Whether the picture is mirrored does not matter:
/// `side` follows from the other two.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CameraAttitude {
    center: Vector3,
    up: Vector3,
    side: Vector3,
}

impl CameraAttitude {
    /// Orientation from the centre of a solve and the direction of its increasing Y axis, east
    /// of north, both in J2000.
    #[must_use]
    pub fn new(
        frame: ReferenceFrame,
        position_angle: Angle,
        site: &Site,
        atmosphere: Atmosphere,
    ) -> Self {
        let observed = |coordinates| {
            let frame = ReferenceFrame {
                coordinates,
                ..frame
            };
            Vector3::from_horizontal(frame.to_horizontal(site, atmosphere))
        };
        let center = observed(frame.coordinates);
        let probe = Angle::from_deg(PROBE_DEG);
        let towards = observed(along(frame.coordinates, position_angle, probe));
        let up = (towards - center * center.dot(towards)).unit();
        Self {
            center,
            up,
            side: center.cross(up),
        }
    }

    /// Angle between the centre of the picture and the celestial pole above the horizon.
    #[must_use]
    pub fn distance_from_pole(&self, site: &Site) -> Angle {
        angle_between(self.center, pole(site))
    }

    /// Turn of the camera over the ground since `earlier`, 0 to 180 degrees.
    #[must_use]
    pub fn turn_since(&self, earlier: &Self) -> Angle {
        let [x, y, z] = self.displacements(earlier);
        // The displacements of a turn by t have the squared sum 4 (1 - cos t).
        let squared = x.dot(x) + y.dot(y) + z.dot(z);
        Angle::from_rad(2.0 * (squared / 8.0).sqrt().min(1.0).asin())
    }

    fn displacements(&self, earlier: &Self) -> [Vector3; 3] {
        [
            self.center - earlier.center,
            self.up - earlier.up,
            self.side - earlier.side,
        ]
    }
}

/// The axis of the mount as a direction fixed to the camera.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PoleAxis {
    site: Site,
    correct_for_refraction: bool,
    /// Parts along the centre, up and side directions of the camera.
    in_camera: [f64; 3],
    /// Turn between the two solves.
    pub turn: Angle,
    /// Error at the second solve.
    pub initial: PolarError,
}

impl PoleAxis {
    /// Find the axis about which the camera turned from `first` to `second`.
    ///
    /// When `correct_for_refraction` is false, the error is measured from the refracted pole.
    ///
    /// # Errors
    /// The fields or the turn between them do not give a usable axis.
    pub fn new(
        first: &CameraAttitude,
        second: &CameraAttitude,
        site: Site,
        refraction: RefractionParameters,
        correct_for_refraction: bool,
    ) -> Result<Self, PoleError> {
        for attitude in [first, second] {
            check_field(attitude, &site)?;
        }
        let turn = second.turn_since(first);
        if turn.deg() < SAME_FIELD_DEG {
            return Err(PoleError::SameField);
        }
        if turn.deg() < MIN_TURN_DEG {
            return Err(PoleError::SmallTurn(turn.deg()));
        }
        // Every point moves at right angles to the axis, so two displacements give it. The pair
        // with the largest product is the best defined one.
        let [x, y, z] = second.displacements(first);
        let axis = [x.cross(y), y.cross(z), z.cross(x)]
            .into_iter()
            .max_by(|a, b| a.length().total_cmp(&b.length()))
            .unwrap_or_default()
            .unit();
        let pole = pole(&site);
        let axis = if axis.dot(pole) < 0.0 {
            axis * -1.0
        } else {
            axis
        };
        let distance = angle_between(axis, pole).deg();
        if distance > MAX_AXIS_DISTANCE_DEG {
            return Err(PoleError::OtherAxis(distance));
        }
        let mut found = Self {
            site,
            correct_for_refraction,
            in_camera: [second.center, second.up, second.side].map(|part| part.dot(axis)),
            turn,
            initial: PolarError::default(),
        };
        found.initial = found.error(second, refraction);
        Ok(found)
    }

    /// Error of the axis when the camera stands like `now`.
    #[must_use]
    pub fn error(&self, now: &CameraAttitude, refraction: RefractionParameters) -> PolarError {
        let [center, up, side] = self.in_camera;
        let axis = now.center * center + now.up * up + now.side * side;
        axis_error(
            &Position::from_vector(axis),
            &self.site,
            refraction,
            self.correct_for_refraction,
        )
    }
}

/// Refuse a field that is too far from the pole.
///
/// # Errors
/// [`PoleError::FarFromPole`].
pub fn check_field(attitude: &CameraAttitude, site: &Site) -> Result<(), PoleError> {
    let distance = attitude.distance_from_pole(site).deg();
    if distance > MAX_FIELD_DISTANCE_DEG {
        return Err(PoleError::FarFromPole(distance));
    }
    Ok(())
}

fn pole(site: &Site) -> Vector3 {
    let northern = site.latitude.rad() > 0.0;
    Vector3::from_horizontal(Horizontal {
        alt: Angle::from_rad(site.latitude.rad().abs()),
        az: Angle::from_deg(if northern { 0.0 } else { 180.0 }),
    })
}

fn angle_between(a: Vector3, b: Vector3) -> Angle {
    Angle::from_rad(a.cross(b).length().atan2(a.dot(b)))
}
