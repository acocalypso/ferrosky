// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use ferrosky_sequencer::build::J2000;
use serde_json::json;
use uuid::Uuid;

use super::*;

/// A valid one-target, one-goal project for tests.
pub(crate) fn sample_project(name: &str) -> Project {
    Project {
        id: Uuid::new_v4(),
        name: name.to_owned(),
        enabled: true,
        rank: 0,
        minimum_time_minutes: 30,
        constraints: Constraints::default(),
        exposure_order: ExposureOrder::default(),
        grading: GradingRules::default(),
        weights: None,
        targets: vec![SchedTarget {
            id: Uuid::new_v4(),
            name: "M 31".into(),
            coordinates: J2000 {
                ra_deg: 10.68,
                dec_deg: 41.27,
            },
            rotation_deg: None,
            catalog_object_id: None,
            enabled: true,
            goals: vec![goal("L", 120.0, 10)],
        }],
        notes: None,
    }
}

/// A valid goal.
pub(crate) fn goal(filter: &str, exposure_s: f64, wanted: u32) -> ExposureGoal {
    ExposureGoal {
        id: Uuid::new_v4(),
        filter: Some(filter.into()),
        exposure_s,
        gain: Some(100),
        offset: Some(30),
        binning: Some(1),
        wanted,
        enabled: true,
        twilight: TwilightLimit::default(),
        moon: MoonAvoidance::default(),
    }
}

fn pointers(project: &Project) -> Vec<String> {
    project.validate().into_iter().map(|v| v.pointer).collect()
}

#[test]
fn sample_is_valid() {
    assert_eq!(sample_project("a").validate(), vec![]);
}

#[test]
fn camel_case_round_trip() {
    let mut project = sample_project("Andromeda");
    project.constraints.meridian = MeridianMode::Avoid { window_minutes: 20 };
    project.exposure_order = ExposureOrder::Cycle {
        frames_per_switch: 3,
    };
    project.weights = Some(RuleWeights::default());
    project.targets[0].goals[0].moon.relax = Some(MoonRelax {
        scale: 2.0,
        min_alt_deg: -5.0,
        max_alt_deg: 20.0,
    });
    project.constraints.start_date = Some(jiff::civil::date(2026, 12, 1));
    let value = serde_json::to_value(&project).unwrap();
    assert_eq!(value["minimumTimeMinutes"], 30);
    assert_eq!(
        value["constraints"]["meridian"]["avoid"]["windowMinutes"],
        20
    );
    assert_eq!(value["exposureOrder"]["cycle"]["framesPerSwitch"], 3);
    assert_eq!(value["constraints"]["startDate"], "2026-12-01");
    assert_eq!(
        value["targets"][0]["goals"][0]["twilight"]["level"],
        "astronomical"
    );
    let back: Project = serde_json::from_value(value).unwrap();
    assert_eq!(back, project);
}

#[test]
fn unit_enum_variants_are_strings() {
    assert_eq!(
        serde_json::to_value(MeridianMode::Flip).unwrap(),
        json!("flip")
    );
    assert_eq!(
        serde_json::to_value(ExposureOrder::MoonTolerantFirst).unwrap(),
        json!("moonTolerantFirst")
    );
}

#[test]
fn unknown_fields_are_rejected() {
    let mut value = serde_json::to_value(sample_project("a")).unwrap();
    value["surprise"] = json!(1);
    assert!(serde_json::from_value::<Project>(value).is_err());
    let mut value = serde_json::to_value(sample_project("a")).unwrap();
    value["targets"][0]["goals"][0]["moon"]["extra"] = json!(true);
    assert!(serde_json::from_value::<Project>(value).is_err());
}

#[test]
fn defaults_apply_to_a_minimal_document() {
    let project: Project = serde_json::from_value(json!({
        "name": "Min",
        "targets": [{
            "name": "T",
            "coordinates": {"raDeg": 1.0, "decDeg": 2.0},
            "goals": [{"exposureS": 60.0, "wanted": 5}]
        }]
    }))
    .unwrap();
    assert!(project.enabled);
    assert_eq!(project.minimum_time_minutes, 30);
    assert_eq!(project.constraints.min_altitude_deg, 30.0);
    assert!(project.constraints.use_horizon);
    assert_eq!(project.constraints.meridian, MeridianMode::Flip);
    assert_eq!(project.exposure_order, ExposureOrder::Batch);
    assert!(!project.grading.enabled);
    assert_eq!(project.grading.sigma_k, 3.0);
    assert_eq!(project.grading.min_samples, 5);
    assert_eq!(project.grading.population_size, 30);
    assert!(project.grading.metrics.star_count && project.grading.metrics.hfr);
    assert!(!project.grading.metrics.fwhm && !project.grading.metrics.eccentricity);
    assert!(project.grading.accept_improvement);
    let goal = &project.targets[0].goals[0];
    assert_eq!(goal.twilight.level, Twilight::Astronomical);
    assert!(!goal.moon.enabled);
    assert_eq!(goal.moon.separation_deg, 60.0);
    assert_eq!(goal.moon.width_days, 7.0);
    assert_eq!(project.validate(), vec![]);
}

#[test]
#[allow(clippy::too_many_lines, reason = "a flat table of cases")]
fn every_range_limit_yields_its_pointer() {
    type Mutation = fn(&mut Project);
    let cases: Vec<(&str, Mutation)> = vec![
        ("/name", |p| {
            p.name = String::new();
        }),
        ("/name", |p| {
            p.name = "x".repeat(201);
        }),
        ("/minimumTimeMinutes", |p| {
            p.minimum_time_minutes = 0;
        }),
        ("/minimumTimeMinutes", |p| {
            p.minimum_time_minutes = 601;
        }),
        ("/notes", |p| {
            p.notes = Some("x".repeat(20_001));
        }),
        ("/constraints/minAltitudeDeg", |p| {
            p.constraints.min_altitude_deg = 90.0;
        }),
        ("/constraints/maxAltitudeDeg", |p| {
            p.constraints.max_altitude_deg = Some(30.0);
        }),
        ("/constraints/maxAltitudeDeg", |p| {
            p.constraints.max_altitude_deg = Some(91.0);
        }),
        ("/constraints/horizonOffsetDeg", |p| {
            p.constraints.horizon_offset_deg = 31.0;
        }),
        ("/constraints/hourAngleH/0", |p| {
            p.constraints.hour_angle_h = Some([-13.0, 1.0]);
        }),
        ("/constraints/hourAngleH", |p| {
            p.constraints.hour_angle_h = Some([2.0, 1.0]);
        }),
        ("/constraints/meridian/avoid/windowMinutes", |p| {
            p.constraints.meridian = MeridianMode::Avoid { window_minutes: 0 };
        }),
        ("/constraints/endDate", |p| {
            p.constraints.start_date = Some(jiff::civil::date(2026, 2, 1));
            p.constraints.end_date = Some(jiff::civil::date(2026, 1, 1));
        }),
        ("/exposureOrder/cycle/framesPerSwitch", |p| {
            p.exposure_order = ExposureOrder::Cycle {
                frames_per_switch: 101,
            };
        }),
        ("/grading/sigmaK", |p| {
            p.grading.sigma_k = 0.5;
        }),
        ("/grading/minSamples", |p| {
            p.grading.min_samples = 2;
        }),
        ("/grading/populationSize", |p| {
            p.grading.min_samples = 10;
            p.grading.population_size = 9;
        }),
        ("/grading/populationSize", |p| {
            p.grading.population_size = 501;
        }),
        ("/grading/delayPercent", |p| {
            p.grading.delay_percent = 101;
        }),
        ("/grading/maxGuideRmsArcsec", |p| {
            p.grading.max_guide_rms_arcsec = Some(0.0);
        }),
        ("/weights/stickiness", |p| {
            p.weights = Some(RuleWeights {
                stickiness: 101,
                ..RuleWeights::default()
            });
        }),
        ("/targets", |p| p.targets.clear()),
        ("/targets", |p| {
            let t = p.targets[0].clone();
            p.targets = (0..65)
                .map(|_| SchedTarget {
                    id: Uuid::new_v4(),
                    goals: vec![goal("L", 1.0, 1)],
                    ..t.clone()
                })
                .collect();
        }),
        ("/targets/0/name", |p| {
            p.targets[0].name = " ".into();
        }),
        ("/targets/0/coordinates/raDeg", |p| {
            p.targets[0].coordinates.ra_deg = 360.0;
        }),
        ("/targets/0/coordinates/decDeg", |p| {
            p.targets[0].coordinates.dec_deg = 91.0;
        }),
        ("/targets/0/rotationDeg", |p| {
            p.targets[0].rotation_deg = Some(360.0);
        }),
        ("/targets/0/goals", |p| p.targets[0].goals.clear()),
        ("/targets/0/goals/0/exposureS", |p| {
            p.targets[0].goals[0].exposure_s = 0.0;
        }),
        ("/targets/0/goals/0/exposureS", |p| {
            p.targets[0].goals[0].exposure_s = 3601.0;
        }),
        ("/targets/0/goals/0/exposureS", |p| {
            p.targets[0].goals[0].exposure_s = f64::NAN;
        }),
        ("/targets/0/goals/0/binning", |p| {
            p.targets[0].goals[0].binning = Some(9);
        }),
        ("/targets/0/goals/0/wanted", |p| {
            p.targets[0].goals[0].wanted = 0;
        }),
        ("/targets/0/goals/0/wanted", |p| {
            p.targets[0].goals[0].wanted = 10_001;
        }),
        ("/targets/0/goals/0/twilight/offsetMinutes", |p| {
            p.targets[0].goals[0].twilight.offset_minutes = 121;
        }),
        ("/targets/0/goals/0/moon/separationDeg", |p| {
            p.targets[0].goals[0].moon.separation_deg = 181.0;
        }),
        ("/targets/0/goals/0/moon/widthDays", |p| {
            p.targets[0].goals[0].moon.width_days = 0.4;
        }),
        ("/targets/0/goals/0/moon/relax/scale", |p| {
            p.targets[0].goals[0].moon.relax = Some(MoonRelax {
                scale: 11.0,
                min_alt_deg: 0.0,
                max_alt_deg: 10.0,
            });
        }),
        ("/targets/0/goals/0/moon/relax/minAltDeg", |p| {
            p.targets[0].goals[0].moon.relax = Some(MoonRelax {
                scale: 1.0,
                min_alt_deg: 10.0,
                max_alt_deg: 10.0,
            });
        }),
        ("/targets/0/goals/0/moon/relax/maxAltDeg", |p| {
            p.targets[0].goals[0].moon.relax = Some(MoonRelax {
                scale: 1.0,
                min_alt_deg: 0.0,
                max_alt_deg: 91.0,
            });
        }),
    ];
    for (expected, mutate) in cases {
        let mut project = sample_project("a");
        mutate(&mut project);
        assert!(
            pointers(&project).iter().any(|p| p == expected),
            "{expected} not reported, got {:?}",
            pointers(&project)
        );
    }
}

#[test]
fn duplicate_ids_are_rejected() {
    let mut project = sample_project("a");
    let mut second = project.targets[0].clone();
    second.goals = vec![project.targets[0].goals[0].clone()];
    project.targets.push(second);
    let found = pointers(&project);
    assert!(found.contains(&"/targets/1/id".to_owned()));
    assert!(found.contains(&"/targets/1/goals/0/id".to_owned()));
}

#[test]
fn moon_tolerance_scores() {
    let mut g = goal("Ha", 300.0, 10);
    assert_eq!(g.moon_tolerance(), 0.0);
    g.moon.enabled = true;
    g.moon.separation_deg = 90.0;
    g.moon.width_days = 14.0;
    assert!((g.moon_tolerance() - 0.5).abs() < 1e-12);
    g.moon.must_be_down = true;
    assert_eq!(g.moon_tolerance(), 1.0);
    g.moon.enabled = false;
    assert_eq!(g.moon_tolerance(), 0.0);
}
