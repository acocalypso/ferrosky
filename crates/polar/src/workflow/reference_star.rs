// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) the N.I.N.A. Three Point Polar Alignment contributors
// Copyright © 2016 - 2026 Stefan Berg <isbeorn86+NINA@googlemail.com> and the N.I.N.A. contributors
// Ported-From: nina.plugin.polaralignment@e5afbf54 PolarAlignment/TPAPAVM.cs
// Ported-From: nina@2c3624aa NINA.Astrometry/Coordinates.cs

//! Track a manually selected celestial position across correction frames.

use ferrosky_core::coords::Equatorial;
use ferrosky_core::units::Angle;
use ferrosky_platesolve::{Parity, Solution};
use jiff::Timestamp;

const REDETECT_AFTER_S: i64 = 120;
const REDETECT_AFTER_DEG: f64 = 0.5;

/// Pixel and celestial geometry for a solved correction frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ReferenceFrame {
    /// Sky position at the image center.
    pub sky_center: Equatorial,
    /// Center of projection in zero-based image pixels.
    pub center: (f64, f64),
    /// Frame width in pixels.
    pub width: u32,
    /// Frame height in pixels.
    pub height: u32,
    /// Horizontal and vertical scale in arcseconds per pixel.
    pub scale_arcsec_per_px: [f64; 2],
    /// Position angle east of north of the increasing Y axis.
    pub position_angle: Angle,
    /// Parity of the increasing pixel axes relative to east and north.
    pub parity: Parity,
}

impl ReferenceFrame {
    /// Use the plate solver's geometry evaluated at the center of the original frame.
    #[must_use]
    pub fn from_solution(solution: &Solution, width: u32, height: u32) -> Self {
        let geometry = solution.geometry;
        Self {
            sky_center: geometry.center,
            center: (
                (f64::from(width) - 1.0) / 2.0,
                (f64::from(height) - 1.0) / 2.0,
            ),
            width,
            height,
            scale_arcsec_per_px: geometry.scale_arcsec_per_px,
            position_angle: geometry.position_angle,
            parity: geometry.parity,
        }
    }

    /// Whether this finite position lies on the image.
    #[must_use]
    pub fn contains(self, (x, y): (f64, f64)) -> bool {
        (0.0..f64::from(self.width)).contains(&x) && (0.0..f64::from(self.height)).contains(&y)
    }

    /// Project a sky position into the frame using the plugin's stereographic projection.
    #[must_use]
    pub fn project(self, sky: Equatorial) -> Option<(f64, f64)> {
        if sky.epoch != self.sky_center.epoch || !self.valid_projection() {
            return None;
        }
        let (east, north, dot) = sky_offset(self.sky_center, sky);
        let denominator = 1.0 + dot;
        if denominator <= f64::EPSILON {
            return None;
        }
        let factor = 2.0 / denominator;
        let (sin, cos) = self.position_angle.rad().sin_cos();
        let x = self.parity_sign() * factor * (east * cos - north * sin);
        let y = factor * (east * sin + north * cos);
        finite_point((
            self.center.0 + Angle::from_rad(x).arcsec() / self.scale_arcsec_per_px[0],
            self.center.1 + Angle::from_rad(y).arcsec() / self.scale_arcsec_per_px[1],
        ))
    }

    /// Recover the sky position at a finite pixel by inverting the projection.
    #[must_use]
    pub fn sky_at(self, pixel: (f64, f64)) -> Option<Equatorial> {
        if !self.valid_projection() {
            return None;
        }
        let (px, py) = finite_point(pixel)?;
        let dx = self.parity_sign()
            * Angle::from_arcsec((px - self.center.0) * self.scale_arcsec_per_px[0]).rad();
        let dy = Angle::from_arcsec((py - self.center.1) * self.scale_arcsec_per_px[1]).rad();
        let (sin, cos) = self.position_angle.rad().sin_cos();
        let east = dx * cos + dy * sin;
        let north = -dx * sin + dy * cos;
        let squared_radius = east * east + north * north;
        let factor = 4.0 / (4.0 + squared_radius);
        let radial = (4.0 - squared_radius) / (4.0 + squared_radius);
        let (sin_dec, cos_dec) = self.sky_center.dec.rad().sin_cos();
        let equatorial_x = radial * cos_dec - north * factor * sin_dec;
        let equatorial_y = east * factor;
        let equatorial_z = radial * sin_dec + north * factor * cos_dec;
        let ra = self.sky_center.ra.rad() + equatorial_y.atan2(equatorial_x);
        let dec = equatorial_z.atan2(equatorial_x.hypot(equatorial_y));
        finite_point((ra, dec)).map(|(ra, dec)| Equatorial {
            ra: Angle::from_rad(ra).wrap_0_360(),
            dec: Angle::from_rad(dec),
            epoch: self.sky_center.epoch,
        })
    }

    fn valid_projection(self) -> bool {
        self.scale_arcsec_per_px
            .iter()
            .all(|scale| scale.is_finite() && *scale > 0.0)
            && self.position_angle.rad().is_finite()
    }

    fn parity_sign(self) -> f64 {
        if self.parity == Parity::Negative {
            -1.0
        } else {
            1.0
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct StarLock {
    sky: Equatorial,
    at: Timestamp,
    field: Equatorial,
}

/// Reference overlay position and the baseline for periodic reacquisition.
///
/// Unlocked tracking follows the image center without querying a star detector.
#[derive(Clone, Debug, Default)]
pub struct ReferenceStarTracker {
    lock: Option<StarLock>,
    position: Option<(f64, f64)>,
}

impl ReferenceStarTracker {
    /// Last tracked position in image pixels, when a frame has been processed.
    #[must_use]
    pub const fn position(&self) -> Option<(f64, f64)> {
        self.position
    }

    /// The locked sky position, when a manual selection is active.
    #[must_use]
    pub const fn coordinates(&self) -> Option<Equatorial> {
        match self.lock {
            Some(lock) => Some(lock.sky),
            None => None,
        }
    }

    /// Clear the manual lock so subsequent frames follow the image center.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Lock a detected image point and restart the reacquisition interval.
    ///
    /// Returns false for invalid geometry or image coordinates.
    pub fn lock(&mut self, frame: ReferenceFrame, now: Timestamp, detected: (f64, f64)) -> bool {
        if !frame.contains(detected) {
            return false;
        }
        let Some(sky) = frame.sky_at(detected) else {
            return false;
        };
        self.position = Some(detected);
        self.lock = Some(StarLock {
            sky,
            at: now,
            field: frame.sky_center,
        });
        true
    }

    /// Update from a solved frame, calling the locator only when the lock needs reacquisition.
    ///
    /// The closest star is sought around the projection, or around the center when the
    /// projection leaves the image. When the locator finds no star, it keeps that reference point.
    pub fn update(
        &mut self,
        frame: ReferenceFrame,
        now: Timestamp,
        locate: impl FnOnce((f64, f64)) -> Option<(f64, f64)>,
    ) -> (f64, f64) {
        let (prediction, redetect) = self.predict(frame, now);
        let found = redetect.then(|| locate(prediction)).flatten();
        self.commit_prediction(frame, now, prediction, redetect, found)
    }

    /// Update the reference with an asynchronous detector, only when reacquisition is due.
    pub async fn update_async<F>(
        &mut self,
        frame: ReferenceFrame,
        now: Timestamp,
        locate: impl FnOnce((f64, f64)) -> F,
    ) -> (f64, f64)
    where
        F: Future<Output = Option<(f64, f64)>>,
    {
        let (prediction, redetect) = self.predict(frame, now);
        let found = if redetect {
            locate(prediction).await
        } else {
            None
        };
        self.commit_prediction(frame, now, prediction, redetect, found)
    }

    fn predict(&self, frame: ReferenceFrame, now: Timestamp) -> ((f64, f64), bool) {
        let Some(lock) = self.lock else {
            return (frame.center, false);
        };
        let projected = frame
            .project(lock.sky)
            .filter(|point| frame.contains(*point));
        let time_due = now.duration_since(lock.at).as_secs() >= REDETECT_AFTER_S;
        let field_shift = separation_deg(frame.sky_center, lock.field);
        // The exact half-degree boundary is kept even after coordinate conversion rounding.
        let field_due = field_shift > REDETECT_AFTER_DEG + 1e-12;
        (
            projected.unwrap_or(frame.center),
            projected.is_none() || time_due || field_due,
        )
    }

    fn commit_prediction(
        &mut self,
        frame: ReferenceFrame,
        now: Timestamp,
        prediction: (f64, f64),
        redetect: bool,
        found: Option<(f64, f64)>,
    ) -> (f64, f64) {
        let position = found
            .filter(|point| frame.contains(*point))
            .unwrap_or(prediction);
        if redetect {
            self.lock(frame, now, position);
        }
        self.position = Some(position);
        position
    }
}

fn finite_point(point: (f64, f64)) -> Option<(f64, f64)> {
    (point.0.is_finite() && point.1.is_finite()).then_some(point)
}

fn sky_offset(center: Equatorial, sky: Equatorial) -> (f64, f64, f64) {
    let (sin_ra, cos_ra) = (sky.ra - center.ra).rad().sin_cos();
    let (sin_sky, cos_sky) = sky.dec.rad().sin_cos();
    let (sin_center, cos_center) = center.dec.rad().sin_cos();
    (
        sin_ra * cos_sky,
        sin_sky * cos_center - cos_sky * sin_center * cos_ra,
        sin_sky * sin_center + cos_sky * cos_center * cos_ra,
    )
}

fn separation_deg(center: Equatorial, sky: Equatorial) -> f64 {
    let (east, north, dot) = sky_offset(center, sky);
    east.hypot(north).atan2(dot).to_degrees()
}
