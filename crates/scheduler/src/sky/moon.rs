// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Moon age, age-dependent avoidance separation and the allowed spans per goal.

use std::time::Duration;

use ferrosky_astrometry::ephem::{Body, position};
use ferrosky_astrometry::{Astrometry, Crossing, CrossingDirection, CrossingError, find_crossings};
use ferrosky_core::units::Angle;
use ferrosky_sequencer::build::J2000;
use jiff::Timestamp;

use super::{NightContext, Rejection, SCAN_STEP, SiteModel, SkyError};
use crate::interval::IntervalSet;
use crate::model::MoonAvoidance;

/// Mean synodic month in days, the Lorentzian's age scale.
pub const SYNODIC_DAYS: f64 = 29.53;
/// Mean synodic month used to turn elongation into age.
const SYNODIC_MEAN_DAYS: f64 = 29.530_588;
/// Mean obliquity of the ecliptic at J2000 in degrees.
const OBLIQUITY_J2000_DEG: f64 = 23.439_291_1;

/// The Moon at one instant.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MoonSample {
    /// Topocentric geometric altitude in degrees.
    pub alt_deg: f64,
    /// Topocentric right ascension, J2000, degrees.
    pub ra_deg: f64,
    /// Topocentric declination, J2000, degrees.
    pub dec_deg: f64,
    /// Age in days from the Sun-Moon elongation.
    pub age_days: f64,
}

fn ecliptic_longitude_deg(ra: Angle, dec: Angle) -> f64 {
    let epsilon = OBLIQUITY_J2000_DEG.to_radians();
    let y = ra.rad().sin() * epsilon.cos() + dec.rad().tan() * epsilon.sin();
    y.atan2(ra.rad().cos()).to_degrees().rem_euclid(360.0)
}

fn age_at(at: Timestamp) -> Option<f64> {
    let moon = position(Body::Moon, at, None)?;
    let sun = position(Body::Sun, at, None)?;
    let elongation = ecliptic_longitude_deg(moon.equatorial.ra, moon.equatorial.dec)
        - ecliptic_longitude_deg(sun.equatorial.ra, sun.equatorial.dec);
    Some(elongation.rem_euclid(360.0) / 360.0 * SYNODIC_MEAN_DAYS)
}

/// Moon age in days, from the Sun-Moon ecliptic elongation (0 at new Moon, about 14.8 at full).
#[must_use]
pub fn moon_age_days(at: Timestamp, site: &SiteModel) -> Option<f64> {
    site.valid().then(|| age_at(at)).flatten()
}

/// Moon state at `at`, memoised for the night of `ctx`.
#[must_use]
pub fn moon_sample(ctx: &NightContext, site: &SiteModel, at: Timestamp) -> Option<MoonSample> {
    if let Some(found) = ctx.samples().lock().get(&at) {
        return Some(*found);
    }
    let moon = position(Body::Moon, at, Some(&site.site))?;
    let age_days = age_at(at)?;
    ctx.count_evaluations(3);
    let (orientation, _) = Astrometry::from_iers(at, site.iers(), None);
    let horizontal = orientation.to_horizontal(moon.equatorial, &site.site);
    let value = MoonSample {
        alt_deg: horizontal.alt.deg(),
        ra_deg: moon.equatorial.ra.deg(),
        dec_deg: moon.equatorial.dec.deg(),
        age_days,
    };
    ctx.samples().lock().insert(at, value);
    Some(value)
}

/// Spans of the night with the Moon above `threshold_deg` (geometric altitude).
pub(super) fn above(
    ctx: &NightContext,
    site: &SiteModel,
    threshold_deg: f64,
) -> Result<IntervalSet, SkyError> {
    let night = &ctx.night;
    let clearance = |time| moon_sample(ctx, site, time).map(|moon| moon.alt_deg - threshold_deg);
    let at_start = clearance(night.start).ok_or(CrossingError::Unavailable(night.start))?;
    let events = find_crossings(night.start, night.end, SCAN_STEP, |time| {
        clearance(time).map(Angle::from_deg)
    })?;
    Ok(IntervalSet::from_crossings(
        night.start,
        night.end,
        at_start > 0.0,
        &events,
    ))
}

/// Separation in degrees the Moon must keep from the target, or `None` when avoidance is off.
///
/// The Lorentzian in Moon age is `d / (1 + ((0.5 - age / 29.53) / (w / 29.53))^2)`: widest at
/// full Moon. With relaxation the separation falls linearly from `d` at `maxAltDeg` to zero at
/// `minAltDeg` and the width scales from `w` to `w * scale` over the same span; at or below
/// `minAltDeg` avoidance is off. "Moon must be down" replaces the separation with an altitude
/// test, so it also gives `None`.
#[must_use]
pub fn required_separation_deg(
    moon: &MoonAvoidance,
    age_days: f64,
    moon_alt_deg: f64,
) -> Option<f64> {
    if !moon.enabled || moon.must_be_down {
        return None;
    }
    let (mut separation, mut width) = (moon.separation_deg, moon.width_days);
    if let Some(relax) = moon.relax {
        if moon_alt_deg <= relax.min_alt_deg {
            return None;
        }
        if moon_alt_deg < relax.max_alt_deg {
            let fraction =
                (moon_alt_deg - relax.min_alt_deg) / (relax.max_alt_deg - relax.min_alt_deg);
            separation *= fraction;
            width *= 1.0 + (relax.scale - 1.0) * (1.0 - fraction);
        }
    }
    let offset = (0.5 - age_days / SYNODIC_DAYS) / (width / SYNODIC_DAYS);
    Some(separation / (1.0 + offset * offset))
}

/// The rejection of a goal whose Moon rule leaves no span.
#[must_use]
pub fn reason(moon: &MoonAvoidance) -> Rejection {
    if moon.must_be_down {
        Rejection::MoonMustBeDown
    } else {
        Rejection::Moon
    }
}

/// Angular distance in degrees between two J2000 positions.
#[must_use]
pub fn separation_deg(ra1: f64, dec1: f64, ra2: f64, dec2: f64) -> f64 {
    let (d1, d2) = (dec1.to_radians(), dec2.to_radians());
    let dra = (ra1 - ra2).to_radians();
    // Haversine form, stable for small angles.
    let a = ((d1 - d2) / 2.0).sin().powi(2) + d1.cos() * d2.cos() * (dra / 2.0).sin().powi(2);
    (2.0 * a.sqrt().min(1.0).asin()).to_degrees()
}

/// Spans of the night in which the Moon is acceptable for `target` under `moon`.
///
/// # Errors
///
/// Fails for a different site than the context's or when a crossing search fails.
pub fn moon_interval(
    ctx: &NightContext,
    site: &SiteModel,
    target: J2000,
    moon: &MoonAvoidance,
) -> Result<IntervalSet, SkyError> {
    ctx.check_site(site)?;
    let night = &ctx.night;
    if !moon.enabled {
        return Ok(IntervalSet::span(night.start, night.end));
    }
    if moon.must_be_down {
        let threshold = moon.relax.map_or(0.0, |relax| relax.max_alt_deg);
        let up = if threshold == 0.0 {
            ctx.moon_up.clone()
        } else {
            above(ctx, site, threshold)?
        };
        return Ok(IntervalSet::span(night.start, night.end).subtract(&up));
    }
    let clearance = |time| {
        moon_sample(ctx, site, time).map(|state| {
            let separation =
                separation_deg(state.ra_deg, state.dec_deg, target.ra_deg, target.dec_deg);
            let required = required_separation_deg(moon, state.age_days, state.alt_deg);
            separation - required.unwrap_or(0.0)
        })
    };
    let at_start = clearance(night.start).ok_or(CrossingError::Unavailable(night.start))?;
    let events = crossings_with_dips(night.start, night.end, SCAN_STEP, clearance)?;
    Ok(IntervalSet::from_crossings(
        night.start,
        night.end,
        at_start > 0.0,
        &events,
    ))
}

/// Precision of the extremum search inside one scan step.
const DIP_PRECISION_NS: i128 = 20_000_000_000;
/// A sampled extremum closer to zero than this (plus the neighbouring change) is searched.
const DIP_MARGIN: f64 = 1.0;

fn at(nanos: i128) -> Result<Timestamp, CrossingError> {
    Timestamp::from_nanosecond(nanos).map_err(|_| CrossingError::InvalidWindow)
}

/// [`find_crossings`] plus pairs of crossings that fall inside one scan step.
///
/// The coarse scan only sees sign changes between samples. Where three neighbouring samples
/// share a sign and the middle one is the closest to zero (by less than [`DIP_MARGIN`] plus the
/// change to its neighbours), a golden-section search over the two steps finds the extremum;
/// when its sign differs, both crossings are refined to one second. Every evaluation goes
/// through `clearance`, which may memoise.
pub(crate) fn crossings_with_dips(
    start: Timestamp,
    end: Timestamp,
    step: Duration,
    mut clearance: impl FnMut(Timestamp) -> Option<f64>,
) -> Result<Vec<Crossing>, SkyError> {
    let mut events = find_crossings(start, end, step, |time| {
        clearance(time).map(Angle::from_deg)
    })?;
    let step_ns = i128::try_from(step.as_nanos()).map_err(|_| CrossingError::InvalidWindow)?;
    let (first, last) = (start.as_nanosecond(), end.as_nanosecond());
    let mut eval = |nanos: i128| -> Result<f64, SkyError> {
        let time = at(nanos)?;
        clearance(time)
            .filter(|value| value.is_finite())
            .ok_or(SkyError::Night(CrossingError::Unavailable(time)))
    };
    let mut grid = Vec::new();
    let mut instant = first;
    loop {
        grid.push((instant, eval(instant)?));
        if instant >= last {
            break;
        }
        instant = instant.saturating_add(step_ns).min(last);
    }
    let mut extra = Vec::new();
    let mut previous_candidate = None;
    for i in 1..grid.len().saturating_sub(1) {
        let ((t0, c0), (_, c1), (t2, c2)) = (grid[i - 1], grid[i], grid[i + 1]);
        let same_sign = c0 != 0.0
            && c1 != 0.0
            && c2 != 0.0
            && (c0 > 0.0) == (c1 > 0.0)
            && (c1 > 0.0) == (c2 > 0.0);
        let closest = c1.abs() <= c0.abs() && c1.abs() <= c2.abs();
        let near = c1.abs() < DIP_MARGIN + (c0 - c1).abs().max((c2 - c1).abs());
        if !(same_sign && closest && near) || previous_candidate == Some(i - 1) {
            continue;
        }
        previous_candidate = Some(i);
        let sign = c1.signum();
        // Golden-section search for the extremum towards zero of `sign * c`.
        let ratio = (5f64.sqrt() - 1.0) / 2.0;
        let (mut a, mut b) = (t0, t2);
        let inner = |a: i128, b: i128| {
            let width = (b - a) as f64 * ratio;
            (b - width as i128, a + width as i128)
        };
        let (mut x1, mut x2) = inner(a, b);
        let (mut f1, mut f2) = (sign * eval(x1)?, sign * eval(x2)?);
        while b - a > DIP_PRECISION_NS {
            if f1 < f2 {
                b = x2;
                (x2, f2) = (x1, f1);
                x1 = inner(a, b).0;
                f1 = sign * eval(x1)?;
            } else {
                a = x1;
                (x1, f1) = (x2, f2);
                x2 = inner(a, b).1;
                f2 = sign * eval(x2)?;
            }
            if f1 < 0.0 || f2 < 0.0 {
                break;
            }
        }
        let (bottom, value) = if f1 < f2 { (x1, f1) } else { (x2, f2) };
        if value >= 0.0 {
            continue;
        }
        let down = bisect(t0, bottom, sign > 0.0, &mut eval)?;
        let up = bisect(bottom, t2, sign < 0.0, &mut eval)?;
        let (into, out) = if sign > 0.0 {
            (CrossingDirection::Falling, CrossingDirection::Rising)
        } else {
            (CrossingDirection::Rising, CrossingDirection::Falling)
        };
        extra.push(Crossing {
            at: at(down)?,
            direction: into,
        });
        extra.push(Crossing {
            at: at(up)?,
            direction: out,
        });
    }
    if !extra.is_empty() {
        events.extend(extra);
        events.sort_by_key(|crossing| crossing.at);
    }
    Ok(events)
}

/// Bisect a sign change in `[low, high]` to one second; `low_above` is the sign at `low`.
fn bisect(
    mut low: i128,
    mut high: i128,
    low_above: bool,
    eval: &mut impl FnMut(i128) -> Result<f64, SkyError>,
) -> Result<i128, SkyError> {
    while high - low > 1_000_000_000 {
        let middle = low.midpoint(high);
        if (eval(middle)? > 0.0) == low_above {
            low = middle;
        } else {
            high = middle;
        }
    }
    Ok(low.midpoint(high))
}
