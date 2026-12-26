// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2026 Christian Wöhrle
// Ported-From: celestia-atlas@679cb16d0e1d177ccf830db543d1245047f0674e src/core/projection.js

//! Gnomonic projection, sky orientation and celestial footprints.
use ferrosky_astrometry::coords_atlas::{
    EquatorialCoordinates as Point, equatorial_to_horizontal, horizontal_to_equatorial,
    validate_equatorial,
};
use ferrosky_core::coords::Site;
use ferrosky_hips::View;
use jiff::Timestamp;

/// Rotation conventions supported by the camera frame.
#[derive(Clone, Copy, Debug)]
pub enum Convention {
    /// Position angle from celestial north through east.
    NorthThroughEast,
    /// Clockwise on the display.
    Clockwise,
    /// Counterclockwise on the display.
    Counterclockwise,
}

/// Canvas projection with precomputed camera terms.
#[derive(Clone, Copy, Debug)]
pub struct Projection {
    view: View,
    half: [f64; 2],
    focal: f64,
    hand: f64,
    latitude: (f64, f64),
    rotation: (f64, f64),
}

impl Projection {
    /// Prepare a camera. Reject invalid or degenerate tangent planes.
    #[must_use]
    pub fn new(mut view: View) -> Option<Self> {
        view.center = validate_equatorial(view.center).ok()?;
        let half = view.canvas.map(|v| f64::from(v) * 0.5);
        let focal = half[0] / (view.fov.to_radians() * 0.5).tan();
        if half.contains(&0.)
            || !view.fov.is_finite()
            || view.fov <= 0.
            || view.fov >= 180.
            || !view.rotation.is_finite()
            || !focal.is_finite()
        {
            return None;
        }
        Some(Self {
            view,
            half,
            focal,
            hand: if view.mirror { -1. } else { 1. },
            latitude: view.center.dec_deg.to_radians().sin_cos(),
            rotation: view.rotation.to_radians().sin_cos(),
        })
    }

    /// Convert a point in the view frame to canvas pixels, rejecting the far hemisphere.
    #[must_use]
    pub fn project(self, point: Point) -> Option<[f64; 2]> {
        if point.frame != self.view.center.frame {
            return None;
        }
        let (sin_dec, cos_dec) = point.dec_deg.to_radians().sin_cos();
        let (sin_lat, cos_lat) = self.latitude;
        let (sin_ra, cos_ra) = (point.ra_deg - self.view.center.ra_deg)
            .to_radians()
            .sin_cos();
        let z = sin_lat * sin_dec + cos_lat * cos_dec * cos_ra;
        if z <= 0. || !z.is_finite() || point.dec_deg.abs() > 90. {
            return None;
        }
        let east = cos_dec * sin_ra / z;
        let north = (cos_lat * sin_dec - sin_lat * cos_dec * cos_ra) / z;
        let (sin, cos) = self.rotation;
        Some([
            self.half[0] + self.hand * self.focal * (east * cos - north * sin),
            self.half[1] - self.focal * (east * sin + north * cos),
        ])
    }

    /// Pointer location to sky coordinates, including positions outside the viewport.
    #[must_use]
    pub fn unproject(self, [x, y]: [f64; 2]) -> Point {
        let dx = self.hand * (x - self.half[0]) / self.focal;
        let dy = (self.half[1] - y) / self.focal;
        if dx == 0. && dy == 0. {
            return self.view.center;
        }
        let (sin, cos) = self.rotation;
        let east = dx * cos + dy * sin;
        let north = dy * cos - dx * sin;
        let (sin_lat, cos_lat) = self.latitude;
        let radial = cos_lat - north * sin_lat;
        Point {
            ra_deg: (self.view.center.ra_deg + east.atan2(radial).to_degrees()).rem_euclid(360.),
            dec_deg: (sin_lat + north * cos_lat)
                .atan2(east.hypot(radial))
                .to_degrees(),
            frame: self.view.center.frame,
        }
    }

    /// Angular diameter in degrees to pixels at the field centre.
    #[must_use]
    pub fn extent(self, angle: f64) -> Option<f64> {
        (angle > 0. && angle < 180.).then(|| 2. * self.focal * (angle.to_radians() / 2.).tan())
    }

    /// Angle on the canvas in degrees.
    #[must_use]
    pub fn camera_rotation(self, angle: f64, convention: Convention) -> f64 {
        -self.hand * self.view.rotation
            + match convention {
                Convention::NorthThroughEast => self.hand * angle,
                Convention::Clockwise => angle,
                Convention::Counterclockwise => -angle,
            }
    }

    /// Local semi-axis vectors of an off-centre object, in screen coordinates.
    #[must_use]
    pub fn axes(self, point: Point, major: f64, minor: f64, pa: f64) -> Option<[[f64; 2]; 2]> {
        self.project(point)?;
        let axis = |extent: f64, bearing: f64| {
            self.extent(extent)?;
            let positive = self.project(offset(point, extent / 2., bearing))?;
            let negative = self.project(offset(point, extent / 2., bearing + 180.))?;
            Some(std::array::from_fn(|i| (positive[i] - negative[i]) / 2.))
        };
        Some([axis(major, pa)?, axis(minor, pa + 90.)?])
    }

    /// Orient the local vertical toward the zenith, even near the zenith itself.
    #[must_use]
    pub fn align(view: View, site: &Site, at: Timestamp) -> Option<View> {
        let mut horizontal = equatorial_to_horizontal(view.center, site, at).ok()?;
        let direction = if horizontal.altitude_deg < 89. {
            1.
        } else {
            -1.
        };
        horizontal.altitude_deg += 0.1 * direction;
        let reference = horizontal_to_equatorial(horizontal, site, at, view.center.frame).ok()?;
        let [x, y] = Self::new(View {
            rotation: 0.,
            mirror: true,
            canvas: [2, 2],
            ..view
        })?
        .project(reference)?;
        Some(View {
            mirror: true,
            rotation: -((x - 1.) * direction)
                .atan2((1. - y) * direction)
                .to_degrees(),
            ..view
        })
    }
}

fn offset(point: Point, distance: f64, bearing: f64) -> Point {
    let (sd, cd) = distance.to_radians().sin_cos();
    let (sb, cb) = bearing.to_radians().sin_cos();
    let (sin, cos) = point.dec_deg.to_radians().sin_cos();
    let dec = (sin * cd + cos * sd * cb).clamp(-1., 1.).asin();
    let delta = (sb * sd * cos).atan2(cd - sin * dec.sin());
    Point {
        ra_deg: (point.ra_deg + delta.to_degrees()).rem_euclid(360.),
        dec_deg: dec.to_degrees(),
        ..point
    }
}
