// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Planner bench: the virtual-time preview of a full night with 50 targets of 3 goals each and
//! Moon avoidance on, from the night context to the last decision.

use std::collections::HashMap;
use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use ferrosky_core::coords::Site;
use ferrosky_core::units::Angle;
use ferrosky_scheduler::ledger::Ledger;
use ferrosky_scheduler::planner::PlannerSettings;
use ferrosky_scheduler::preview::{PreviewInput, PreviewOptions, preview};
use ferrosky_scheduler::sky::{NightContext, SiteModel};
use ferrosky_scheduler::{
    Constraints, ExposureGoal, ExposureOrder, GradingRules, MoonAvoidance, Project, SchedTarget,
    TwilightLimit,
};
use ferrosky_sequencer::build::J2000;
use jiff::Timestamp;
use uuid::Uuid;

fn goal(n: u128, filter: &str, exposure_s: f64, separation_deg: f64) -> ExposureGoal {
    ExposureGoal {
        id: Uuid::from_u128(n),
        filter: Some(filter.into()),
        exposure_s,
        gain: Some(100),
        offset: Some(30),
        binning: Some(1),
        wanted: 40,
        enabled: true,
        twilight: TwilightLimit::default(),
        moon: MoonAvoidance {
            enabled: true,
            separation_deg,
            ..MoonAvoidance::default()
        },
    }
}

fn projects() -> Vec<Project> {
    (0..5u32)
        .map(|p| {
            let targets = (0..10u32)
                .map(|t| {
                    let i = p * 10 + t;
                    let n = u128::from(i) * 10;
                    SchedTarget {
                        id: Uuid::from_u128(1_000 + u128::from(i)),
                        name: format!("T{i}"),
                        coordinates: J2000 {
                            ra_deg: f64::from(i) * 7.2,
                            dec_deg: 20.0 + f64::from(i % 6) * 10.0,
                        },
                        rotation_deg: None,
                        catalog_object_id: None,
                        enabled: true,
                        goals: vec![
                            goal(n, "L", 300.0, 60.0),
                            goal(n + 1, "R", 300.0, 40.0),
                            goal(n + 2, "Ha", 600.0, 20.0),
                        ],
                    }
                })
                .collect();
            Project {
                id: Uuid::from_u128(u128::from(p) + 1),
                name: format!("P{p}"),
                enabled: true,
                rank: p,
                minimum_time_minutes: 30,
                constraints: Constraints {
                    use_horizon: false,
                    ..Constraints::default()
                },
                exposure_order: ExposureOrder::Cycle {
                    frames_per_switch: 3,
                },
                grading: GradingRules::default(),
                weights: None,
                targets,
                notes: None,
            }
        })
        .collect()
}

fn benches(c: &mut Criterion) {
    let site = SiteModel {
        site: Site {
            latitude: Angle::from_deg(48.137),
            longitude: Angle::from_deg(11.575),
            elevation_m: 520.0,
        },
        horizon: Vec::new(),
        iers: None,
        flip_pause: None,
    };
    let at: Timestamp = "2027-03-20T22:00:00Z"
        .parse()
        .unwrap_or(Timestamp::UNIX_EPOCH);
    let projects = projects();
    let ledgers: HashMap<Uuid, Ledger> = HashMap::new();
    let filters: Vec<String> = ["L", "R", "Ha"].map(String::from).to_vec();
    let settings = PlannerSettings::default();
    let simulate = || {
        let night = NightContext::compute(&site, at).expect("fixture night");
        let input = PreviewInput {
            site: &site,
            night: &night,
            projects: &projects,
            ledgers: &ledgers,
            filters: &filters,
            settings: &settings,
            previous: None,
            pin_next: None,
            skipped: &[],
        };
        let options = PreviewOptions {
            start: night.night.start,
            ..PreviewOptions::default()
        };
        preview(black_box(&input), &options).expect("fixture preview")
    };
    if let Some(path) = std::env::var_os("FERROSKY_PREVIEW_JSON") {
        let result = simulate();
        assert!(result.blocks.iter().any(|block| matches!(
            block,
            ferrosky_scheduler::preview::PreviewBlock::Visit { .. }
        )));
        let bytes = serde_json::to_vec(&result).expect("serialize preview");
        assert!(
            bytes == serde_json::to_vec(&simulate()).expect("repeat preview"),
            "non-deterministic fixture preview"
        );
        std::fs::write(path, bytes).expect("write fixture");
        return;
    }
    let mut g = c.benchmark_group("scheduler");
    g.sample_size(10);
    // One full-night preview including the night context and all window calculations; the
    // Raspberry Pi 5 figure is measured in T113.
    g.bench_function("planner_50_targets_full_night", |b| {
        b.iter(|| simulate().blocks.len());
    });
    g.finish();
}

criterion_group!(group, benches);
criterion_main!(group);
