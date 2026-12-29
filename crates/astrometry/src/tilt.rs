// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Pointing model of an alt-azimuth mount whose base is not level.
//!
//! Four terms, as in a classic pointing model: the zero points of the azimuth and the altitude
//! axis (a single sync leaves both wrong when the base leans) and the lean of the azimuth axis
//! towards north and east. They come from fields that a plate solver measured.

use ferrosky_core::coords::{Epoch, Equatorial, Horizontal, Site};
use ferrosky_core::units::Angle;
use jiff::{SignedDuration, Timestamp};

use crate::Astrometry;

/// Fewest measured fields for a model: one more than the four terms need, to see an error.
pub const MIN_SAMPLES: usize = 3;

/// Half of the interval the drift is taken over.
const RATE_HALF_STEP: SignedDuration = SignedDuration::from_secs(30);

/// Smallest measuring error assumed per axis, so that a lucky fit does not look exact.
const NOISE_FLOOR: f64 = 5.0 / 206_264.806;

type Vector = [f64; 3];
type Terms = [f64; 4];

/// One field: where the mount said it points and where the solver found it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TiltSample {
    /// Direction reported by the mount.
    pub reported: Horizontal,
    /// Direction on the sky at the same moment.
    pub sky: Horizontal,
}

/// The four terms, in radians.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MountTilt {
    terms: Terms,
}

/// A fitted model and how well it fits.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TiltFit {
    /// The model.
    pub tilt: MountTilt,
    /// Mean distance (RMS) left between the model and the fields.
    pub residual: Angle,
    /// Standard error of the lean.
    pub uncertainty: Angle,
}

/// Why no model came out.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum TiltError {
    /// Fewer than [`MIN_SAMPLES`] fields.
    #[error("at least {MIN_SAMPLES} solved fields are needed")]
    TooFew,
    /// The fields lie so close together that they do not determine the lean.
    #[error("the fields are too close together to tell a lean from an offset")]
    TooClose,
    /// The equations have no stable solution.
    #[error("the measured fields do not fit an alt-azimuth mount")]
    NoFit,
}

fn vector(direction: Horizontal) -> Vector {
    let (sin_alt, cos_alt) = direction.alt.rad().sin_cos();
    let (sin_az, cos_az) = direction.az.rad().sin_cos();
    [cos_alt * sin_az, cos_alt * cos_az, sin_alt]
}

fn direction([east, north, up]: Vector) -> Horizontal {
    Horizontal {
        alt: Angle::from_rad(up.atan2(east.hypot(north))),
        az: Angle::from_rad(east.atan2(north)).wrap_0_360(),
    }
}

/// Turn that carries the vertical to a lean of `north` and `east` (`sign` 1) or back (-1).
fn lean([x, y, z]: Vector, north: f64, east: f64, sign: f64) -> Vector {
    let angle = north.hypot(east);
    if angle == 0.0 {
        return [x, y, z];
    }
    let (sin, cos) = (sign * angle).sin_cos();
    // The axis is horizontal, a quarter turn from the direction of the lean.
    let (kx, ky) = (-north / angle, east / angle);
    let along = (kx * x + ky * y) * (1.0 - cos);
    [
        x * cos + ky * z * sin + kx * along,
        y * cos - kx * z * sin + ky * along,
        z * cos + (kx * y - ky * x) * sin,
    ]
}

impl MountTilt {
    /// A model from its terms.
    #[must_use]
    pub fn new(azimuth: Angle, altitude: Angle, north: Angle, east: Angle) -> Self {
        Self {
            terms: [azimuth.rad(), altitude.rad(), north.rad(), east.rad()],
        }
    }

    /// Angle between the azimuth axis and the vertical.
    #[must_use]
    pub fn lean(&self) -> Angle {
        Angle::from_rad(self.terms[2].hypot(self.terms[3]))
    }

    /// Azimuth towards which the top of the mount leans: the side where the base is low.
    #[must_use]
    pub fn low_side(&self) -> Angle {
        Angle::from_rad(self.terms[3].atan2(self.terms[2])).wrap_0_360()
    }

    /// Zero point of the azimuth and of the altitude axis: sky minus mount.
    #[must_use]
    pub fn offsets(&self) -> [Angle; 2] {
        [self.terms[0], self.terms[1]].map(Angle::from_rad)
    }

    /// Where the telescope looks when the mount reports `reported`.
    #[must_use]
    pub fn to_sky(&self, reported: Horizontal) -> Horizontal {
        let [azimuth, altitude, north, east] = self.terms;
        let axes = Horizontal {
            alt: reported.alt + Angle::from_rad(altitude),
            az: reported.az + Angle::from_rad(azimuth),
        };
        direction(lean(vector(axes), north, east, 1.0))
    }

    /// What to tell the mount so that the telescope looks at `sky`.
    #[must_use]
    pub fn to_mount(&self, sky: Horizontal) -> Horizontal {
        let [azimuth, altitude, north, east] = self.terms;
        let axes = direction(lean(vector(sky), north, east, -1.0));
        Horizontal {
            alt: axes.alt - Angle::from_rad(altitude),
            az: (axes.az - Angle::from_rad(azimuth)).wrap_0_360(),
        }
    }

    /// The same lean with new zero points: the mount reports `reported` while the telescope looks
    /// at `sky`. This is what a sync does to a mount.
    #[must_use]
    pub fn synced(&self, reported: Horizontal, sky: Horizontal) -> Self {
        let [_, _, north, east] = self.terms;
        let axes = direction(lean(vector(sky), north, east, -1.0));
        Self {
            terms: [
                (axes.az - reported.az).wrap_pm180().rad(),
                (axes.alt - reported.alt).rad(),
                north,
                east,
            ],
        }
    }

    /// The same model after the mount changed what it reports from `before` to `after` without
    /// moving.
    #[must_use]
    pub fn after_mount_sync(&self, before: Horizontal, after: Horizontal) -> Self {
        let [azimuth, altitude, north, east] = self.terms;
        Self {
            terms: [
                (Angle::from_rad(azimuth) + (before.az - after.az))
                    .wrap_pm180()
                    .rad(),
                altitude + (before.alt - after.alt).rad(),
                north,
                east,
            ],
        }
    }

    /// [`Self::to_sky`] for J2000 coordinates at `time`.
    #[must_use]
    pub fn equatorial_to_sky(
        &self,
        reported: Equatorial,
        site: &Site,
        time: Timestamp,
    ) -> Equatorial {
        through(reported, site, time, |direction| self.to_sky(direction))
    }

    /// [`Self::to_mount`] for J2000 coordinates at `time`.
    #[must_use]
    pub fn equatorial_to_mount(&self, sky: Equatorial, site: &Site, time: Timestamp) -> Equatorial {
        through(sky, site, time, |direction| self.to_mount(direction))
    }

    /// Rates on top of sidereal that keep the telescope on `sky`: change of right ascension
    /// (not multiplied by the cosine of the declination) and declination in arcseconds per
    /// second of time.
    #[must_use]
    pub fn rates(&self, sky: Equatorial, site: &Site, time: Timestamp) -> [f64; 2] {
        let (Ok(before), Ok(after)) = (
            time.checked_sub(RATE_HALF_STEP),
            time.checked_add(RATE_HALF_STEP),
        ) else {
            return [0.0; 2];
        };
        let from = self.equatorial_to_mount(sky, site, before);
        let to = self.equatorial_to_mount(sky, site, after);
        let seconds = 2.0 * RATE_HALF_STEP.as_secs_f64();
        [(to.ra - from.ra).wrap_pm180(), to.dec - from.dec].map(|step| step.arcsec() / seconds)
    }

    /// The model that fits the measured fields best.
    ///
    /// # Errors
    /// Too few fields, fields too close together, or no solution.
    pub fn fit(samples: &[TiltSample]) -> Result<TiltFit, TiltError> {
        if samples.len() < MIN_SAMPLES {
            return Err(TiltError::TooFew);
        }
        let mut terms = start(samples);
        for _ in 0..20 {
            let (normal, right) = equations(samples, &terms);
            let inverse = invert(normal).ok_or(TiltError::TooClose)?;
            let step = inverse.map(|row| dot(&row, &right));
            for (term, step) in terms.iter_mut().zip(step) {
                *term += step;
            }
            if step.iter().all(|step| step.abs() < 1e-11) {
                return judge(samples, terms, &inverse);
            }
        }
        Err(TiltError::NoFit)
    }
}

fn through(
    position: Equatorial,
    site: &Site,
    time: Timestamp,
    change: impl Fn(Horizontal) -> Horizontal,
) -> Equatorial {
    let sky = Astrometry::new(time, 0.0);
    let changed = change(sky.to_horizontal(position, site));
    sky.transform(sky.from_horizontal(changed, site), Epoch::J2000)
}

fn judge(samples: &[TiltSample], terms: Terms, inverse: &[Terms; 4]) -> Result<TiltFit, TiltError> {
    let tilt = MountTilt { terms };
    let square: f64 = samples
        .iter()
        .flat_map(|sample| residual(sample, &terms))
        .map(|error| error * error)
        .sum();
    #[allow(clippy::cast_precision_loss)] // A handful of fields.
    let (count, free) = (samples.len() as f64, 2.0 * samples.len() as f64 - 4.0);
    let variance = (square / free).max(NOISE_FLOOR * NOISE_FLOOR);
    if tilt.lean().deg() > 45.0 || !square.is_finite() {
        return Err(TiltError::NoFit);
    }
    Ok(TiltFit {
        tilt,
        residual: Angle::from_rad((square / count).sqrt()),
        uncertainty: Angle::from_rad((variance * (inverse[2][2] + inverse[3][3])).sqrt()),
    })
}

/// Zero points alone, as a sync would set them.
fn start(samples: &[TiltSample]) -> Terms {
    let (mut sin, mut cos, mut altitude) = (0.0, 0.0, 0.0);
    for sample in samples {
        let step = (sample.sky.az - sample.reported.az).rad();
        sin += step.sin();
        cos += step.cos();
        altitude += (sample.sky.alt - sample.reported.alt).rad();
    }
    #[allow(clippy::cast_precision_loss)] // A handful of fields.
    let count = samples.len() as f64;
    [sin.atan2(cos), altitude / count, 0.0, 0.0]
}

/// Error of the model for one field, along the horizon and upwards.
fn residual(sample: &TiltSample, terms: &Terms) -> [f64; 2] {
    let model = MountTilt { terms: *terms }.to_sky(sample.reported);
    [
        (sample.sky.az - model.az).wrap_pm180().rad() * sample.sky.alt.rad().cos(),
        (sample.sky.alt - model.alt).rad(),
    ]
}

/// Normal equations of the linearised problem.
fn equations(samples: &[TiltSample], terms: &Terms) -> ([Terms; 4], Terms) {
    const STEP: f64 = 1e-6;
    let mut normal = [[0.0; 4]; 4];
    let mut right = [0.0; 4];
    for sample in samples {
        let slopes: [[f64; 2]; 4] = std::array::from_fn(|term| {
            let shifted = |by: f64| {
                let mut terms = *terms;
                terms[term] += by;
                residual(sample, &terms)
            };
            let (up, down) = (shifted(STEP), shifted(-STEP));
            std::array::from_fn(|axis| (down[axis] - up[axis]) / (2.0 * STEP))
        });
        let error = residual(sample, terms);
        for (row, slope) in slopes.iter().enumerate() {
            right[row] += slope[0] * error[0] + slope[1] * error[1];
            for (column, other) in slopes.iter().enumerate() {
                normal[row][column] += slope[0] * other[0] + slope[1] * other[1];
            }
        }
    }
    (normal, right)
}

fn dot(a: &Terms, b: &Terms) -> f64 {
    a.iter().zip(b).map(|(a, b)| a * b).sum()
}

/// Gauss-Jordan with pivoting; `None` for a (nearly) singular matrix.
fn invert(mut matrix: [Terms; 4]) -> Option<[Terms; 4]> {
    let mut inverse: [Terms; 4] =
        std::array::from_fn(|row| std::array::from_fn(|column| f64::from(row == column)));
    for column in 0..4 {
        let pivot = (column..4).max_by(|a, b| {
            matrix[*a][column]
                .abs()
                .total_cmp(&matrix[*b][column].abs())
        })?;
        if matrix[pivot][column].abs() < 1e-9 {
            return None;
        }
        matrix.swap(column, pivot);
        inverse.swap(column, pivot);
        let scale = matrix[column][column];
        for index in 0..4 {
            matrix[column][index] /= scale;
            inverse[column][index] /= scale;
        }
        for row in (0..4).filter(|row| *row != column) {
            let factor = matrix[row][column];
            for index in 0..4 {
                matrix[row][index] -= factor * matrix[column][index];
                inverse[row][index] -= factor * inverse[column][index];
            }
        }
    }
    Some(inverse)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(alt: f64, az: f64) -> Horizontal {
        Horizontal {
            alt: Angle::from_deg(alt),
            az: Angle::from_deg(az),
        }
    }

    fn tilt(azimuth: f64, altitude: f64, north: f64, east: f64) -> MountTilt {
        let [a, b, c, d] = [azimuth, altitude, north, east].map(Angle::from_deg);
        MountTilt::new(a, b, c, d)
    }

    fn samples(truth: &MountTilt, fields: &[(f64, f64)]) -> Vec<TiltSample> {
        fields
            .iter()
            .map(|&(alt, az)| TiltSample {
                reported: at(alt, az),
                sky: truth.to_sky(at(alt, az)),
            })
            .collect()
    }

    fn site() -> Site {
        Site {
            latitude: Angle::from_deg(48.0),
            longitude: Angle::from_deg(11.0),
            elevation_m: 500.0,
        }
    }

    #[test]
    fn a_lean_lowers_the_side_it_points_to() {
        // The top leans 2 degrees to the south, so what the mount calls the southern horizon
        // lies below the real one and the northern one above it.
        let leaning = tilt(0.0, 0.0, -2.0, 0.0);
        assert!((leaning.to_sky(at(0.0, 180.0)).alt.deg() + 2.0).abs() < 1e-9);
        assert!((leaning.to_sky(at(0.0, 0.0)).alt.deg() - 2.0).abs() < 1e-9);
        assert!(leaning.to_sky(at(0.0, 90.0)).alt.deg().abs() < 1e-9);
        assert!((leaning.low_side().deg() - 180.0).abs() < 1e-9);
        assert!((leaning.lean().deg() - 2.0).abs() < 1e-9);
        let east = tilt(0.0, 0.0, 0.0, 3.0);
        assert!((east.low_side().deg() - 90.0).abs() < 1e-9);
        assert!((east.to_sky(at(0.0, 90.0)).alt.deg() + 3.0).abs() < 1e-9);
    }

    #[test]
    fn mount_and_sky_are_inverse() {
        let model = tilt(31.0, -4.0, 5.0, -3.0);
        for (alt, az) in [(20.0, 10.0), (45.0, 200.0), (80.0, 355.0)] {
            let back = model.to_mount(model.to_sky(at(alt, az)));
            assert!((back.alt.deg() - alt).abs() < 1e-9);
            assert!((back.az.deg() - az).abs() < 1e-9);
        }
    }

    #[test]
    fn a_sync_changes_the_zero_points_only() {
        let tilt = MountTilt::new(
            Angle::from_deg(3.0),
            Angle::from_deg(-1.0),
            Angle::from_deg(0.8),
            Angle::from_deg(-1.5),
        );
        let (reported, sky) = (at(40.0, 100.0), at(42.0, 95.0));
        let synced = tilt.synced(reported, sky);
        let there = synced.to_sky(reported);
        assert!((there.az - sky.az).arcsec().abs() < 1e-3);
        assert!((there.alt - sky.alt).arcsec().abs() < 1e-3);
        assert!((synced.lean() - tilt.lean()).arcsec().abs() < 1e-6);
        // The mount calls the same direction something else: the sky stays where it was.
        let renamed = tilt.after_mount_sync(reported, at(45.0, 355.0));
        let (old, new) = (tilt.to_sky(reported), renamed.to_sky(at(45.0, 355.0)));
        assert!((old.az - new.az).wrap_pm180().arcsec().abs() < 1e-3);
        assert!((old.alt - new.alt).arcsec().abs() < 1e-3);
    }

    #[test]
    fn four_fields_give_the_model_back() {
        let truth = tilt(-12.0, 3.5, 4.0, -6.5);
        let fields = [(35.0, 120.0), (60.0, 130.0), (35.0, 220.0), (60.0, 210.0)];
        let fit = MountTilt::fit(&samples(&truth, &fields)).unwrap();
        for (found, wanted) in fit.tilt.terms.iter().zip(truth.terms) {
            assert!((found - wanted).abs() < 1e-8, "{found} {wanted}");
        }
        assert!(fit.residual.arcsec() < 0.01);
        assert!(fit.uncertainty.arcsec() < 60.0);
    }

    #[test]
    fn measuring_errors_show_in_the_residual_and_the_uncertainty() {
        let truth = tilt(1.0, 0.5, 2.0, 1.0);
        let mut near = samples(&truth, &[(40.0, 170.0), (50.0, 180.0), (45.0, 190.0)]);
        let mut wide = samples(&truth, &[(35.0, 90.0), (60.0, 180.0), (35.0, 270.0)]);
        for set in [&mut near, &mut wide] {
            for (index, sample) in set.iter_mut().enumerate() {
                let sign = if index % 2 == 0 { 1.0 } else { -1.0 };
                sample.sky.alt = sample.sky.alt + Angle::from_arcmin(sign);
            }
        }
        let [near, wide] = [near, wide].map(|set| MountTilt::fit(&set).unwrap());
        assert!(near.uncertainty.deg() > 3.0 * wide.uncertainty.deg());
        assert!(wide.residual.arcsec() > 5.0);
        assert!((wide.tilt.lean().deg() - 5.0_f64.sqrt()).abs() < 0.1);
    }

    #[test]
    fn too_few_or_equal_fields_are_refused() {
        let truth = tilt(1.0, 0.5, 2.0, 1.0);
        let two = samples(&truth, &[(40.0, 100.0), (50.0, 180.0)]);
        assert_eq!(MountTilt::fit(&two), Err(TiltError::TooFew));
        let same = samples(&truth, &[(40.0, 100.0); 4]);
        assert_eq!(MountTilt::fit(&same), Err(TiltError::TooClose));
    }

    #[test]
    fn the_rates_follow_the_star() {
        let model = tilt(2.0, -1.0, 5.0, -3.0);
        let start: Timestamp = "2026-12-29T20:00:00Z".parse().unwrap();
        let star = Equatorial {
            ra: Angle::from_deg(23.46),
            dec: Angle::from_deg(30.66),
            epoch: Epoch::J2000,
        };
        let [ra, dec] = model.rates(star, &site(), start);
        // 5.8 degrees of lean and the offsets drift by up to 15"/s times the sine of the angle.
        assert!(ra.abs() + dec.abs() > 0.3, "{ra} {dec}");
        let later = start + SignedDuration::from_secs(20);
        let first = model.equatorial_to_mount(star, &site(), start);
        let followed = Equatorial {
            ra: first.ra + Angle::from_arcsec(ra * 20.0),
            dec: first.dec + Angle::from_arcsec(dec * 20.0),
            epoch: Epoch::J2000,
        };
        let error = |command: Equatorial| {
            let seen = model.equatorial_to_sky(command, &site(), later);
            let ra = (seen.ra - star.ra).wrap_pm180().arcsec() * star.dec.rad().cos();
            ra.hypot((seen.dec - star.dec).arcsec())
        };
        assert!(error(first) > 5.0, "drift without rates {}", error(first));
        assert!(error(followed) < 0.05, "left {}", error(followed));
        assert_eq!(
            MountTilt::default()
                .rates(star, &site(), start)
                .map(|r| r.abs() < 1e-6),
            [true; 2]
        );
    }
}
