// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Visibility windows by interval arithmetic: per target and goal, the part of the observing
//! night in which the target is high enough, in the right part of the sky, dark enough and clear
//! of the Moon. Edges come from smooth threshold crossings; transit and hour angle are analytic.

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use ferrosky_astrometry::coords_atlas::HorizonPoint;
pub use ferrosky_astrometry::coords_atlas::horizon_altitude_at_azimuth;
pub use ferrosky_astrometry::night::ObservingNight;
use ferrosky_astrometry::night::{SolarLevel, SunAltitudes, darkness, observing_night};
use ferrosky_astrometry::{Astrometry, CrossingError, IersCache, find_crossings};
use ferrosky_core::coords::{Epoch, Equatorial, Site};
use ferrosky_core::units::Angle;
use ferrosky_sequencer::build::J2000;
use jiff::{SignedDuration, Timestamp, tz::TimeZone};
use parking_lot::Mutex;
use uuid::Uuid;

use crate::interval::IntervalSet;
use crate::model::{Constraints, MeridianMode, Project, SchedTarget, Twilight};

mod cache;
pub mod moon;
#[cfg(test)]
mod tests;

pub use cache::WindowCache;

/// Length of a sidereal day in seconds.
pub const SIDEREAL_DAY_S: f64 = 86_164.090_5;
/// Scan step for threshold crossings.
const SCAN_STEP: Duration = Duration::from_secs(600);
/// Extra margin on each side of the flip pause zone.
const FLIP_MARGIN: SignedDuration = SignedDuration::from_secs(30);

/// The observing site with everything the sky code needs from the active profile.
#[derive(Clone, Debug)]
pub struct SiteModel {
    /// Geodetic position.
    pub site: Site,
    /// Custom horizon profile, sorted by azimuth; fewer than two points means none.
    pub horizon: Vec<HorizonPoint>,
    /// Earth orientation data, when available.
    pub iers: Option<Arc<IersCache>>,
    /// Mount pause around the meridian, from the profile's flip settings.
    pub flip_pause: Option<FlipPause>,
}

/// Time the mount stays paused around the meridian for a flip.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FlipPause {
    /// Minutes before transit.
    pub before_minutes: f64,
    /// Minutes after transit.
    pub after_minutes: f64,
}

impl SiteModel {
    /// A stable hash of everything that changes visibility (the IERS data excluded).
    #[must_use]
    pub fn key(&self) -> u64 {
        let mut hasher = DefaultHasher::new();
        for value in [
            self.site.latitude.deg(),
            self.site.longitude.deg(),
            self.site.elevation_m,
        ] {
            value.to_bits().hash(&mut hasher);
        }
        for point in &self.horizon {
            point.azimuth_deg.to_bits().hash(&mut hasher);
            point.altitude_deg.to_bits().hash(&mut hasher);
        }
        if let Some(pause) = self.flip_pause {
            pause.before_minutes.to_bits().hash(&mut hasher);
            pause.after_minutes.to_bits().hash(&mut hasher);
        }
        self.iers.is_some().hash(&mut hasher);
        hasher.finish()
    }

    pub(crate) fn valid(&self) -> bool {
        let site = &self.site;
        site.latitude.deg().is_finite()
            && site.longitude.deg().is_finite()
            && site.elevation_m.is_finite()
            && site.latitude.deg().abs() <= 90.0
    }

    fn iers(&self) -> Option<&IersCache> {
        self.iers.as_deref()
    }
}

/// Why a window calculation failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SkyError {
    /// The observing night or a crossing search failed.
    #[error("night calculation failed: {0}")]
    Night(CrossingError),
    /// The site is not a valid position.
    #[error("the observing site is not valid")]
    SiteInvalid,
    /// The context was computed for a different site than the one passed in.
    #[error("the night context belongs to a different site")]
    ContextMismatch,
}

impl From<CrossingError> for SkyError {
    fn from(error: CrossingError) -> Self {
        Self::Night(error)
    }
}

pub use crate::planner::Rejection;

/// Everything shared by all targets of one night at one site.
#[derive(Debug)]
pub struct NightContext {
    /// The observing night.
    pub night: ObservingNight,
    /// Spans with the Sun below each level, in the order astronomical, nautical, civil and any
    /// (the whole night).
    pub twilight: [IntervalSet; 4],
    /// Spans with the Moon above the geometric horizon.
    pub moon_up: IntervalSet,
    site_key: u64,
    moon_samples: Mutex<HashMap<Timestamp, moon::MoonSample>>,
    orientations: Mutex<HashMap<Timestamp, Astrometry>>,
    evaluations: AtomicU64,
}

impl NightContext {
    // Every target uses the same coarse grid. Keep only those instants, since refined
    // crossings depend on the target and would grow the cache with every project.
    fn orientation(&self, site: &SiteModel, time: Timestamp) -> Astrometry {
        let elapsed = time.duration_since(self.night.start);
        if elapsed.subsec_nanos() == 0
            && elapsed
                .as_secs()
                .unsigned_abs()
                .is_multiple_of(SCAN_STEP.as_secs())
            && (self.night.start..=self.night.end).contains(&time)
        {
            return *self
                .orientations
                .lock()
                .entry(time)
                .or_insert_with(|| Astrometry::from_iers(time, site.iers(), None).0);
        }
        Astrometry::from_iers(time, site.iers(), None).0
    }

    /// Compute the context of the night that contains `at`.
    ///
    /// # Errors
    ///
    /// Fails for an invalid site or when a crossing search fails.
    pub fn compute(site: &SiteModel, at: Timestamp) -> Result<Self, SkyError> {
        if !site.valid() {
            return Err(SkyError::SiteInvalid);
        }
        let night = observing_night(at, site.site.longitude)?;
        let mut sun = SunAltitudes::new();
        let at_start = sun
            .altitude(night.start, &site.site, site.iers())
            .ok_or(CrossingError::Unavailable(night.start))?;
        let mut twilight = Vec::with_capacity(4);
        for level in [
            SolarLevel::Astronomical,
            SolarLevel::Nautical,
            SolarLevel::Civil,
        ] {
            let threshold = level.threshold_deg();
            let events =
                sun.crossings(night.start, night.end, threshold, &site.site, site.iers())?;
            twilight.push(IntervalSet::from_intervals(darkness(
                night.start,
                night.end,
                at_start.deg() < threshold,
                &events,
            )));
        }
        twilight.push(IntervalSet::span(night.start, night.end));
        let Ok(twilight) = <[IntervalSet; 4]>::try_from(twilight) else {
            return Err(SkyError::SiteInvalid);
        };
        let mut context = Self {
            night,
            twilight,
            moon_up: IntervalSet::empty(),
            site_key: site.key(),
            moon_samples: Mutex::new(HashMap::new()),
            orientations: Mutex::new(HashMap::new()),
            evaluations: AtomicU64::new(0),
        };
        context.moon_up = moon::above(&context, site, 0.0)?;
        Ok(context)
    }

    /// The span in which the Sun is below the level of `twilight`.
    #[must_use]
    pub fn twilight_for(&self, twilight: Twilight) -> &IntervalSet {
        &self.twilight[match twilight {
            Twilight::Astronomical => 0,
            Twilight::Nautical => 1,
            Twilight::Civil => 2,
            Twilight::Any => 3,
        }]
    }

    /// Apply the same offset for both the scheduling window and its wait reason.
    pub(crate) fn goal_twilight(&self, limit: crate::model::TwilightLimit) -> IntervalSet {
        shrink_inside(
            self.twilight_for(limit.level),
            Duration::from_secs(u64::from(limit.offset_minutes) * 60),
            &self.night,
        )
    }

    /// Number of Sun and Moon ephemeris evaluations made so far for this night.
    #[must_use]
    pub fn ephemeris_evaluations(&self) -> u64 {
        self.evaluations.load(Ordering::Relaxed)
    }

    pub(crate) fn check_site(&self, site: &SiteModel) -> Result<(), SkyError> {
        if self.site_key == site.key() {
            Ok(())
        } else {
            Err(SkyError::ContextMismatch)
        }
    }

    pub(crate) fn count_evaluations(&self, count: u64) {
        self.evaluations.fetch_add(count, Ordering::Relaxed);
    }

    pub(crate) fn samples(&self) -> &Mutex<HashMap<Timestamp, moon::MoonSample>> {
        &self.moon_samples
    }
}

/// The windows of one target tonight.
#[derive(Clone, Debug, PartialEq)]
pub struct TargetWindows {
    /// Upper transit within the night.
    pub transit: Option<Timestamp>,
    /// Above the altitude limit (horizon or minimum) and below the maximum altitude.
    pub altitude_ok: IntervalSet,
    /// `altitude_ok` with the meridian window or flip pause, hour angle and date range applied.
    pub geometry: IntervalSet,
    /// Why `geometry` is empty, when it is: the first constraint that removed the last span.
    pub geometry_reason: Option<Rejection>,
    /// Per enabled goal that passed geometry: geometry and twilight, before the Moon.
    pub dark: Vec<(Uuid, IntervalSet)>,
    /// Per enabled goal with any span left: geometry, twilight and Moon. The project's minimum
    /// time is not applied here; the planner applies it with the remaining-work exception.
    pub per_goal: Vec<(Uuid, IntervalSet)>,
    /// Union of `per_goal` with the project's minimum time applied.
    pub usable: IntervalSet,
    /// Why a goal has no interval tonight.
    pub reasons: Vec<(Uuid, Rejection)>,
}

/// Cached horizontal positions of one fixed sky position.
struct Track<'a> {
    equatorial: Equatorial,
    site: &'a SiteModel,
    context: Option<&'a NightContext>,
    samples: RefCell<HashMap<Timestamp, (f64, f64)>>,
}

impl<'a> Track<'a> {
    fn new(site: &'a SiteModel, target: J2000) -> Self {
        Self {
            equatorial: Equatorial {
                ra: Angle::from_deg(target.ra_deg),
                dec: Angle::from_deg(target.dec_deg),
                epoch: Epoch::J2000,
            },
            site,
            context: None,
            samples: RefCell::new(HashMap::new()),
        }
    }

    /// Altitude and azimuth in degrees.
    fn horizontal(&self, time: Timestamp) -> (f64, f64) {
        if let Some(value) = self.samples.borrow().get(&time) {
            return *value;
        }
        let orientation = self.context.map_or_else(
            || Astrometry::from_iers(time, self.site.iers(), None).0,
            |ctx| ctx.orientation(self.site, time),
        );
        let horizontal = orientation.to_horizontal(self.equatorial, &self.site.site);
        let value = (horizontal.alt.deg(), horizontal.az.deg());
        self.samples.borrow_mut().insert(time, value);
        value
    }
}

fn crossing_set(
    night: &ObservingNight,
    mut clearance: impl FnMut(Timestamp) -> f64,
) -> Result<IntervalSet, SkyError> {
    let at_start = clearance(night.start) > 0.0;
    let events = find_crossings(night.start, night.end, SCAN_STEP, |time| {
        Some(Angle::from_deg(clearance(time)))
    })?;
    Ok(IntervalSet::from_crossings(
        night.start,
        night.end,
        at_start,
        &events,
    ))
}

/// Upper transits of a J2000 position around the night, one sidereal day apart.
fn transits(site: &SiteModel, target: J2000, night: &ObservingNight) -> Vec<Timestamp> {
    let equatorial = Equatorial {
        ra: Angle::from_deg(target.ra_deg),
        dec: Angle::from_deg(target.dec_deg),
        epoch: Epoch::J2000,
    };
    let hour_angle = |time: Timestamp| {
        let (orientation, _) = Astrometry::from_iers(time, site.iers(), None);
        let apparent = orientation.transform(equatorial, Epoch::JNow);
        (orientation.local_sidereal_time(site.site.longitude) - apparent.ra)
            .wrap_pm180()
            .deg()
    };
    let shift = |time: Timestamp, seconds: f64| {
        #[allow(clippy::cast_possible_truncation)]
        let nanos = (seconds * 1e9) as i64;
        time.checked_add(SignedDuration::from_nanos(nanos))
            .unwrap_or(time)
    };
    // Hour angle grows by 360 degrees per sidereal day; two Newton steps refine the estimate.
    let mut first = shift(
        night.start,
        -hour_angle(night.start) / 360.0 * SIDEREAL_DAY_S,
    );
    for _ in 0..2 {
        first = shift(first, -hour_angle(first) / 360.0 * SIDEREAL_DAY_S);
    }
    (-2..=2)
        .map(|day| shift(first, f64::from(day) * SIDEREAL_DAY_S))
        .collect()
}

fn around(centres: &[Timestamp], before: SignedDuration, after: SignedDuration) -> IntervalSet {
    IntervalSet::from_intervals(centres.iter().filter_map(|&centre| {
        Some([
            centre.checked_sub(before).ok()?,
            centre.checked_add(after).ok()?,
        ])
    }))
}

fn seconds(value: f64) -> SignedDuration {
    SignedDuration::from_secs_f64(value.max(0.0))
}

/// Local civil date of the evening a night starts, from its mean noon start.
fn night_date(night: &ObservingNight, longitude: Angle) -> jiff::civil::Date {
    #[allow(clippy::cast_possible_truncation)]
    let offset = (longitude.deg() * 240.0).round() as i64;
    night
        .start
        .checked_add(SignedDuration::from_secs(offset))
        .unwrap_or(night.start)
        .to_zoned_datetime(TimeZone::UTC)
        .date()
}

/// Cut `offset` from both ends of every twilight span except at the night's own edges.
fn shrink_inside(set: &IntervalSet, offset: Duration, night: &ObservingNight) -> IntervalSet {
    if offset.is_zero() {
        return set.clone();
    }
    let edge = SignedDuration::try_from(offset).unwrap_or(SignedDuration::MAX);
    IntervalSet::from_intervals(set.intervals().iter().filter_map(|&[start, end]| {
        let start = if start == night.start {
            start
        } else {
            start.checked_add(edge).ok()?
        };
        let end = if end == night.end {
            end
        } else {
            end.checked_sub(edge).ok()?
        };
        (end > start).then_some([start, end])
    }))
}

/// Altitude and azimuth of a fixed J2000 position every `step`, from the night's start to its
/// end: `(time, altitude_deg, azimuth_deg)`. Meant for the GUI's altitude chart.
#[must_use]
pub fn altitude_curve(
    site: &SiteModel,
    target: J2000,
    night: &ObservingNight,
    step: Duration,
) -> Vec<(Timestamp, f64, f64)> {
    let track = Track::new(site, target);
    let Ok(step) = SignedDuration::try_from(step) else {
        return Vec::new();
    };
    if step <= SignedDuration::ZERO {
        return Vec::new();
    }
    let mut curve = Vec::new();
    let mut time = night.start;
    while time <= night.end {
        let (alt, az) = track.horizontal(time);
        curve.push((time, alt, az));
        match time.checked_add(step) {
            Ok(next) => time = next,
            Err(_) => break,
        }
    }
    curve
}

/// Altitude and azimuth in degrees of a fixed J2000 position at each of `times`.
#[must_use]
pub fn altitudes(
    site: &SiteModel,
    ctx: &NightContext,
    target: J2000,
    times: &[Timestamp],
) -> Vec<(f64, f64)> {
    let mut track = Track::new(site, target);
    track.context = Some(ctx);
    times.iter().map(|time| track.horizontal(*time)).collect()
}

/// Effective minimum altitude at an azimuth, including the site's custom horizon.
#[must_use]
pub fn altitude_limit(site: &SiteModel, constraints: &Constraints, azimuth: f64) -> f64 {
    let minimum = constraints.min_altitude_deg;
    if constraints.use_horizon {
        minimum.max(
            horizon_altitude_at_azimuth(&site.horizon, azimuth, 0.0)
                + constraints.horizon_offset_deg,
        )
    } else {
        minimum
    }
}

/// Spans above the altitude limit, and the same spans below the maximum altitude.
fn altitude_set(
    night: &ObservingNight,
    site: &SiteModel,
    track: &Track<'_>,
    constraints: &Constraints,
) -> Result<(IntervalSet, IntervalSet), SkyError> {
    let above = crossing_set(night, |time| {
        let (alt, az) = track.horizontal(time);
        alt - altitude_limit(site, constraints, az)
    })?;
    let mut altitude_ok = above.clone();
    if let Some(maximum) = constraints.max_altitude_deg
        && !altitude_ok.is_empty()
    {
        let below = crossing_set(night, |time| maximum - track.horizontal(time).0)?;
        altitude_ok = altitude_ok.intersect(&below);
    }
    Ok((above, altitude_ok))
}

/// Apply the meridian handling and the hour-angle window around the given transits. Returns
/// the remaining spans and, when a step removed the last span, the reason of that step.
fn apply_sky_position(
    mut geometry: IntervalSet,
    site: &SiteModel,
    constraints: &Constraints,
    transit_times: &[Timestamp],
) -> (IntervalSet, Option<Rejection>) {
    let mut reason = None;
    let mut step = |geometry: &IntervalSet, next: IntervalSet, why: Rejection| {
        if reason.is_none() && !geometry.is_empty() && next.is_empty() {
            reason = Some(why);
        }
        next
    };
    match constraints.meridian {
        MeridianMode::Avoid { window_minutes } => {
            let half = seconds(f64::from(window_minutes) * 60.0);
            let next = geometry.intersect(&around(transit_times, half, half));
            geometry = step(&geometry, next, Rejection::MeridianWindow);
        }
        MeridianMode::Flip => {
            if let Some(pause) = site.flip_pause {
                let zone = around(
                    transit_times,
                    seconds(pause.before_minutes * 60.0) + FLIP_MARGIN,
                    seconds(pause.after_minutes * 60.0) + FLIP_MARGIN,
                );
                let next = geometry.subtract(&zone);
                geometry = step(&geometry, next, Rejection::FlipPause);
            }
        }
    }
    if let Some([from, to]) = constraints.hour_angle_h {
        let sidereal_hour = SIDEREAL_DAY_S / 24.0;
        let window = IntervalSet::from_intervals(transit_times.iter().filter_map(|&transit| {
            let start = transit
                .checked_add(SignedDuration::from_secs_f64(from * sidereal_hour))
                .ok()?;
            let end = transit
                .checked_add(SignedDuration::from_secs_f64(to * sidereal_hour))
                .ok()?;
            Some([start, end])
        }));
        let next = geometry.intersect(&window);
        geometry = step(&geometry, next, Rejection::HourAngle);
    }
    (geometry, reason)
}

/// Compute the windows of one target for the night of `ctx`.
///
/// # Errors
///
/// Fails when the site is invalid or differs from the context's, or a crossing search fails.
pub fn target_windows(
    ctx: &NightContext,
    site: &SiteModel,
    project: &Project,
    target: &SchedTarget,
) -> Result<TargetWindows, SkyError> {
    if !site.valid() {
        return Err(SkyError::SiteInvalid);
    }
    ctx.check_site(site)?;
    let night = &ctx.night;
    let constraints = &project.constraints;
    let mut track = Track::new(site, target.coordinates);
    track.context = Some(ctx);
    let transit_times = transits(site, target.coordinates, night);
    let transit = transit_times
        .iter()
        .copied()
        .find(|&time| time >= night.start && time < night.end);

    let (above, altitude_ok) = altitude_set(night, site, &track, constraints)?;

    let date_ok = {
        let date = night_date(night, site.site.longitude);
        constraints.start_date.is_none_or(|first| date >= first)
            && constraints.end_date.is_none_or(|last| date <= last)
    };
    let (geometry, geometry_reason) = if !date_ok {
        (IntervalSet::empty(), Some(Rejection::DateRange))
    } else if above.is_empty() {
        (IntervalSet::empty(), Some(Rejection::NotVisible))
    } else if altitude_ok.is_empty() {
        (IntervalSet::empty(), Some(Rejection::MaxAltitude))
    } else {
        let (geometry, reason) =
            apply_sky_position(altitude_ok.clone(), site, constraints, &transit_times);
        let reason = reason.or_else(|| geometry.is_empty().then_some(Rejection::NotVisible));
        (geometry, reason)
    };

    let minimum = Duration::from_secs(u64::from(project.minimum_time_minutes) * 60);
    let mut dark_sets = Vec::new();
    let mut per_goal = Vec::new();
    let mut reasons = Vec::new();
    let mut moon_sets: Vec<(crate::model::MoonAvoidance, IntervalSet)> = Vec::new();
    for goal in target.goals.iter().filter(|goal| goal.enabled) {
        if let Some(reason) = geometry_reason {
            reasons.push((goal.id, reason));
            continue;
        }
        let twilight = ctx.goal_twilight(goal.twilight);
        let dark = geometry.intersect(&twilight);
        if dark.is_empty() {
            reasons.push((goal.id, Rejection::Twilight));
            continue;
        }
        let clear = if goal.moon.enabled {
            let cached = moon_sets.iter().find(|(m, _)| *m == goal.moon);
            if let Some((_, set)) = cached {
                dark.intersect(set)
            } else {
                let set = moon::moon_interval(ctx, site, target.coordinates, &goal.moon)?;
                let clear = dark.intersect(&set);
                moon_sets.push((goal.moon, set));
                clear
            }
        } else {
            dark.clone()
        };
        if clear.is_empty() {
            reasons.push((goal.id, moon::reason(&goal.moon)));
        } else {
            per_goal.push((goal.id, clear));
        }
        dark_sets.push((goal.id, dark));
    }
    let usable = per_goal
        .iter()
        .fold(IntervalSet::empty(), |all, (_, set)| all.union(set))
        .drop_shorter_than(minimum);
    Ok(TargetWindows {
        transit,
        altitude_ok,
        geometry,
        geometry_reason,
        dark: dark_sets,
        per_goal,
        usable,
        reasons,
    })
}
