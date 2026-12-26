// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use std::sync::Arc;

use ferrosky_astrometry::coords_atlas::HorizonPoint;
use ferrosky_core::units::Angle;
use jiff::civil::date;

use super::moon::{SYNODIC_DAYS, required_separation_deg};
use super::*;
use crate::model::tests::{goal, sample_project};
use crate::model::{Constraints, MoonAvoidance, MoonRelax, TwilightLimit};

fn time(value: &str) -> Timestamp {
    value.parse().unwrap()
}

fn munich() -> SiteModel {
    SiteModel {
        site: Site {
            latitude: Angle::from_deg(48.137),
            longitude: Angle::from_deg(11.575),
            elevation_m: 520.0,
        },
        horizon: Vec::new(),
        iers: None,
        flip_pause: None,
    }
}

fn march() -> Timestamp {
    time("2027-03-20T22:00:00Z")
}

/// A project with one target at `ra`, `dec` and the given constraints and goal.
fn project_with(
    ra: f64,
    dec: f64,
    constraints: Constraints,
    goal: ExposureGoal,
) -> (Project, SchedTarget) {
    let mut project = sample_project("sky");
    project.constraints = constraints;
    let mut target = project.targets.remove(0);
    target.coordinates = J2000 {
        ra_deg: ra,
        dec_deg: dec,
    };
    target.goals = vec![goal];
    (project, target)
}

use crate::model::ExposureGoal;
use ferrosky_core::coords::Site;
use ferrosky_sequencer::build::J2000;

/// M81: dec +69, so it passes 21 degrees from the zenith and is up all night in March.
const M81: (f64, f64) = (148.8882, 69.0653);
const M42: (f64, f64) = (83.8221, -5.3911);

fn plain_constraints() -> Constraints {
    Constraints {
        min_altitude_deg: 30.0,
        use_horizon: false,
        meridian: MeridianMode::Flip,
        ..Constraints::default()
    }
}

fn windows(
    site: &SiteModel,
    constraints: Constraints,
    goal: ExposureGoal,
    coords: (f64, f64),
) -> TargetWindows {
    let ctx = NightContext::compute(site, march()).unwrap();
    let (project, target) = project_with(coords.0, coords.1, constraints, goal);
    target_windows(&ctx, site, &project, &target).unwrap()
}

fn any_twilight_goal() -> ExposureGoal {
    let mut goal = goal("L", 60.0, 10);
    goal.twilight = TwilightLimit {
        level: Twilight::Any,
        offset_minutes: 0,
    };
    goal
}

fn near(a: Timestamp, b: Timestamp, seconds: i64) -> bool {
    (a.as_second() - b.as_second()).abs() <= seconds
}

#[test]
fn max_altitude_removes_the_zenith_span() {
    let site = munich();
    let open = windows(&site, plain_constraints(), any_twilight_goal(), M81);
    let transit = open.transit.unwrap();
    assert!(open.altitude_ok.contains(transit));
    let capped = windows(
        &site,
        Constraints {
            max_altitude_deg: Some(60.0),
            ..plain_constraints()
        },
        any_twilight_goal(),
        M81,
    );
    assert!(!capped.altitude_ok.contains(transit));
    assert!(capped.altitude_ok.total() < open.altitude_ok.total());
    assert_eq!(capped.altitude_ok.intervals().len(), 2);
}

#[test]
fn meridian_window_keeps_transit_plus_minus() {
    let constraints = Constraints {
        meridian: MeridianMode::Avoid { window_minutes: 30 },
        ..plain_constraints()
    };
    let found = windows(&munich(), constraints, any_twilight_goal(), M81);
    let transit = found.transit.unwrap();
    let [window] = found.geometry.intervals() else {
        panic!("one window expected: {:?}", found.geometry);
    };
    assert!(near(
        window[0],
        transit.checked_sub(SignedDuration::from_mins(30)).unwrap(),
        1
    ));
    assert!(near(
        window[1],
        transit.checked_add(SignedDuration::from_mins(30)).unwrap(),
        1
    ));
}

#[test]
fn flip_pause_zone_is_removed() {
    let mut site = munich();
    site.flip_pause = Some(FlipPause {
        before_minutes: 10.0,
        after_minutes: 5.0,
    });
    let found = windows(&site, plain_constraints(), any_twilight_goal(), M81);
    let transit = found.transit.unwrap();
    let at = |minutes: i64| {
        transit
            .checked_add(SignedDuration::from_secs(minutes * 60 + minutes.signum()))
            .unwrap()
    };
    assert!(!found.geometry.contains(transit));
    assert!(!found.geometry.contains(at(-10)));
    assert!(!found.geometry.contains(at(5)));
    assert!(found.geometry.contains(at(-11)));
    assert!(found.geometry.contains(at(6)));
}

#[test]
fn custom_horizon_raises_the_limit() {
    let mut site = munich();
    let flat = windows(&site, Constraints::default(), any_twilight_goal(), M81);
    site.horizon = vec![
        HorizonPoint {
            azimuth_deg: 0.0,
            altitude_deg: 50.0,
        },
        HorizonPoint {
            azimuth_deg: 180.0,
            altitude_deg: 50.0,
        },
    ];
    let walled = windows(&site, Constraints::default(), any_twilight_goal(), M81);
    assert!(walled.altitude_ok.total() < flat.altitude_ok.total());
    assert_eq!(
        flat.altitude_ok.intersect(&walled.altitude_ok).total(),
        walled.altitude_ok.total()
    );
    let curve = altitude_curve(
        &site,
        J2000 {
            ra_deg: M81.0,
            dec_deg: M81.1,
        },
        &NightContext::compute(&site, march()).unwrap().night,
        Duration::from_secs(60),
    );
    let [edge, _] = walled.altitude_ok.intervals()[0];
    let (_, alt, _) = curve
        .iter()
        .copied()
        .min_by_key(|(t, _, _)| (t.as_second() - edge.as_second()).abs())
        .unwrap();
    assert!((alt - 50.0).abs() < 0.3, "edge altitude {alt}");
}

#[test]
fn hour_angle_window() {
    let constraints = Constraints {
        hour_angle_h: Some([-1.0, 1.0]),
        ..plain_constraints()
    };
    let found = windows(&munich(), constraints, any_twilight_goal(), M81);
    let transit = found.transit.unwrap();
    let [window] = found.geometry.intervals() else {
        panic!("one window expected");
    };
    let hour = SIDEREAL_DAY_S / 24.0;
    assert!((window[0].as_second() as f64 - (transit.as_second() as f64 - hour)).abs() < 2.0);
    assert!((window[1].as_second() as f64 - (transit.as_second() as f64 + hour)).abs() < 2.0);
}

#[test]
fn date_range_excludes_the_night() {
    let after = Constraints {
        start_date: Some(date(2027, 4, 1)),
        ..plain_constraints()
    };
    let found = windows(&munich(), after, any_twilight_goal(), M81);
    assert!(found.geometry.is_empty() && found.per_goal.is_empty());
    assert_eq!(found.reasons[0].1, Rejection::DateRange);
    let inside = Constraints {
        start_date: Some(date(2027, 3, 20)),
        end_date: Some(date(2027, 3, 20)),
        ..plain_constraints()
    };
    assert_eq!(
        windows(&munich(), inside, any_twilight_goal(), M81)
            .per_goal
            .len(),
        1
    );
    let before = Constraints {
        end_date: Some(date(2027, 3, 19)),
        ..plain_constraints()
    };
    assert_eq!(
        windows(&munich(), before, any_twilight_goal(), M81).reasons[0].1,
        Rejection::DateRange
    );
}

#[test]
fn twilight_offset_shrinks_both_ends() {
    let mut plain = goal("L", 60.0, 10);
    plain.twilight = TwilightLimit {
        level: Twilight::Astronomical,
        offset_minutes: 0,
    };
    let mut offset = plain.clone();
    offset.twilight.offset_minutes = 30;
    let wide = windows(&munich(), plain_constraints(), plain, M81);
    let narrow = windows(&munich(), plain_constraints(), offset, M81);
    let [a0, a1] = wide.usable.intervals()[0];
    let [b0, b1] = narrow.usable.intervals()[0];
    assert!(near(
        b0,
        a0.checked_add(SignedDuration::from_mins(30)).unwrap(),
        1
    ));
    assert!(near(
        b1,
        a1.checked_sub(SignedDuration::from_mins(30)).unwrap(),
        1
    ));
}

#[test]
fn lorentzian_is_widest_at_full_moon() {
    let moon = MoonAvoidance {
        enabled: true,
        ..MoonAvoidance::default()
    };
    let full = required_separation_deg(&moon, SYNODIC_DAYS / 2.0, 45.0).unwrap();
    assert!((full - 60.0).abs() < 1e-9);
    let mut last = full;
    for age in [12.0, 9.0, 6.0, 3.0, 0.5] {
        let required = required_separation_deg(&moon, age, 45.0).unwrap();
        assert!(required < last, "age {age}: {required} >= {last}");
        last = required;
    }
    let waning = required_separation_deg(&moon, SYNODIC_DAYS - 3.0, 45.0).unwrap();
    let waxing = required_separation_deg(&moon, 3.0, 45.0).unwrap();
    assert!((waning - waxing).abs() < 1e-9);
    assert!(required_separation_deg(&MoonAvoidance::default(), 14.0, 45.0).is_none());
}

#[test]
fn relax_reduces_then_disables() {
    let moon = MoonAvoidance {
        enabled: true,
        relax: Some(MoonRelax {
            scale: 0.5,
            min_alt_deg: 0.0,
            max_alt_deg: 30.0,
        }),
        ..MoonAvoidance::default()
    };
    let age = SYNODIC_DAYS / 2.0;
    let high = required_separation_deg(&moon, age, 60.0).unwrap();
    let middle = required_separation_deg(&moon, age, 15.0).unwrap();
    let low = required_separation_deg(&moon, age, 3.0).unwrap();
    assert!((high - 60.0).abs() < 1e-9);
    assert!(middle < high && low < middle && low > 0.0);
    assert!(required_separation_deg(&moon, age, 0.0).is_none());
    assert!(required_separation_deg(&moon, age, -20.0).is_none());
}

#[test]
fn must_be_down_rejects_while_up() {
    let site = munich();
    let ctx = NightContext::compute(&site, march()).unwrap();
    assert!(!ctx.moon_up.is_empty(), "the Moon rises in this night");
    let down = MoonAvoidance {
        enabled: true,
        must_be_down: true,
        ..MoonAvoidance::default()
    };
    let allowed = moon::moon_interval(
        &ctx,
        &site,
        J2000 {
            ra_deg: M81.0,
            dec_deg: M81.1,
        },
        &down,
    )
    .unwrap();
    assert!(allowed.intersect(&ctx.moon_up).is_empty());
    assert!(allowed.total() + ctx.moon_up.total() >= Duration::from_secs(86_399));
    // A goal confined to the Moon-up hours is rejected for the Moon.
    let mut moon_goal = any_twilight_goal();
    moon_goal.moon = down;
    let (project, target) = project_with(M81.0, M81.1, plain_constraints(), moon_goal);
    let found = target_windows(&ctx, &site, &project, &target).unwrap();
    assert!(found.per_goal[0].1.intersect(&ctx.moon_up).is_empty());
}

#[test]
fn circumpolar_target_has_a_window_without_rise() {
    let found = windows(
        &munich(),
        plain_constraints(),
        any_twilight_goal(),
        (37.95, 89.26),
    );
    let night = NightContext::compute(&munich(), march()).unwrap().night;
    assert_eq!(found.altitude_ok, IntervalSet::span(night.start, night.end));
    assert_eq!(found.usable, IntervalSet::span(night.start, night.end));
}

#[test]
fn polar_night_without_twilight_rejects_cleanly() {
    let mut site = munich();
    site.site.latitude = Angle::from_deg(78.0);
    site.site.longitude = Angle::from_deg(15.0);
    let ctx = NightContext::compute(&site, time("2027-06-21T12:00:00Z")).unwrap();
    assert!(ctx.twilight_for(Twilight::Astronomical).is_empty());
    let (project, target) = project_with(10.0, 60.0, plain_constraints(), goal("L", 60.0, 10));
    let found = target_windows(&ctx, &site, &project, &target).unwrap();
    assert!(found.usable.is_empty());
    assert_eq!(found.reasons[0].1, Rejection::Twilight);
}

#[test]
fn cache_hits_for_same_key_and_misses_after_edit() {
    let site = munich();
    let ctx = NightContext::compute(&site, march()).unwrap();
    let (mut project, target) =
        project_with(M81.0, M81.1, plain_constraints(), goal("L", 60.0, 10));
    let mut cache = WindowCache::new();
    let first = cache
        .get_or_compute(&ctx, &site, &project, &target)
        .unwrap();
    let again = cache
        .get_or_compute(&ctx, &site, &project, &target)
        .unwrap();
    assert!(Arc::ptr_eq(&first, &again));
    project.constraints.min_altitude_deg = 45.0;
    let edited = cache
        .get_or_compute(&ctx, &site, &project, &target)
        .unwrap();
    assert!(!Arc::ptr_eq(&first, &edited));
    assert!(edited.altitude_ok.total() < first.altitude_ok.total());
    let mut moved = target.clone();
    moved.coordinates.dec_deg = 40.0;
    let other = cache.get_or_compute(&ctx, &site, &project, &moved).unwrap();
    assert!(!Arc::ptr_eq(&edited, &other));
    assert_eq!(cache.len(), 3);
}

#[test]
fn shared_orientation_cache_only_keeps_scan_instants() {
    let site = munich();
    let ctx = NightContext::compute(&site, march()).unwrap();
    let start = ctx.night.start;
    let grid = start + SignedDuration::from_secs(600);
    let refined = grid + SignedDuration::from_nanos(1);
    for time in [start, grid, refined, grid, start] {
        let expected = Astrometry::from_iers(time, site.iers(), None).0;
        let actual = ctx.orientation(&site, time);
        let longitude = site.site.longitude;
        assert_eq!(
            expected.local_sidereal_time(longitude),
            actual.local_sidereal_time(longitude)
        );
    }
    assert_eq!(ctx.orientations.lock().len(), 2);
}

#[test]
fn evaluation_budget_per_target() {
    let site = munich();
    let ctx = NightContext::compute(&site, march()).unwrap();
    let mut goals = Vec::new();
    for separation in [30.0, 60.0, 90.0] {
        let mut moon_goal = any_twilight_goal();
        moon_goal.moon = MoonAvoidance {
            enabled: true,
            separation_deg: separation,
            ..MoonAvoidance::default()
        };
        goals.push(moon_goal);
    }
    let (project, mut target) = project_with(M42.0, M42.1, plain_constraints(), goals.remove(0));
    target.goals.extend(goals);
    let before = ctx.ephemeris_evaluations();
    target_windows(&ctx, &site, &project, &target).unwrap();
    let used = ctx.ephemeris_evaluations();
    assert!(
        used <= 600,
        "{used} evaluations for the night context and one target"
    );
    assert!(used >= before);
}

#[test]
fn context_of_another_site_is_refused() {
    let site = munich();
    let ctx = NightContext::compute(&site, march()).unwrap();
    let mut other = munich();
    other.site.latitude = Angle::from_deg(10.0);
    let (project, target) = project_with(M81.0, M81.1, plain_constraints(), goal("L", 60.0, 10));
    assert_eq!(
        target_windows(&ctx, &other, &project, &target).unwrap_err(),
        SkyError::ContextMismatch
    );
}

#[test]
fn crossing_pair_inside_one_step_is_found() {
    use ferrosky_astrometry::CrossingDirection;
    // A dip below zero from 1400 s to 1600 s: every 600 s sample is positive.
    let origin = time("2027-03-20T12:00:00Z");
    let dip = |at: Timestamp| {
        let s = at.duration_since(origin).as_secs_f64();
        Some(0.01 * (s - 1500.0).abs() - 1.0)
    };
    let end = origin.checked_add(SignedDuration::from_secs(3600)).unwrap();
    let step = Duration::from_secs(600);
    let coarse =
        ferrosky_astrometry::find_crossings(origin, end, step, |at| dip(at).map(Angle::from_deg))
            .unwrap();
    assert!(coarse.is_empty(), "the coarse scan misses the pair");
    let found = moon::crossings_with_dips(origin, end, step, dip).unwrap();
    assert_eq!(found.len(), 2);
    assert_eq!(found[0].direction, CrossingDirection::Falling);
    assert_eq!(found[1].direction, CrossingDirection::Rising);
    let offset = |i: usize| found[i].at.duration_since(origin).as_secs_f64();
    assert!((offset(0) - 1400.0).abs() <= 1.0 && (offset(1) - 1600.0).abs() <= 1.0);
    // A positive bump inside a negative stretch is found the same way.
    let bump = |at: Timestamp| dip(at).map(|v| -v);
    let found = moon::crossings_with_dips(origin, end, step, bump).unwrap();
    assert_eq!(found.len(), 2);
    assert_eq!(found[0].direction, CrossingDirection::Rising);
    // Far from zero nothing extra is searched.
    let far = |at: Timestamp| dip(at).map(|v| v + 50.0);
    assert_eq!(
        moon::crossings_with_dips(origin, end, step, far).unwrap(),
        Vec::new()
    );
}
