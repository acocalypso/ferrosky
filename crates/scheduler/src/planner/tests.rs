// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Planner tests on the night of 2027-03-20 at Munich: astronomical darkness about 19:11 to
//! 03:30 UTC, a nearly full Moon (age 13 days) up all through the dark hours.

use std::collections::{HashMap, HashSet};
use std::mem::discriminant;

use ferrosky_core::coords::Site;
use ferrosky_core::units::Angle;
use ferrosky_sequencer::build::J2000;
use jiff::civil::date;

use super::*;
use crate::ledger::GoalProgress;
use crate::model::tests::goal;
use crate::model::{
    Constraints, ExposureGoal, ExposureOrder, GradingRules, MeridianMode, MoonAvoidance, MoonRelax,
    SchedTarget, Twilight, TwilightLimit,
};
use crate::sky::{FlipPause, NightContext, SiteModel, WindowCache};

pub(crate) const M81: (f64, f64) = (148.8882, 69.0653);
pub(crate) const M51: (f64, f64) = (202.4696, 47.1952);
pub(crate) const M101: (f64, f64) = (210.8023, 54.3489);
pub(crate) const M42: (f64, f64) = (83.8221, -5.3911);
pub(crate) const M57: (f64, f64) = (283.396, 33.029);
/// Sets before the end of astronomical darkness.
pub(crate) const SETTER: (f64, f64) = (120.0, 40.0);
/// Never rises at Munich.
pub(crate) const SOUTH: (f64, f64) = (0.0, -60.0);

pub(crate) fn id(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

/// `hh:mm` UTC in the night of 2027-03-20; hours before noon fall on the 21st.
pub(crate) fn at(clock: &str) -> Timestamp {
    let hour: u32 = clock[..2].parse().unwrap();
    let day = if hour < 12 { 21 } else { 20 };
    format!("2027-03-{day}T{clock}:00Z").parse().unwrap()
}

pub(crate) fn munich() -> SiteModel {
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

pub(crate) fn lum(n: u128, exposure_s: f64, wanted: u32) -> ExposureGoal {
    named_goal(n, "L", exposure_s, wanted)
}

pub(crate) fn named_goal(n: u128, filter: &str, exposure_s: f64, wanted: u32) -> ExposureGoal {
    let mut made = goal(filter, exposure_s, wanted);
    made.id = id(n);
    made
}

pub(crate) fn target(n: u128, (ra, dec): (f64, f64), goals: Vec<ExposureGoal>) -> SchedTarget {
    SchedTarget {
        id: id(n),
        name: format!("T{n}"),
        coordinates: J2000 {
            ra_deg: ra,
            dec_deg: dec,
        },
        rotation_deg: None,
        catalog_object_id: None,
        enabled: true,
        goals,
    }
}

pub(crate) fn project(n: u128, rank: u32, targets: Vec<SchedTarget>) -> Project {
    Project {
        id: id(n),
        name: format!("P{n}"),
        enabled: true,
        rank,
        minimum_time_minutes: 30,
        constraints: Constraints {
            use_horizon: false,
            ..Constraints::default()
        },
        exposure_order: ExposureOrder::Batch,
        grading: GradingRules::default(),
        weights: None,
        targets,
        notes: None,
    }
}

/// Weights with only the named rules set to 100.
pub(crate) fn only(rules: &[&str]) -> RuleWeights {
    let pick = |name: &str| if rules.contains(&name) { 100 } else { 0 };
    RuleWeights {
        priority: pick("priority"),
        percent_complete: pick("percent"),
        setting_soonest: pick("setting"),
        meridian_window: pick("meridian"),
        stickiness: pick("stickiness"),
        moon_tolerance: pick("moon"),
    }
}

/// Everything a snapshot borrows.
pub(crate) struct World {
    pub site: SiteModel,
    pub ctx: NightContext,
    pub projects: Vec<Project>,
    pub progress: HashMap<Uuid, Vec<TargetProgress>>,
    pub cadence: HashMap<Uuid, (Uuid, u32)>,
    pub filters: Vec<String>,
    pub settings: PlannerSettings,
    pub skipped: Vec<Uuid>,
}

impl World {
    pub fn new(projects: Vec<Project>) -> Self {
        Self::at_site(munich(), projects)
    }

    pub fn at_site(site: SiteModel, mut projects: Vec<Project>) -> Self {
        let ctx = NightContext::compute(&site, at("22:00")).unwrap();
        projects.sort_by_key(|p| p.rank);
        Self {
            site,
            ctx,
            projects,
            progress: HashMap::new(),
            cadence: HashMap::new(),
            filters: ["L", "R", "G", "B", "Ha"].map(String::from).to_vec(),
            settings: PlannerSettings::default(),
            skipped: Vec::new(),
        }
    }

    pub fn snapshot(&self, now: Timestamp) -> Snapshot<'_> {
        Snapshot {
            now,
            site: &self.site,
            night: &self.ctx,
            projects: &self.projects,
            progress: &self.progress,
            cadence: &self.cadence,
            filters: &self.filters,
            safe: true,
            previous: None,
            pin_next: None,
            skipped: &self.skipped,
            settings: &self.settings,
        }
    }

    pub fn decide(&self, now: Timestamp) -> Outcome {
        decide(&self.snapshot(now), &mut WindowCache::new()).unwrap()
    }

    /// Record goal progress; `complete` marks the goal done.
    pub fn set_progress(
        &mut self,
        project: u128,
        target: u128,
        goal: u128,
        acquired: u32,
        complete: bool,
        percent: f64,
    ) {
        let list = self.progress.entry(id(project)).or_default();
        if !list.iter().any(|p| p.target_id == id(target)) {
            list.push(TargetProgress {
                target_id: id(target),
                goals: Vec::new(),
                percent: 0.0,
            });
        }
        let Some(entry) = list.iter_mut().find(|p| p.target_id == id(target)) else {
            unreachable!()
        };
        entry.percent = percent;
        entry.goals.retain(|g| g.goal_id != id(goal));
        entry.goals.push(GoalProgress {
            goal_id: id(goal),
            wanted: 10,
            acquired,
            accepted: acquired,
            rejected: 0,
            pending: 0,
            complete,
        });
    }
}

pub(crate) fn chosen(outcome: &Outcome) -> Option<(Uuid, Uuid)> {
    match &outcome.decision {
        Decision::Exposure {
            target_id, goal_id, ..
        } => Some((*target_id, *goal_id)),
        _ => None,
    }
}

fn chosen_target(outcome: &Outcome) -> Uuid {
    chosen(outcome).expect("an exposure decision").0
}

fn visit_of(outcome: &Outcome) -> Visit {
    match &outcome.decision {
        Decision::Exposure { visit, .. } => visit.clone(),
        other => panic!("expected an exposure, got {other:?}"),
    }
}

fn row(outcome: &Outcome, target: u128, goal: Option<u128>) -> Option<Rejection> {
    outcome
        .rejections
        .iter()
        .find(|r| r.target_id == Some(id(target)) && r.goal_id == goal.map(id))
        .map(|r| r.reason)
}

fn two_projects() -> World {
    World::new(vec![
        project(1, 0, vec![target(10, M81, vec![lum(100, 120.0, 50)])]),
        project(2, 1, vec![target(20, M51, vec![lum(200, 120.0, 50)])]),
    ])
}

#[test]
fn same_snapshot_same_outcome_bytes() {
    let world = two_projects();
    let a = serde_json::to_vec(&world.decide(at("22:00"))).unwrap();
    let b = serde_json::to_vec(&world.decide(at("22:00"))).unwrap();
    assert_eq!(a, b);
    let mut cache = WindowCache::new();
    let snapshot = world.snapshot(at("22:00"));
    let first = decide(&snapshot, &mut cache).unwrap();
    let cached = decide(&snapshot, &mut cache).unwrap();
    assert_eq!(
        serde_json::to_vec(&first).unwrap(),
        serde_json::to_vec(&cached).unwrap()
    );
}

#[test]
fn tie_break_order_is_documented() {
    // 1. Higher total.
    let mut world = World::new(vec![project(
        1,
        0,
        vec![
            target(10, M81, vec![lum(100, 120.0, 50)]),
            target(11, M81, vec![lum(110, 120.0, 50)]),
        ],
    )]);
    world.settings.weights = only(&["percent"]);
    world.set_progress(1, 11, 110, 5, false, 10.0);
    assert_eq!(chosen_target(&world.decide(at("22:00"))), id(11));

    // 2. Lower project rank, whatever the order of the slice.
    let mut world = two_projects();
    world.settings.weights = only(&[]);
    world.projects.reverse();
    let outcome = world.decide(at("22:00"));
    assert!(outcome.scores.iter().all(|s| s.total == 0.0));
    assert_eq!(chosen_target(&outcome), id(10));

    // 3. Higher percent complete with equal totals.
    let mut world = World::new(vec![project(
        1,
        0,
        vec![
            target(10, M81, vec![lum(100, 120.0, 50)]),
            target(11, M81, vec![lum(110, 120.0, 50)]),
        ],
    )]);
    world.settings.weights = only(&[]);
    world.set_progress(1, 11, 110, 5, false, 10.0);
    assert_eq!(chosen_target(&world.decide(at("22:00"))), id(11));

    // 4. Earlier end of tonight's window.
    let mut world = World::new(vec![project(
        1,
        0,
        vec![
            target(10, M81, vec![lum(100, 120.0, 50)]),
            target(11, SETTER, vec![lum(110, 120.0, 50)]),
        ],
    )]);
    world.settings.weights = only(&[]);
    let mut cache = WindowCache::new();
    let ends: Vec<_> = world.projects[0]
        .targets
        .iter()
        .map(|t| {
            let w = cache
                .get_or_compute(&world.ctx, &world.site, &world.projects[0], t)
                .unwrap();
            w.usable.end_of_containing(at("22:00")).unwrap()
        })
        .collect();
    assert!(ends[1] < ends[0], "the setter's window ends first");
    assert_eq!(chosen_target(&world.decide(at("22:00"))), id(11));

    // 5. Lower target UUID.
    let mut world = World::new(vec![project(
        1,
        0,
        vec![
            target(12, M81, vec![lum(120, 120.0, 50)]),
            target(11, M81, vec![lum(110, 120.0, 50)]),
        ],
    )]);
    world.settings.weights = only(&[]);
    let outcome = world.decide(at("22:00"));
    assert_eq!(chosen_target(&outcome), id(11));
    assert_eq!(outcome.scores[0].target_id, id(11));
    assert_eq!(outcome.scores[1].tie_rank, 1);
    assert_eq!(row(&outcome, 12, None), Some(Rejection::Outscored));
}

#[test]
fn higher_rank_wins_when_both_ready() {
    let mut world = two_projects();
    world.settings.weights = only(&["priority"]);
    let outcome = world.decide(at("22:00"));
    assert_eq!(chosen_target(&outcome), id(10));
    assert_eq!(outcome.scores[0].priority, 1.0);
    assert_eq!(outcome.scores[1].priority, 0.0);
}

#[test]
fn setting_target_scores_higher() {
    let mut world = World::new(vec![
        project(1, 0, vec![target(10, M81, vec![lum(100, 120.0, 50)])]),
        project(2, 1, vec![target(20, SETTER, vec![lum(200, 120.0, 50)])]),
    ]);
    world.settings.weights = only(&["setting"]);
    let outcome = world.decide(at("22:00"));
    assert_eq!(chosen_target(&outcome), id(20));
    assert!(outcome.scores[0].setting_soonest > outcome.scores[1].setting_soonest);
}

fn identical_pair() -> World {
    World::new(vec![project(
        1,
        0,
        vec![
            target(2, M81, vec![lum(20, 120.0, 500)]),
            target(1, M81, vec![lum(10, 120.0, 500)]),
        ],
    )])
}

#[test]
fn stickiness_keeps_the_previous_target_after_the_span() {
    let world = identical_pair();
    assert_eq!(
        chosen_target(&world.decide(at("22:00"))),
        id(1),
        "UUID tie-break"
    );
    let previous = Visit {
        project_id: id(1),
        target_id: id(2),
        started_at: at("21:00"),
        min_span_end: at("21:30"),
        allowed_end: at("03:30"),
        bonus: false,
    };
    let mut snapshot = world.snapshot(at("22:00"));
    snapshot.previous = Some(&previous);
    let outcome = decide(&snapshot, &mut WindowCache::new()).unwrap();
    assert!(!outcome.continued);
    assert_eq!(chosen_target(&outcome), id(2));
    let Decision::Exposure {
        new_visit, visit, ..
    } = &outcome.decision
    else {
        unreachable!()
    };
    assert!(!new_visit);
    assert_eq!(visit.started_at, at("21:00"));
}

#[test]
fn minimum_span_short_circuits_scoring() {
    let mut world = two_projects();
    world.settings.weights = only(&["priority"]);
    let previous = Visit {
        project_id: id(2),
        target_id: id(20),
        started_at: at("21:50"),
        min_span_end: at("22:20"),
        allowed_end: at("03:30"),
        bonus: false,
    };
    let mut snapshot = world.snapshot(at("22:00"));
    snapshot.previous = Some(&previous);
    let outcome = decide(&snapshot, &mut WindowCache::new()).unwrap();
    assert!(outcome.continued);
    assert_eq!(outcome.scores, Vec::new());
    assert_eq!(chosen_target(&outcome), id(20));
    assert_eq!(visit_of(&outcome), previous);
}

#[test]
fn bonus_time_runs_to_end_of_visibility() {
    let mut world = two_projects();
    world.settings.weights = only(&["priority"]);
    world.skipped = vec![id(10)];
    let outcome = world.decide(at("02:45"));
    let visit = visit_of(&outcome);
    assert_eq!(visit.target_id, id(20));
    assert!(visit.bonus, "15 minutes left after the span");
    assert_eq!(visit.min_span_end, at("03:15"));
    assert!(visit.allowed_end > at("03:29") && visit.allowed_end < at("03:31"));
    world.skipped.clear();
    let mut snapshot = world.snapshot(at("03:20"));
    snapshot.previous = Some(&visit);
    let kept = decide(&snapshot, &mut WindowCache::new()).unwrap();
    assert!(kept.continued);
    assert_eq!(chosen_target(&kept), id(20));
    let plain = Visit {
        bonus: false,
        ..visit
    };
    snapshot.previous = Some(&plain);
    let rescored = decide(&snapshot, &mut WindowCache::new()).unwrap();
    assert!(
        !rescored.continued,
        "after the span without bonus the pipeline runs"
    );
    // The higher-ranked target cannot start with ten minutes left; the running one goes on.
    assert_eq!(row(&rescored, 10, None), Some(Rejection::NotVisible));
    assert_eq!(chosen_target(&rescored), id(20));
    assert!(visit_of(&rescored).bonus);
}

#[test]
fn short_window_target_is_not_started() {
    let world = World::new(vec![project(
        1,
        0,
        vec![target(10, M81, vec![lum(100, 60.0, 100)])],
    )]);
    let outcome = world.decide(at("03:10"));
    assert_eq!(outcome.decision, Decision::Done);
    assert_eq!(row(&outcome, 10, None), Some(Rejection::NotVisible));
}

#[test]
fn short_window_starts_when_remaining_work_fits() {
    // Two wanted frames with the 125 % throttle are three minutes of work.
    let world = World::new(vec![project(
        1,
        0,
        vec![target(10, M81, vec![lum(100, 60.0, 2)])],
    )]);
    let outcome = world.decide(at("03:10"));
    assert_eq!(chosen_target(&outcome), id(10));
}

#[test]
fn continue_check_ends_on_moon_or_window() {
    let world = World::new(vec![project(
        1,
        0,
        vec![target(10, M81, vec![lum(100, 120.0, 500)])],
    )]);
    let late = Visit {
        project_id: id(1),
        target_id: id(10),
        started_at: at("03:10"),
        min_span_end: at("03:40"),
        allowed_end: at("03:40"),
        bonus: false,
    };
    let mut snapshot = world.snapshot(at("03:31"));
    snapshot.previous = Some(&late);
    let outcome = decide(&snapshot, &mut WindowCache::new()).unwrap();
    assert!(!outcome.continued);
    assert_eq!(outcome.decision, Decision::Done);

    // Moon must stay below 40 degrees: the window closes when it climbs past it.
    let mut moon_goal = lum(100, 120.0, 500);
    moon_goal.moon = MoonAvoidance {
        enabled: true,
        must_be_down: true,
        relax: Some(MoonRelax {
            scale: 1.0,
            min_alt_deg: -15.0,
            max_alt_deg: 40.0,
        }),
        ..MoonAvoidance::default()
    };
    let world = World::new(vec![project(1, 0, vec![target(10, M81, vec![moon_goal])])]);
    let windows = WindowCache::new()
        .get_or_compute(
            &world.ctx,
            &world.site,
            &world.projects[0],
            &world.projects[0].targets[0],
        )
        .unwrap();
    let [start, end] = windows.per_goal[0].1.intervals()[0];
    assert!(
        end < at("03:00"),
        "the Moon passes 30 degrees during darkness"
    );
    let closed_at = end.checked_add(SignedDuration::from_secs(60)).unwrap();
    let visit = Visit {
        project_id: id(1),
        target_id: id(10),
        started_at: start,
        min_span_end: end.checked_add(SignedDuration::from_mins(30)).unwrap(),
        allowed_end: at("03:30"),
        bonus: false,
    };
    let mut snapshot = world.snapshot(closed_at);
    snapshot.previous = Some(&visit);
    let outcome = decide(&snapshot, &mut WindowCache::new()).unwrap();
    assert!(!outcome.continued);
    assert!(chosen(&outcome).is_none());
    assert!(matches!(
        row(&outcome, 10, Some(100)),
        Some(Rejection::VisibleLater { .. } | Rejection::MoonMustBeDown)
    ));
}

#[test]
fn unsafe_returns_wait_unsafe() {
    let world = two_projects();
    let mut snapshot = world.snapshot(at("22:00"));
    snapshot.safe = false;
    let outcome = decide(&snapshot, &mut WindowCache::new()).unwrap();
    assert_eq!(
        outcome.decision,
        Decision::Wait {
            until: at("22:30"),
            reason: WaitReason::Unsafe,
            next_target: None
        }
    );
    assert_eq!(row(&outcome, 10, None), Some(Rejection::Unsafe));
    assert_eq!(row(&outcome, 20, None), Some(Rejection::Unsafe));
}

#[test]
fn wait_until_next_possible_time() {
    let world = World::new(vec![project(
        1,
        0,
        vec![target(10, M81, vec![lum(100, 120.0, 50)])],
    )]);
    let dark = world.ctx.twilight_for(Twilight::Astronomical).intervals()[0][0];
    let outcome = world.decide(at("18:00"));
    assert_eq!(
        outcome.decision,
        Decision::Wait {
            until: dark,
            reason: WaitReason::Twilight,
            next_target: Some(id(10))
        }
    );
    assert_eq!(
        row(&outcome, 10, None),
        Some(Rejection::VisibleLater { at: dark })
    );

    // M57 rises later; M81 is not wanted: nothing visible until then.
    let world = World::new(vec![project(
        1,
        0,
        vec![target(10, M57, vec![lum(100, 120.0, 50)])],
    )]);
    let outcome = world.decide(at("22:00"));
    let Decision::Wait { until, reason, .. } = outcome.decision else {
        panic!("expected a wait");
    };
    assert_eq!(reason, WaitReason::NothingVisible);
    assert!(until > at("00:30") && until < at("01:30"));
}

#[test]
fn done_after_last_window() {
    let world = two_projects();
    let outcome = world.decide(at("04:00"));
    assert_eq!(outcome.decision, Decision::Done);
    assert_eq!(row(&outcome, 10, None), Some(Rejection::Twilight));
}

#[test]
fn pin_next_runs_first() {
    let mut world = two_projects();
    world.settings.weights = only(&["priority"]);
    let mut snapshot = world.snapshot(at("22:00"));
    snapshot.pin_next = Some(id(20));
    let outcome = decide(&snapshot, &mut WindowCache::new()).unwrap();
    assert_eq!(chosen_target(&outcome), id(20));
    assert_eq!(
        outcome.scores[0].target_id,
        id(10),
        "the score table is unchanged"
    );
    assert_eq!(row(&outcome, 10, None), Some(Rejection::Outscored));
}

#[test]
fn skipped_target_is_rejected_skipped() {
    let mut world = two_projects();
    world.skipped = vec![id(10)];
    let outcome = world.decide(at("22:00"));
    assert_eq!(row(&outcome, 10, None), Some(Rejection::Skipped));
    assert_eq!(chosen_target(&outcome), id(20));
}

#[test]
fn unknown_filter_is_rejected_no_filter() {
    let world = World::new(vec![project(
        1,
        0,
        vec![target(
            10,
            M81,
            vec![named_goal(100, "OIII", 120.0, 50), lum(101, 120.0, 50)],
        )],
    )]);
    let outcome = world.decide(at("22:00"));
    assert_eq!(row(&outcome, 10, Some(100)), Some(Rejection::NoFilter));
    assert_eq!(chosen(&outcome), Some((id(10), id(101))));
    let world = World::new(vec![project(
        1,
        0,
        vec![target(10, M81, vec![named_goal(100, "OIII", 120.0, 50)])],
    )]);
    let outcome = world.decide(at("22:00"));
    assert_eq!(row(&outcome, 10, None), Some(Rejection::NoFilter));
    assert_eq!(outcome.decision, Decision::Done);
}

#[test]
fn moon_tolerant_goal_first_while_moon_up() {
    let mut broadband = lum(100, 120.0, 50);
    broadband.moon = MoonAvoidance {
        enabled: true,
        separation_deg: 20.0,
        ..MoonAvoidance::default()
    };
    let narrowband = named_goal(101, "Ha", 300.0, 50);
    let mut world = World::new(vec![project(
        1,
        0,
        vec![target(10, M81, vec![broadband, narrowband])],
    )]);
    assert!(world.ctx.moon_up.contains(at("22:00")));
    assert_eq!(
        chosen(&world.decide(at("22:00"))),
        Some((id(10), id(100))),
        "batch order"
    );
    world.projects[0].exposure_order = ExposureOrder::MoonTolerantFirst;
    assert_eq!(chosen(&world.decide(at("22:00"))), Some((id(10), id(101))));
}

#[test]
fn cycle_order_uses_the_persisted_pointer() {
    let mut world = World::new(vec![project(
        1,
        0,
        vec![target(
            10,
            M81,
            vec![
                named_goal(100, "R", 120.0, 50),
                named_goal(101, "G", 120.0, 50),
                named_goal(102, "B", 120.0, 50),
            ],
        )],
    )]);
    world.projects[0].exposure_order = ExposureOrder::Cycle {
        frames_per_switch: 2,
    };
    let goal_at = |world: &World| chosen(&world.decide(at("22:00"))).unwrap().1;
    assert_eq!(goal_at(&world), id(100), "no pointer: first goal");
    world.cadence.insert(id(10), (id(101), 1));
    assert_eq!(goal_at(&world), id(101));
    world.cadence.insert(id(10), (id(101), 2));
    assert_eq!(goal_at(&world), id(102));
    world.cadence.insert(id(10), (id(102), 2));
    assert_eq!(goal_at(&world), id(100), "wraps around");
    world.set_progress(1, 10, 100, 13, true, 30.0);
    assert_eq!(goal_at(&world), id(101), "a complete goal is skipped");
}

#[test]
fn batch_order_finishes_goals_in_order() {
    let mut world = World::new(vec![project(
        1,
        0,
        vec![target(
            10,
            M81,
            vec![
                named_goal(100, "R", 120.0, 50),
                named_goal(101, "G", 120.0, 50),
            ],
        )],
    )]);
    world.cadence.insert(id(10), (id(101), 7));
    assert_eq!(chosen(&world.decide(at("22:00"))).unwrap().1, id(100));
    world.set_progress(1, 10, 100, 63, true, 50.0);
    let outcome = world.decide(at("22:00"));
    assert_eq!(chosen(&outcome).unwrap().1, id(101));
    assert_eq!(row(&outcome, 10, Some(100)), Some(Rejection::Complete));
}

#[test]
fn rejections_propagate_to_target_and_project() {
    let mut disabled = target(11, M81, vec![lum(110, 120.0, 50)]);
    disabled.enabled = false;
    let mut world = World::new(vec![project(
        1,
        0,
        vec![
            target(10, M81, vec![lum(100, 120.0, 50), lum(101, 120.0, 50)]),
            disabled,
        ],
    )]);
    world.set_progress(1, 10, 100, 63, true, 100.0);
    world.set_progress(1, 10, 101, 63, true, 100.0);
    let outcome = world.decide(at("22:00"));
    assert_eq!(row(&outcome, 10, Some(100)), Some(Rejection::Complete));
    assert_eq!(row(&outcome, 10, None), Some(Rejection::Complete));
    assert_eq!(row(&outcome, 11, None), Some(Rejection::Disabled));
    let project_row = outcome
        .rejections
        .iter()
        .find(|r| r.target_id.is_none())
        .unwrap();
    assert_eq!(
        project_row.reason,
        Rejection::Complete,
        "highest stage of its targets"
    );
    assert_eq!(outcome.decision, Decision::Done);
}

#[test]
#[allow(clippy::too_many_lines, reason = "one fixture per reason")]
fn every_rejection_reason_is_reachable() {
    let mut moon_goal = lum(90, 120.0, 50);
    moon_goal.moon = MoonAvoidance {
        enabled: true,
        separation_deg: 180.0,
        width_days: 14.0,
        ..MoonAvoidance::default()
    };
    let mut down_goal = lum(91, 120.0, 50);
    down_goal.moon = MoonAvoidance {
        enabled: true,
        must_be_down: true,
        ..MoonAvoidance::default()
    };
    let mut off = target(3, M81, vec![lum(30, 120.0, 50)]);
    off.enabled = false;
    let main = project(
        1,
        0,
        vec![
            target(1, M81, vec![lum(10, 120.0, 50)]),
            target(2, M51, vec![lum(20, 120.0, 50)]),
            off,
            target(4, M101, vec![lum(40, 120.0, 50)]),
            target(5, M81, vec![lum(50, 120.0, 50)]),
            target(6, M81, vec![named_goal(60, "OIII", 120.0, 50)]),
            target(7, M42, vec![lum(70, 120.0, 50)]),
            target(8, M57, vec![lum(80, 120.0, 50)]),
            target(9, M81, vec![moon_goal]),
            target(12, M81, vec![down_goal]),
            target(13, SOUTH, vec![lum(130, 120.0, 50)]),
        ],
    );
    let mut dated = project(2, 1, vec![target(21, M81, vec![lum(210, 120.0, 50)])]);
    dated.constraints.start_date = Some(date(2027, 4, 1));
    let mut disabled = project(3, 2, vec![target(31, M81, vec![lum(310, 120.0, 50)])]);
    disabled.enabled = false;
    let mut capped = project(
        4,
        3,
        vec![target(41, (37.95, 89.26), vec![lum(410, 120.0, 50)])],
    );
    capped.constraints.max_altitude_deg = Some(40.0);
    let mut meridian = project(5, 4, vec![target(51, M51, vec![lum(510, 120.0, 50)])]);
    meridian.constraints.max_altitude_deg = Some(80.0);
    meridian.constraints.meridian = MeridianMode::Avoid { window_minutes: 1 };
    let mut hour = project(6, 5, vec![target(61, M51, vec![lum(610, 120.0, 50)])]);
    hour.constraints.min_altitude_deg = 50.0;
    hour.constraints.hour_angle_h = Some([6.0, 7.0]);
    let mut world = World::new(vec![main, dated, disabled, capped, meridian, hour]);
    world.skipped = vec![id(4)];
    world.set_progress(1, 5, 50, 63, true, 100.0);

    let mut seen: Vec<Rejection> = Vec::new();
    let outcome = world.decide(at("22:00"));
    seen.extend(outcome.rejections.iter().map(|r| r.reason));
    let mut snapshot = world.snapshot(at("22:00"));
    snapshot.safe = false;
    let unsafe_outcome = decide(&snapshot, &mut WindowCache::new()).unwrap();
    seen.extend(unsafe_outcome.rejections.iter().map(|r| r.reason));
    let mut site = munich();
    site.flip_pause = Some(FlipPause {
        before_minutes: 720.0,
        after_minutes: 720.0,
    });
    let paused = World::at_site(
        site,
        vec![project(
            7,
            0,
            vec![target(71, M81, vec![lum(710, 120.0, 50)])],
        )],
    );
    seen.extend(
        paused
            .decide(at("22:00"))
            .rejections
            .iter()
            .map(|r| r.reason),
    );

    let all = [
        Rejection::Disabled,
        Rejection::Complete,
        Rejection::DateRange,
        Rejection::NotVisible,
        Rejection::VisibleLater { at: at("22:00") },
        Rejection::Twilight,
        Rejection::Moon,
        Rejection::MoonMustBeDown,
        Rejection::MaxAltitude,
        Rejection::MeridianWindow,
        Rejection::FlipPause,
        Rejection::HourAngle,
        Rejection::NoFilter,
        Rejection::Unsafe,
        Rejection::Skipped,
        Rejection::Outscored,
    ];
    let seen: HashSet<_> = seen.iter().map(discriminant).collect();
    for reason in all {
        assert!(
            seen.contains(&discriminant(&reason)),
            "{reason:?} not reached"
        );
    }
}

#[test]
fn zero_weight_rule_is_not_evaluated() {
    let mut world = World::new(vec![project(
        1,
        0,
        vec![target(10, SETTER, vec![lum(100, 120.0, 50)])],
    )]);
    world.settings.weights = only(&["priority", "setting"]);
    let rated = world.decide(at("22:00"));
    assert!(rated.scores[0].setting_soonest > 0.0);
    world.settings.weights.setting_soonest = 0;
    let unrated = world.decide(at("22:00"));
    assert_eq!(unrated.scores[0].setting_soonest, 0.0);
    assert_eq!(unrated.scores[0].total, 1.0, "only priority counts");
    world.projects[0].weights = Some(only(&[]));
    assert_eq!(
        world.decide(at("22:00")).scores[0].total,
        0.0,
        "per-project override"
    );
}

#[test]
fn twilight_any_goal_runs_before_darkness() {
    let mut any = lum(100, 120.0, 50);
    any.twilight = TwilightLimit {
        level: Twilight::Any,
        offset_minutes: 0,
    };
    let world = World::new(vec![project(1, 0, vec![target(10, M81, vec![any])])]);
    assert_eq!(chosen_target(&world.decide(at("18:30"))), id(10));
}

#[test]
fn wait_reason_includes_twilight_offset() {
    let mut goal = lum(100, 120., 50);
    goal.twilight.offset_minutes = 15;
    let world = World::new(vec![project(1, 0, vec![target(10, M81, vec![goal])])]);
    let dark = world.ctx.twilight_for(Twilight::Astronomical).intervals()[0][0];
    assert_eq!(
        world
            .decide(dark + jiff::SignedDuration::from_secs(60))
            .decision,
        Decision::Wait {
            until: dark + jiff::SignedDuration::from_secs(900),
            reason: WaitReason::Twilight,
            next_target: Some(id(10))
        }
    );
}
