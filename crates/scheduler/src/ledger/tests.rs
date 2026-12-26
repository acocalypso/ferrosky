// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use jiff::Timestamp;
use uuid::Uuid;

use super::*;
use crate::model::tests::{goal, sample_project};

pub(crate) fn entry(project: &Project, grade: Grade) -> FrameEntry {
    let target = &project.targets[0];
    let goal = &target.goals[0];
    FrameEntry {
        image_id: Uuid::new_v4(),
        target_id: target.id,
        goal_id: goal.id,
        captured_at: Timestamp::now(),
        filter: goal.filter.clone(),
        exposure_s: goal.exposure_s,
        gain: goal.gain,
        offset: goal.offset,
        binning: 1,
        metrics: FrameMetrics::default(),
        grade,
        manual: false,
        file_name: None,
    }
}

#[test]
fn duplicate_image_id_is_not_booked() {
    let project = sample_project("a");
    let mut ledger = Ledger::new();
    let frame = entry(&project, Grade::Accepted);
    assert!(ledger.book(frame.clone()));
    assert!(!ledger.book(frame));
    assert_eq!(ledger.frames().len(), 1);
}

#[test]
fn grade_changes_a_frame_and_reports_unknown_ids() {
    let project = sample_project("a");
    let mut ledger = Ledger::new();
    let frame = entry(&project, Grade::Pending);
    let id = frame.image_id;
    ledger.book(frame);
    assert_eq!(ledger.pending(project.targets[0].goals[0].id), vec![id]);
    let graded = ledger
        .grade(
            id,
            Grade::Rejected {
                reasons: vec![GradeReason::Manual],
            },
            true,
        )
        .unwrap();
    assert!(graded.manual);
    assert_eq!(
        ledger.pending(project.targets[0].goals[0].id),
        Vec::<Uuid>::new()
    );
    assert!(
        ledger
            .grade(Uuid::new_v4(), Grade::Accepted, false)
            .is_none()
    );
}

#[test]
fn progress_is_integration_time_based() {
    let mut project = sample_project("a");
    // 10 frames of 10 s and 10 frames of 600 s wanted.
    project.targets[0].goals = vec![goal("L", 10.0, 10), goal("Ha", 600.0, 10)];
    project.grading.enabled = true;
    let target = project.targets[0].id;
    let short = project.targets[0].goals[0].id;
    let mut ledger = Ledger::new();
    for _ in 0..10 {
        let mut frame = entry(&project, Grade::Accepted);
        frame.target_id = target;
        frame.goal_id = short;
        ledger.book(frame);
    }
    let progress = ledger.progress(&project, 125);
    let expected = 100.0 * 100.0 / (100.0 + 6000.0);
    assert!((progress[0].percent - expected).abs() < 1e-9);
    assert!(progress[0].goals[0].complete);
    assert!(!progress[0].goals[1].complete);
}

#[test]
fn throttle_applies_only_without_grading() {
    let mut project = sample_project("a");
    project.targets[0].goals[0].wanted = 8;
    let mut ledger = Ledger::new();
    for _ in 0..9 {
        ledger.book(entry(&project, Grade::Accepted));
    }
    // ceil(8 * 125 / 100) = 10 frames needed without grading.
    assert!(!ledger.progress(&project, 125)[0].goals[0].complete);
    ledger.book(entry(&project, Grade::Accepted));
    assert!(ledger.progress(&project, 125)[0].goals[0].complete);
    // With grading on, 8 accepted frames complete the goal.
    project.grading.enabled = true;
    assert!(ledger.progress(&project, 125)[0].goals[0].complete);
    // Percent is capped at 100 even with an over-shoot.
    assert!((ledger.progress(&project, 125)[0].percent - 100.0).abs() < 1e-9);
}

#[test]
fn rejected_frames_do_not_complete_a_graded_goal() {
    let mut project = sample_project("a");
    project.grading.enabled = true;
    project.targets[0].goals[0].wanted = 3;
    let mut ledger = Ledger::new();
    ledger.book(entry(&project, Grade::Accepted));
    ledger.book(entry(&project, Grade::Accepted));
    ledger.book(entry(
        &project,
        Grade::Rejected {
            reasons: vec![GradeReason::Hfr],
        },
    ));
    let goal = ledger.progress(&project, 125)[0].goals[0];
    assert_eq!((goal.acquired, goal.accepted, goal.rejected), (3, 2, 1));
    assert!(!goal.complete);
}

#[test]
fn delayed_grading_counts_pending_provisionally() {
    let mut project = sample_project("a");
    project.grading.enabled = true;
    project.grading.delay_percent = 50;
    project.targets[0].goals[0].wanted = 2;
    let mut ledger = Ledger::new();
    ledger.book(entry(&project, Grade::Pending));
    ledger.book(entry(&project, Grade::Pending));
    assert!(ledger.progress(&project, 125)[0].goals[0].complete);
    project.grading.delay_percent = 0;
    assert!(!ledger.progress(&project, 125)[0].goals[0].complete);
}

#[test]
fn population_matches_settings_and_takes_the_latest_accepted() {
    let project = sample_project("a");
    let mut ledger = Ledger::new();
    for i in 0..5 {
        let mut frame = entry(&project, Grade::Accepted);
        frame.metrics.hfr_px = Some(f64::from(i));
        ledger.book(frame);
    }
    let mut other_filter = entry(&project, Grade::Accepted);
    other_filter.filter = Some("R".into());
    ledger.book(other_filter);
    ledger.book(entry(
        &project,
        Grade::Rejected {
            reasons: vec![GradeReason::Hfr],
        },
    ));
    let like = entry(&project, Grade::Pending);
    let population = ledger.population(&like, 3);
    let hfr: Vec<_> = population.iter().map(|m| m.hfr_px.unwrap()).collect();
    assert_eq!(hfr, vec![2.0, 3.0, 4.0]);
}

#[test]
fn removed_goal_ids_are_ignored_in_progress() {
    let mut project = sample_project("a");
    let mut ledger = Ledger::new();
    let mut stray = entry(&project, Grade::Accepted);
    stray.goal_id = Uuid::new_v4();
    ledger.book(stray);
    let progress = ledger.progress(&project, 125);
    assert_eq!(progress[0].goals[0].acquired, 0);
    project.targets[0].goals.push(goal("R", 60.0, 2));
    assert_eq!(ledger.progress(&project, 125)[0].goals.len(), 2);
}

#[test]
fn compacted_lines_rebuild_the_same_state() {
    let project = sample_project("a");
    let mut ledger = Ledger::new();
    let first = entry(&project, Grade::Pending);
    let id = first.image_id;
    ledger.book(first);
    ledger.grade(id, Grade::Accepted, false);
    ledger.apply(LedgerLine::Cadence {
        target_id: project.targets[0].id,
        goal_id: project.targets[0].goals[0].id,
        position: 2,
    });
    let mut replayed = Ledger::new();
    for line in ledger.compacted_lines() {
        replayed.apply(line);
    }
    assert_eq!(replayed.frames(), ledger.frames());
    assert_eq!(
        replayed.cadence(project.targets[0].id),
        ledger.cadence(project.targets[0].id)
    );
    assert_eq!(replayed.line_count(), ledger.live_line_count());
}
