// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! An example project for the coming night: four well-known targets, one after the other, each
//! while it stands high at this site.

use ferrosky_sequencer::build::J2000;
use jiff::{SignedDuration, Timestamp};
use uuid::Uuid;

use crate::model::{
    Constraints, ExposureGoal, ExposureOrder, GradingRules, MoonAvoidance, Project, SchedTarget,
    Twilight, TwilightLimit,
};
use crate::sky::moon::moon_sample;
use crate::sky::{NightContext, SiteModel, altitude_limit, altitudes};

/// Targets of the example.
pub const EXAMPLE_TARGETS: usize = 4;
/// Exposure time of the example in seconds.
const EXPOSURE_S: u32 = 120;
/// Time between two frames that the example allows for, in seconds.
const BETWEEN_S: u32 = 8;
/// A shorter rest of the night is not worth a plan.
const SHORTEST_NIGHT: SignedDuration = SignedDuration::from_hours(2);
/// Closer to a Moon above the horizon than this, a target is the last choice.
const MOON_DISTANCE_DEG: f64 = 35.0;
/// Base of the fixed identifiers: loading the example again renews its project.
const ID: u128 = 0xfe44_0e7a_0000_4000_8000_0000_0000_0000;

/// Bright, well-known objects over the whole sky: name, right ascension, declination (J2000).
const OBJECTS: [(&str, f64, f64); 48] = [
    ("NGC 55", 3.72, -39.20),
    ("NGC 104", 6.02, -72.08),
    ("M 31", 10.685, 41.269),
    ("NGC 253", 11.888, -25.288),
    ("M 33", 23.462, 30.660),
    ("NGC 869", 34.75, 57.13),
    ("NGC 891", 35.64, 42.35),
    ("IC 1805", 38.20, 61.45),
    ("NGC 1365", 53.402, -36.141),
    ("M 45", 56.75, 24.117),
    ("NGC 1499", 60.30, 36.40),
    ("M 1", 83.633, 22.014),
    ("M 42", 83.822, -5.391),
    ("NGC 2070", 84.676, -69.101),
    ("IC 434", 85.25, -2.46),
    ("M 35", 92.27, 24.34),
    ("NGC 2244", 97.98, 4.94),
    ("NGC 2264", 100.25, 9.88),
    ("NGC 2403", 114.21, 65.60),
    ("M 44", 130.10, 19.67),
    ("NGC 2903", 143.04, 21.50),
    ("M 81", 148.888, 69.065),
    ("NGC 3372", 161.26, -59.87),
    ("M 66", 170.06, 12.99),
    ("M 106", 184.74, 47.304),
    ("NGC 4565", 189.087, 25.988),
    ("M 104", 189.998, -11.623),
    ("NGC 5128", 201.365, -43.019),
    ("NGC 5139", 201.697, -47.480),
    ("M 51", 202.470, 47.195),
    ("M 83", 204.254, -29.866),
    ("M 3", 205.548, 28.377),
    ("M 101", 210.802, 54.349),
    ("M 5", 229.638, 2.081),
    ("M 13", 250.423, 36.461),
    ("NGC 6397", 265.175, -53.674),
    ("M 8", 270.92, -24.38),
    ("M 16", 274.70, -13.81),
    ("M 57", 283.396, 33.029),
    ("NGC 6744", 287.44, -63.86),
    ("M 27", 299.902, 22.721),
    ("NGC 6888", 303.03, 38.35),
    ("NGC 6992", 313.80, 31.70),
    ("NGC 7000", 314.75, 44.37),
    ("M 15", 322.493, 12.167),
    ("IC 1396", 324.70, 57.50),
    ("NGC 7293", 337.41, -20.84),
    ("NGC 7635", 350.20, 61.20),
];

/// The dark time of this night from `from` on, with the twilight it lasts to. `None` when less
/// than two hours are left or the night does not get dark.
#[must_use]
pub fn dark_time(night: &NightContext, from: Timestamp) -> Option<([Timestamp; 2], Twilight)> {
    let levels = [Twilight::Astronomical, Twilight::Nautical, Twilight::Civil];
    levels
        .into_iter()
        .zip(&night.twilight)
        .find_map(|(level, dark)| {
            let span = dark
                .intervals()
                .iter()
                .map(|[start, end]| [(*start).max(from), *end])
                .max_by_key(|[start, end]| end.duration_since(*start))?;
            (span[1].duration_since(span[0]) >= SHORTEST_NIGHT).then_some((span, level))
        })
}

/// How well an object stands between `start` and `end`: its smallest height above the horizon
/// of the site, far less beside the Moon.
fn rating(
    site: &SiteModel,
    night: &NightContext,
    object: usize,
    [start, end]: [Timestamp; 2],
) -> f64 {
    let (_, ra_deg, dec_deg) = OBJECTS[object];
    let step = end.duration_since(start) / 4;
    let times: Vec<Timestamp> = (0..=4)
        .filter_map(|i| start.checked_add(step * i).ok())
        .collect();
    let ground = Constraints {
        min_altitude_deg: 0.0,
        ..Constraints::default()
    };
    let lowest = altitudes(site, night, J2000 { ra_deg, dec_deg }, &times)
        .into_iter()
        .map(|(altitude, azimuth)| altitude - altitude_limit(site, &ground, azimuth))
        .fold(f64::INFINITY, f64::min);
    let beside_moon = times
        .get(2)
        .and_then(|time| moon_sample(night, site, *time))
        .is_some_and(|moon| {
            let (a, b) = (dec_deg.to_radians(), moon.dec_deg.to_radians());
            let cosine =
                a.sin() * b.sin() + a.cos() * b.cos() * (ra_deg - moon.ra_deg).to_radians().cos();
            moon.alt_deg > 0.0 && cosine > MOON_DISTANCE_DEG.to_radians().cos()
        });
    lowest - if beside_moon { 60.0 } else { 0.0 }
}

/// Four targets for the dark time from `from` on, or `None` without one. `filters` are the
/// filters of the profile; `overshoot_percent` is how far the planner exceeds a goal without
/// grading.
#[must_use]
pub fn example_project(
    site: &SiteModel,
    night: &NightContext,
    from: Timestamp,
    name: &str,
    filters: &[String],
    overshoot_percent: u32,
) -> Option<Project> {
    let ([start, end], twilight) = dark_time(night, from)?;
    let slot = end.duration_since(start) / 4;
    let filter = filters
        .iter()
        .find(|filter| {
            ["l", "lum", "luminance", "luminanz"].contains(&filter.trim().to_lowercase().as_str())
        })
        .or(filters.first());
    let seconds = u32::try_from(slot.as_secs()).unwrap_or(u32::MAX);
    let frames = seconds / (EXPOSURE_S + BETWEEN_S) * 100 / overshoot_percent.max(100);
    let mut chosen: Vec<usize> = Vec::new();
    let mut lowest = f64::INFINITY;
    let mut slot_start = start;
    for _ in 0..EXAMPLE_TARGETS {
        let slot_end = slot_start.checked_add(slot).ok()?.min(end);
        let (object, height) = (0..OBJECTS.len())
            .filter(|object| !chosen.contains(object))
            .map(|object| (object, rating(site, night, object, [slot_start, slot_end])))
            .max_by(|a, b| a.1.total_cmp(&b.1))?;
        lowest = lowest.min(height);
        chosen.push(object);
        slot_start = slot_end;
    }
    let id = |part: usize, object: usize| Uuid::from_u128(ID + (part << 16 | object) as u128);
    Some(Project {
        id: id(1, 0),
        name: name.to_owned(),
        enabled: true,
        rank: 0,
        minimum_time_minutes: 20,
        constraints: Constraints {
            // Keeps every target of the example inside its part of the night.
            min_altitude_deg: (lowest - 5.0).floor().clamp(10.0, 30.0),
            ..Constraints::default()
        },
        exposure_order: ExposureOrder::default(),
        grading: GradingRules::default(),
        weights: None,
        targets: chosen
            .into_iter()
            .map(|object| SchedTarget {
                id: id(2, object),
                name: OBJECTS[object].0.to_owned(),
                coordinates: J2000 {
                    ra_deg: OBJECTS[object].1,
                    dec_deg: OBJECTS[object].2,
                },
                rotation_deg: None,
                catalog_object_id: None,
                enabled: true,
                goals: vec![ExposureGoal {
                    id: id(3, object),
                    filter: filter.cloned(),
                    exposure_s: f64::from(EXPOSURE_S),
                    gain: None,
                    offset: None,
                    binning: None,
                    wanted: frames.max(1),
                    enabled: true,
                    twilight: TwilightLimit {
                        level: twilight,
                        offset_minutes: 0,
                    },
                    moon: MoonAvoidance::default(),
                }],
            })
            .collect(),
        notes: None,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::{HashMap, HashSet};

    use ferrosky_core::coords::Site;
    use ferrosky_core::units::Angle;

    use super::{EXAMPLE_TARGETS, example_project};
    use crate::planner::PlannerSettings;
    use crate::preview::{PreviewBlock, PreviewInput, PreviewOptions, preview};
    use crate::sky::{NightContext, SiteModel};

    fn site(latitude: f64, longitude: f64) -> SiteModel {
        SiteModel {
            site: Site {
                latitude: Angle::from_deg(latitude),
                longitude: Angle::from_deg(longitude),
                elevation_m: 300.0,
            },
            horizon: Vec::new(),
            iers: None,
            flip_pause: None,
        }
    }

    /// The planner images all four targets one after the other and fills most of the night, on
    /// both hemispheres, near the equator and in short summer nights.
    #[test]
    fn the_example_fills_the_night_with_four_targets() {
        for (latitude, longitude) in [(48.1, 11.6), (-33.9, 18.4), (19.8, -155.5), (59.3, 18.1)] {
            let site = site(latitude, longitude);
            for noon in [
                "2027-01-15T12:00:00Z",
                "2027-04-15T12:00:00Z",
                "2027-07-15T12:00:00Z",
                "2027-10-15T12:00:00Z",
            ] {
                let night = NightContext::compute(&site, noon.parse().unwrap()).unwrap();
                let from = night.night.start;
                let settings = PlannerSettings::default();
                let filters = ["Ha".to_owned(), "Lum".to_owned()];
                let project = example_project(
                    &site,
                    &night,
                    from,
                    "Example",
                    &filters,
                    settings.exposure_throttle_percent,
                );
                let Some(project) = project else {
                    // The Stockholm summer night has no two dark hours.
                    assert!(
                        latitude > 55.0 && noon.contains("-07-"),
                        "{latitude} {noon}"
                    );
                    continue;
                };
                assert!(project.validate().is_empty(), "{:?}", project.validate());
                assert_eq!(project.targets.len(), EXAMPLE_TARGETS);
                assert_eq!(project.targets[0].goals[0].filter.as_deref(), Some("Lum"));
                let ([start, end], _) = super::dark_time(&night, from).unwrap();
                let projects = [project];
                let plan = preview(
                    &PreviewInput {
                        site: &site,
                        night: &night,
                        projects: &projects,
                        ledgers: &HashMap::new(),
                        filters: &filters,
                        settings: &settings,
                        previous: None,
                        pin_next: None,
                        skipped: &[],
                    },
                    &PreviewOptions {
                        start: from,
                        ..PreviewOptions::default()
                    },
                )
                .unwrap();
                let mut seen = HashSet::new();
                let mut visits = 0;
                let mut busy = 0;
                for block in &plan.blocks {
                    if let PreviewBlock::Visit {
                        target_id,
                        start,
                        end,
                        ..
                    } = block
                    {
                        seen.insert(*target_id);
                        visits += 1;
                        busy += end.duration_since(*start).as_secs();
                    }
                }
                let share = busy * 100 / end.duration_since(start).as_secs();
                assert_eq!(
                    seen.len(),
                    EXAMPLE_TARGETS,
                    "{latitude} {noon}: {:?}",
                    plan.blocks
                );
                assert!(visits <= 6, "{latitude} {noon}: {visits} visits");
                assert!(
                    share >= 80,
                    "{latitude} {noon}: {share} percent of the night"
                );
            }
        }
    }
}
