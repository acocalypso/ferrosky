// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Engine and preview tests on the night of 2027-03-20 at Munich.

use std::collections::HashMap;

use jiff::SignedDuration;

use super::*;
use crate::ledger::Ledger;
use crate::planner::tests::{
    M42, M51, M81, M101, SOUTH, World, at, chosen, id, lum, named_goal, only, project, target,
};
use crate::planner::{Overheads, WaitReason};
use crate::preview::{PlanEvent, Preview, PreviewBlock, PreviewInput, PreviewOptions, preview};

fn run(world: &World, options: &PreviewOptions) -> Preview {
    let ledgers: HashMap<Uuid, Ledger> = HashMap::new();
    let input = PreviewInput {
        site: &world.site,
        night: &world.ctx,
        projects: &world.projects,
        ledgers: &ledgers,
        filters: &world.filters,
        settings: &world.settings,
        previous: None,
        pin_next: None,
        skipped: &world.skipped,
    };
    preview(&input, options).unwrap()
}

fn from(start: &str) -> PreviewOptions {
    PreviewOptions {
        start: at(start),
        ..PreviewOptions::default()
    }
}

fn no_overheads(world: &mut World) {
    world.settings.overheads = Overheads {
        target_change_s: 0.0,
        filter_change_s: 0.0,
        autofocus_s: 0.0,
        flip_s: 0.0,
        dither_s: 0.0,
    };
}

fn visits(preview: &Preview) -> Vec<(Uuid, Timestamp, Timestamp, u32)> {
    preview
        .blocks
        .iter()
        .filter_map(|block| match block {
            PreviewBlock::Visit {
                target_id,
                start,
                end,
                frames,
                ..
            } => Some((
                *target_id,
                *start,
                *end,
                frames.iter().map(|(_, n)| n).sum(),
            )),
            PreviewBlock::Wait { .. } => None,
        })
        .collect()
}

fn frames_of(preview: &Preview, goal: Uuid) -> u32 {
    preview
        .blocks
        .iter()
        .map(|block| match block {
            PreviewBlock::Visit { frames, .. } => frames
                .iter()
                .filter(|(g, _)| *g == goal)
                .map(|(_, n)| n)
                .sum(),
            PreviewBlock::Wait { .. } => 0,
        })
        .sum()
}

fn acquired(preview: &Preview, project: Uuid, goal: Uuid) -> u32 {
    preview.progress[&project]
        .iter()
        .flat_map(|t| &t.goals)
        .find(|g| g.goal_id == goal)
        .map_or(0, |g| g.acquired)
}

#[test]
fn preview_serializes_project_progress_in_id_order() {
    let world = World::new(vec![
        project(2, 0, vec![target(20, M51, vec![lum(200, 300.0, 3)])]),
        project(1, 1, vec![target(10, M81, vec![lum(100, 300.0, 3)])]),
    ]);
    let options = from("18:00");
    let result = run(&world, &options);
    assert_eq!(result.progress.len(), 2);
    assert!(result.progress.keys().is_sorted());
    assert_eq!(
        serde_json::to_string(&result).unwrap(),
        serde_json::to_string(&run(&world, &options)).unwrap()
    );
}

#[test]
fn three_projects_one_unsafe_period_resume() {
    let world = World::new(vec![
        project(1, 0, vec![target(10, M81, vec![lum(100, 300.0, 30)])]),
        project(
            2,
            1,
            vec![target(20, M51, vec![named_goal(200, "R", 300.0, 30)])],
        ),
        project(
            3,
            2,
            vec![target(30, M101, vec![named_goal(300, "G", 300.0, 30)])],
        ),
    ]);
    let (bad, good) = (at("23:00"), at("00:00"));
    let options = PreviewOptions {
        unsafe_periods: vec![[bad, good]],
        ..from("18:00")
    };
    let result = run(&world, &options);
    for (_, start, end, _) in visits(&result) {
        assert!(
            end <= bad || start >= good,
            "no frame inside the unsafe period"
        );
    }
    let resumed = result
        .blocks
        .iter()
        .position(|block| matches!(block, PreviewBlock::Wait { start, end, reason: WaitReason::Unsafe } if *start == bad && *end == good))
        .expect("one wait for the unsafe period");
    assert!(
        matches!(result.blocks[resumed + 1], PreviewBlock::Visit { start, .. } if start == good),
        "the next decision re-plans at the end of the period"
    );
    for (project, goal) in [(1, 100), (2, 200), (3, 300)] {
        let booked = frames_of(&result, id(goal));
        assert!(booked > 0);
        assert_eq!(acquired(&result, id(project), id(goal)), booked);
    }
}

#[test]
fn rejected_frames_get_more_time() {
    let mut world = World::new(vec![project(
        1,
        0,
        vec![target(10, M81, vec![lum(100, 300.0, 12)])],
    )]);
    world.settings.exposure_throttle_percent = 100;
    let plain = run(&world, &from("20:00"));
    assert_eq!(frames_of(&plain, id(100)), 12);
    let options = PreviewOptions {
        reject: vec![(id(10), 4)],
        ..from("20:00")
    };
    let rejected = run(&world, &options);
    let total = frames_of(&rejected, id(100));
    let goal = &rejected.progress[&id(1)][0].goals[0];
    assert_eq!(goal.rejected, 3);
    assert_eq!(total, 12 + goal.rejected);
    assert!(goal.complete);
}

#[test]
fn target_finishing_early_starts_the_next() {
    let mut world = World::new(vec![
        project(1, 0, vec![target(10, M81, vec![lum(100, 60.0, 2)])]),
        project(2, 1, vec![target(20, M51, vec![lum(200, 60.0, 50)])]),
    ]);
    world.settings.exposure_throttle_percent = 100;
    world.settings.weights = only(&["priority"]);
    no_overheads(&mut world);
    let result = run(&world, &from("20:00"));
    let visits = visits(&result);
    assert_eq!(visits[0].0, id(10));
    assert_eq!(visits[0].3, 2);
    assert_eq!(visits[1].0, id(20));
    assert_eq!(
        visits[1].1, visits[0].2,
        "starts right after, inside the first minimum span"
    );
}

#[test]
fn preview_counts_overheads() {
    let mut world = World::new(vec![project(
        1,
        0,
        vec![target(10, M81, vec![lum(100, 300.0, 5)])],
    )]);
    world.settings.exposure_throttle_percent = 100;
    no_overheads(&mut world);
    let bare = visits(&run(&world, &from("20:00")));
    assert_eq!(
        bare[0].2.duration_since(bare[0].1),
        SignedDuration::from_secs(1500)
    );

    world.settings.overheads = Overheads::default();
    world.settings.dither_every = Some(2);
    world.settings.autofocus_after_minutes = Some(10);
    let result = run(&world, &from("20:00"));
    let PreviewBlock::Visit {
        start, end, events, ..
    } = &result.blocks[0]
    else {
        panic!("a visit first");
    };
    let count = |pick: fn(&PlanEvent) -> bool| events.iter().filter(|e| pick(e)).count();
    let target_changes = count(|e| matches!(e, PlanEvent::TargetChange(_)));
    let filter_changes = count(|e| matches!(e, PlanEvent::FilterChange(_)));
    let refocus = count(|e| matches!(e, PlanEvent::Refocus(_)));
    assert_eq!((target_changes, filter_changes), (1, 1));
    assert!(refocus >= 1);
    let costs = Overheads::default();
    let expected = 1500.0
        + costs.target_change_s
        + costs.filter_change_s
        + refocus as f64 * costs.autofocus_s
        + 2.0 * costs.dither_s;
    assert!((end.duration_since(*start).as_secs_f64() - expected).abs() < 1e-6);

    // A visit across M81's transit (21:19) flips once.
    let flips = run(&world, &from("21:00"));
    let PreviewBlock::Visit { events, .. } = &flips.blocks[0] else {
        panic!("a visit first");
    };
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, PlanEvent::MeridianFlip(_)))
            .count(),
        1
    );
}

#[test]
fn preview_first_equals_next_on_same_snapshot() {
    let world = World::new(vec![
        project(1, 0, vec![target(10, M81, vec![lum(100, 300.0, 30)])]),
        project(2, 1, vec![target(20, M51, vec![lum(200, 300.0, 30)])]),
    ]);
    for start in ["18:00", "22:00"] {
        let next = Engine::new().next(&world.snapshot(at(start))).unwrap();
        assert_eq!(run(&world, &from(start)).first, next);
    }
}

#[test]
fn invalidate_ends_the_visit() {
    let world = World::new(vec![project(
        1,
        0,
        vec![target(10, M81, vec![lum(100, 300.0, 30)])],
    )]);
    let mut engine = Engine::new();
    assert!(!engine.visit_valid());
    let first = engine.next(&world.snapshot(at("22:00"))).unwrap();
    assert!(chosen(&first).is_some());
    assert!(engine.visit_valid());
    assert!(engine.next(&world.snapshot(at("22:05"))).unwrap().continued);
    engine.invalidate(VisitEnd::Invalidated);
    assert!(!engine.visit_valid());
    assert_eq!(engine.ended(), Some(VisitEnd::Invalidated));
    let after = engine.next(&world.snapshot(at("22:10"))).unwrap();
    assert!(!after.continued, "the full pipeline runs");
    assert!(engine.visit_valid());
    engine.end_visit(VisitEnd::Stopped);
    assert!(!engine.visit_valid());
    assert!(engine.visit().is_none());
}

#[test]
fn attribution_matches_goal_filter_and_exposure() {
    let world = World::new(vec![project(
        1,
        0,
        vec![target(10, M81, vec![lum(100, 300.0, 30)])],
    )]);
    let mut engine = Engine::new();
    engine.next(&world.snapshot(at("22:00"))).unwrap();
    let saved = at("22:05");
    assert_eq!(
        engine.attribute(saved, Some("l"), 302.0),
        Some((id(1), id(10), id(100)))
    );
    assert_eq!(engine.attribute(saved, Some("R"), 300.0), None);
    assert_eq!(engine.attribute(saved, None, 300.0), None);
    assert_eq!(engine.attribute(saved, Some("L"), 310.0), None);
    assert_eq!(
        engine.attribute(at("21:59"), Some("L"), 300.0),
        None,
        "before the visit"
    );
}

#[test]
fn attribution_ignores_frames_without_a_visit() {
    let world = World::new(vec![project(
        1,
        0,
        vec![target(10, M81, vec![lum(100, 300.0, 30)])],
    )]);
    let mut engine = Engine::new();
    assert_eq!(engine.attribute(at("22:05"), Some("L"), 300.0), None);
    let waiting = engine.next(&world.snapshot(at("18:00"))).unwrap();
    assert!(matches!(waiting.decision, Decision::Wait { .. }));
    assert_eq!(engine.attribute(at("18:05"), Some("L"), 300.0), None);
    engine.next(&world.snapshot(at("22:00"))).unwrap();
    engine.end_visit(VisitEnd::Stopped);
    assert_eq!(engine.attribute(at("22:05"), Some("L"), 300.0), None);
}

#[test]
fn no_thrashing_between_equal_targets() {
    let world = World::new(vec![project(
        1,
        0,
        vec![
            target(1, M81, vec![lum(10, 120.0, 1000)]),
            target(2, M81, vec![lum(20, 120.0, 1000)]),
        ],
    )]);
    let result = run(&world, &from("20:00"));
    let visits = visits(&result);
    assert_ne!(visits.len(), 0);
    let span = SignedDuration::from_mins(30);
    for (_, start, end, _) in &visits[..visits.len() - 1] {
        assert!(
            end.duration_since(*start) >= span,
            "a switch only after the minimum span"
        );
    }
    assert!(visits.len() <= 3, "{} visits", visits.len());
}

#[test]
fn estimates_nights_to_completion() {
    let mut world = World::new(vec![
        project(1, 0, vec![target(10, M81, vec![lum(100, 60.0, 3)])]),
        project(2, 1, vec![target(20, M51, vec![lum(200, 300.0, 500)])]),
        project(
            3,
            2,
            vec![
                target(30, SOUTH, vec![lum(300, 300.0, 10)]),
                target(31, M42, vec![lum(310, 300.0, 10)]),
            ],
        ),
    ]);
    world.settings.exposure_throttle_percent = 100;
    let result = run(&world, &from("18:00"));
    let estimate = |project: u128| {
        result
            .estimates
            .iter()
            .find(|e| e.project_id == id(project))
            .unwrap()
            .clone()
    };
    let small = estimate(1);
    assert_eq!((small.nights, small.remaining_s), (Some(1), 0.0));
    let large = estimate(2);
    assert!(large.tonight_s > 0.0);
    let expected = 1.0 + (large.remaining_s / large.tonight_s).ceil();
    assert_eq!(large.nights.map(f64::from), Some(expected));
    assert!(expected > 2.0);
    assert_eq!(estimate(3).nights, None, "never visible");
}

#[test]
fn peek_records_nothing() {
    let world = World::new(vec![project(
        1,
        0,
        vec![target(10, M81, vec![lum(100, 300.0, 30)])],
    )]);
    let mut engine = Engine::new();
    let peeked = engine.peek(&world.snapshot(at("22:00"))).unwrap();
    assert!(matches!(peeked.decision, Decision::Exposure { .. }));
    assert!(engine.visit().is_none() && engine.last().is_none());
    assert_eq!(engine.attribute(at("22:05"), Some("L"), 300.0), None);
    let taken = engine.next(&world.snapshot(at("22:00"))).unwrap();
    assert_eq!(taken.decision, peeked.decision);
    assert!(engine.visit().is_some());
}

#[test]
fn a_frame_saved_after_the_next_decision_is_still_attributed() {
    let world = World::new(vec![project(
        1,
        0,
        vec![target(10, M81, vec![lum(100, 300.0, 30)])],
    )]);
    let mut engine = Engine::new();
    engine.next(&world.snapshot(at("22:00"))).unwrap();
    engine.next(&world.snapshot(at("22:05"))).unwrap();
    assert_eq!(
        engine.attribute(at("22:00"), Some("L"), 300.0),
        Some((id(1), id(10), id(100)))
    );
}
