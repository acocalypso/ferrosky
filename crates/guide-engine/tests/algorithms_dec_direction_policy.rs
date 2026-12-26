// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Algorithms/DecDirectionPolicyTests.cs

//! PINS direction selection, drift hysteresis and safety valve cases.

use ferrosky_guide_engine::{
    algorithms::{
        dec_direction_policy::{
            DecDirectionNote, DecDirectionNoteKind as Note, DecDirectionPolicy as Policy,
            DecDirectionState,
        },
        dec_drift_estimator::DriftEstimate,
    },
    core::{
        clock::Time,
        directions::{
            DecGuideDirection::{Both, North, South},
            GuideDirection,
        },
    },
    simulation::dotnet_random::DotnetRandom,
};
use jiff::SignedDuration;

const HOLD_FRAMES: usize = 30;

fn estimate(per_min: f64, sigma_per_min: f64, noise_px: f64) -> DriftEstimate {
    DriftEstimate {
        px_per_sec: per_min / 60.0,
        sigma_px_per_sec: sigma_per_min / 60.0,
        span_sec: 300.0,
        samples: 150,
        noise_px,
    }
}

fn drift(per_min: f64) -> DriftEstimate {
    estimate(per_min, 0.05, 0.1)
}

struct Case {
    policy: Policy,
    now: Time,
}

impl Default for Case {
    fn default() -> Self {
        Self {
            policy: Policy::default(),
            now: "2026-09-26T22:00:00Z".parse().unwrap(),
        }
    }
}

impl Case {
    fn advance(&mut self) {
        self.now = self.now.checked_add(SignedDuration::from_secs(2)).unwrap();
    }

    fn offset(
        &mut self,
        count: usize,
        estimate: Option<DriftEstimate>,
        offset: f64,
        settling: bool,
    ) {
        for _ in 0..count {
            self.policy
                .update(self.now, estimate, offset, settling, 1.5);
            self.advance();
        }
    }

    fn frames(&mut self, count: usize, estimate: Option<DriftEstimate>) {
        self.offset(count, estimate, 0.0, false);
    }

    fn pick(&mut self, per_min: f64) {
        self.frames(HOLD_FRAMES + 1, Some(drift(per_min)));
    }

    fn notes(&mut self, kind: Note) -> Vec<DecDirectionNote> {
        self.policy
            .take_notes()
            .into_iter()
            .filter(|note| note.kind == kind)
            .collect()
    }
}

#[test]
fn both_directions_until_a_drift_holds_for_a_minute() {
    let mut case = Case::default();
    case.frames(30, None);
    assert_eq!(case.policy.allowed(), None);
    for (rate, sigma) in [(0.15, 0.02), (0.3, 0.15), (0.3, 0.11)] {
        case.frames(60, Some(estimate(rate, sigma, 0.1)));
        assert_eq!(case.policy.direction(), Both);
    }
    case.frames(HOLD_FRAMES, Some(estimate(0.6, 0.2, 0.1)));
    assert_eq!(case.policy.direction(), Both);
    case.frames(1, Some(estimate(0.6, 0.2, 0.1)));
    assert_eq!(case.policy.direction(), South);
}

#[test]
fn the_minute_starts_over_when_the_drift_stops_holding() {
    let mut case = Case::default();
    case.frames(20, Some(drift(0.6)));
    case.frames(1, Some(drift(0.1)));
    case.frames(HOLD_FRAMES, Some(drift(0.6)));
    assert_eq!(case.policy.direction(), Both);
    case.frames(20, Some(drift(-0.6)));
    assert_eq!(case.policy.direction(), Both);
    case.frames(11, Some(drift(-0.6)));
    assert_eq!(case.policy.direction(), North);
    case.policy.reset(false);
    case.frames(HOLD_FRAMES + 1, Some(estimate(0.6, 0.2, 0.0)));
    assert_eq!(case.policy.direction(), South);
}

#[test]
fn picks_the_direction_that_counters_the_drift() {
    for (rate, picked, allowed, direction) in [
        (0.6, South, GuideDirection::South, "towards North"),
        (-0.6, North, GuideDirection::North, "towards South"),
    ] {
        let mut case = Case::default();
        case.pick(rate);
        assert_eq!(case.policy.direction(), picked);
        assert_eq!(case.policy.allowed(), Some(allowed));
        assert_eq!(case.policy.state(None).switches, 1);
        let notes = case.notes(Note::Switch);
        assert_eq!(notes.len(), 1);
        assert!(
            notes[0]
                .message
                .contains(&format!("guiding {picked:?} only"))
        );
        assert!(notes[0].message.contains("0.90″/min"));
        assert!(notes[0].message.contains(direction));
    }
}

#[test]
fn keeps_the_direction_while_the_drift_is_in_its_favour() {
    let mut case = Case::default();
    case.pick(0.6);
    case.frames(300, Some(estimate(0.12, 0.1, 0.1)));
    assert_eq!(case.policy.direction(), South);
    assert_eq!(case.policy.state(None).switches, 1);
}

#[test]
fn goes_back_to_both_directions_two_minutes_after_the_drift_faded() {
    let mut case = Case::default();
    case.pick(0.6);
    case.frames(60, Some(drift(0.04)));
    assert_eq!(case.policy.direction(), South);
    assert!(!case.policy.faded());
    case.frames(1, Some(drift(0.04)));
    assert_eq!(case.policy.direction(), Both);
    assert_eq!(case.policy.allowed(), None);
    assert!(case.policy.faded());
    assert!(
        case.notes(Note::Switch)
            .last()
            .unwrap()
            .message
            .starts_with("both directions (the drift has not favoured South for 2 min)",)
    );
    case.pick(0.6);
    assert_eq!(case.policy.direction(), South);
}

#[test]
fn a_drift_too_weak_for_one_direction_goes_back_to_both() {
    let mut case = Case::default();
    case.pick(0.6);
    case.frames(61, Some(estimate(0.05, 0.02, 0.1)));
    assert_eq!(case.policy.direction(), Both);
}

#[test]
fn switches_straight_to_the_opposite_direction_when_that_drift_holds() {
    let mut case = Case::default();
    case.pick(0.6);
    case.frames(30, Some(drift(0.0)));
    case.frames(30, Some(drift(-0.6)));
    assert_eq!(case.policy.direction(), South);
    case.frames(1, Some(drift(-0.6)));
    assert_eq!(case.policy.direction(), North);
    assert_eq!(case.policy.state(None).switches, 2);
    assert!(
        case.notes(Note::Switch)
            .last()
            .unwrap()
            .message
            .starts_with("the drift reversed, guiding North only")
    );
}

#[test]
fn a_drift_that_comes_and_goes_changes_the_direction_at_most_every_two_minutes() {
    let mut case = Case::default();
    let start = case.now;
    let end = start.checked_add(SignedDuration::from_hours(1)).unwrap();
    let mut rng = DotnetRandom::new(5);
    let mut changes = Vec::new();
    for rate in [0.6, -0.6, 0.0].into_iter().cycle() {
        if case.now >= end {
            break;
        }
        for _ in 0..rng.next_range(60, 91) {
            let before = case.policy.direction();
            case.frames(1, Some(estimate(rate, 0.1, 0.1)));
            let after = case.policy.direction();
            if before != after {
                changes.push((case.now, before, after));
            }
        }
    }
    assert!(changes.len() > 10);
    let mut previous = start;
    for &(time, from, _) in &changes {
        let minimum = if from == Both {
            Policy::HOLD_FOR_SECONDS
        } else {
            Policy::SWITCH_AFTER_SECONDS
        };
        assert!(time.duration_since(previous).as_secs_f64() >= minimum);
        previous = time;
    }
    assert!(
        changes
            .iter()
            .any(|&(_, from, to)| from == South && to == North)
    );
    assert!(
        changes
            .iter()
            .any(|&(_, from, to)| from != Both && to == Both)
    );
}

#[test]
fn observing_in_another_mode_keeps_how_long_the_drift_has_held() {
    let mut case = Case::default();
    for _ in 0..=HOLD_FRAMES {
        case.policy.observe(case.now, Some(drift(0.6)));
        case.advance();
    }
    assert_eq!(case.policy.direction(), Both);
    assert_eq!(case.policy.take_notes(), []);
    case.policy.reset(true);
    case.frames(1, Some(drift(0.6)));
    assert_eq!(case.policy.direction(), South);
    case.policy.reset(false);
    case.frames(1, Some(drift(0.6)));
    assert_eq!(case.policy.direction(), Both);
}

#[test]
fn safety_valve_opens_after_ten_frames_far_on_the_uncorrectable_side_and_closes_when_back() {
    let mut case = Case::default();
    case.pick(0.6);
    case.offset(50, Some(drift(0.6)), 0.1, false);
    assert!((case.policy.valve_limit_px() - Policy::VALVE_MIN_PX).abs() < f64::EPSILON);
    case.offset(9, Some(drift(0.6)), -1.6, false);
    assert!(!case.policy.state(None).valve_open);
    case.offset(1, Some(drift(0.6)), 0.2, false);
    case.offset(9, Some(drift(0.6)), -1.6, false);
    assert!(!case.policy.state(None).valve_open);
    case.offset(1, Some(drift(0.6)), -1.6, false);
    assert!(case.policy.state(None).valve_open);
    assert_eq!(case.policy.allowed(), None);
    assert_eq!(case.policy.direction(), South);
    assert_eq!(case.policy.state(None).valve_openings, 1);
    let notes = case.notes(Note::ValveOpened);
    assert_eq!(notes.len(), 1);
    assert!(notes[0].message.contains("North side"));
    case.offset(5, Some(drift(0.6)), -0.4, false);
    assert!(case.policy.state(None).valve_open);
    case.offset(1, Some(drift(0.6)), 0.05, false);
    assert!(!case.policy.state(None).valve_open);
    assert_eq!(case.policy.allowed(), Some(GuideDirection::South));
    assert_eq!(case.notes(Note::ValveClosed).len(), 1);
}

#[test]
fn the_valve_limit_follows_the_rms_of_the_correctable_side_only() {
    let mut case = Case::default();
    case.offset(HOLD_FRAMES + 1, Some(drift(-0.6)), -0.8, false);
    assert_eq!(case.policy.direction(), North);
    case.offset(100, Some(drift(-0.6)), -0.8, false);
    assert!((case.policy.valve_limit_px() - 2.4).abs() < 0.05);
    for i in 0..200 {
        case.offset(1, Some(drift(-0.6)), 0.02 * f64::from(i), false);
    }
    assert!((case.policy.valve_limit_px() - 2.4).abs() < 0.05);
    assert_eq!(case.policy.state(None).valve_openings, 1);
}

#[test]
fn the_valve_waits_while_settling() {
    let mut case = Case::default();
    case.pick(0.6);
    case.offset(30, Some(drift(0.6)), -3.0, true);
    assert!(!case.policy.state(None).valve_open);
    case.offset(10, Some(drift(0.6)), -3.0, false);
    assert!(case.policy.state(None).valve_open);
}

#[test]
fn reset_starts_over_with_both_directions() {
    let mut case = Case::default();
    case.pick(0.6);
    case.offset(20, Some(drift(0.6)), -3.0, false);
    case.policy.reset(false);
    assert_eq!(case.policy.state(None), DecDirectionState::default());
    assert!(!case.policy.faded());
    assert!(case.policy.recent_rms_px().abs() < f64::EPSILON);
}

#[test]
fn a_summary_every_hundred_frames() {
    let mut case = Case::default();
    case.frames(200, Some(drift(0.6)));
    let summaries = case.notes(Note::Summary);
    assert_eq!(summaries.len(), 2);
    for part in ["South only", "1 switch,", "valve closed"] {
        assert!(summaries[0].message.contains(part));
    }
}
