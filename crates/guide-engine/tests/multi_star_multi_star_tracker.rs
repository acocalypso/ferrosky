// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/MultiStar/MultiStarTrackerTests.cs

//! Port of `MultiStar/MultiStarTrackerTests.cs`.

mod support;

use std::collections::{HashMap, HashSet};

use ferrosky_guide_engine::Time;
use ferrosky_guide_engine::core::{GuideFrame, GuidePoint, IntRect};
use ferrosky_guide_engine::multi_star::distance_checker::DistanceAverager;
use ferrosky_guide_engine::multi_star::multi_star_tracker::MultiStarTracker;
use ferrosky_guide_engine::multi_star::{
    BoundingBoxState, MultiStarFrameResult, MultiStarOptions, SecondaryRefreshResult,
    StarSelectionError, TrackedStarStatus, TrackerOutcome, TrackerState,
};
use ferrosky_guide_engine::stars::{GuideStar, StarFindResult, StarFinderOptions};
use jiff::SignedDuration;
use support::sim_test_helpers::assert_approx;
use support::star_field_renderer::StarFieldRenderer;

fn t0() -> Time {
    "2026-01-01T00:00:00Z".parse().unwrap()
}

fn t(frame: i64) -> Time {
    t0() + SignedDuration::from_secs(2 * frame)
}

type Extra = HashMap<usize, (f64, f64)>;

/// Star field that can be shifted as a whole, with per-star extra offsets and omissions.
struct Scene {
    stars: Vec<(f64, f64, f64)>,
    noise_free: bool,
    static_blob: Option<(i32, i32)>,
}

impl Scene {
    fn new() -> Self {
        Self {
            stars: vec![
                (200.3, 150.6, 90000.0), // primary (brightest)
                (80.2, 70.9, 50000.0),
                (320.7, 60.3, 45000.0),
                (90.6, 230.2, 40000.0),
                (310.1, 240.8, 35000.0),
                (150.4, 260.5, 30000.0),
                (260.9, 110.2, 28000.0),
            ],
            noise_free: false,
            static_blob: None,
        }
    }

    fn render(&self, dx: f64, dy: f64, seed: i32) -> GuideFrame {
        self.render_with(dx, dy, seed, None, None, None)
    }

    fn render_omit(&self, dx: f64, dy: f64, seed: i32, omit: &[usize]) -> GuideFrame {
        let omit: HashSet<usize> = omit.iter().copied().collect();
        self.render_with(dx, dy, seed, None, Some(&omit), None)
    }

    fn render_scaled(&self, dx: f64, dy: f64, seed: i32, idx: usize, scale: f64) -> GuideFrame {
        let m = HashMap::from([(idx, scale)]);
        self.render_with(dx, dy, seed, None, None, Some(&m))
    }

    fn render_with(
        &self,
        dx: f64,
        dy: f64,
        seed: i32,
        extra: Option<&Extra>,
        omit: Option<&HashSet<usize>>,
        flux_scale: Option<&HashMap<usize, f64>>,
    ) -> GuideFrame {
        let mut r = StarFieldRenderer::new(400, 300);
        r.seed = seed;
        r.background = 150.0;
        r.read_noise = if self.noise_free { 0.0 } else { 6.0 };
        r.gain = if self.noise_free { 0.0 } else { 1.0 };
        for (i, &(x, y, flux)) in self.stars.iter().enumerate() {
            if omit.is_some_and(|o| o.contains(&i)) {
                continue;
            }
            let e = extra.and_then(|m| m.get(&i)).copied().unwrap_or((0.0, 0.0));
            let scale = flux_scale.and_then(|m| m.get(&i)).copied().unwrap_or(1.0);
            r.add_default_star(x + dx + e.0, y + dy + e.1, flux * scale);
        }
        if let Some((bx, by)) = self.static_blob {
            for j in -1..=1 {
                for i in -1..=1 {
                    let v: u16 = if i == 0 && j == 0 {
                        15000
                    } else if i == 0 || j == 0 {
                        9000
                    } else {
                        6000
                    };
                    r.hot_pixels.push((bx + i, by + j, v));
                }
            }
        }
        r.render(None)
    }
}

fn new_tracker(o: Option<MultiStarOptions>, f: Option<StarFinderOptions>) -> MultiStarTracker {
    MultiStarTracker::new(Some(f.unwrap_or_default()), Some(o.unwrap_or_default()))
}

fn drift(i: i32) -> (f64, f64) {
    (
        0.3 * (f64::from(i) * 0.7).sin(),
        0.25 * (f64::from(i) * 1.3).cos(),
    )
}

fn select_and_guide(
    tr: &mut MultiStarTracker,
    scene: &Scene,
    frames: i32,
    mut results: Option<&mut Vec<MultiStarFrameResult>>,
) -> GuidePoint {
    let sel = tr.auto_select(&scene.render(0.0, 0.0, 1), IntRect::EMPTY, 0);
    assert!(sel.success);
    let lock_pos = sel.lock_position();
    for i in 1..=frames {
        let (dx, dy) = drift(i);
        let res = tr.process_frame(
            &scene.render(dx, dy, 100 + i),
            lock_pos,
            TrackerState::GUIDING,
            t(i64::from(i)),
        );
        if let Some(r) = results.as_deref_mut() {
            r.push(res);
        }
    }
    lock_pos
}

fn auto_select(
    tr: &mut MultiStarTracker,
    frame: &GuideFrame,
) -> ferrosky_guide_engine::multi_star::AutoSelectResult {
    tr.auto_select(frame, IntRect::EMPTY, 0)
}

fn find_index(tr: &MultiStarTracker, x: f64, y: f64) -> usize {
    for (i, gs) in tr.guide_stars().iter().enumerate() {
        if (gs.reference_point.x - x).abs() < 2.0 && (gs.reference_point.y - y).abs() < 2.0 {
            return i;
        }
    }
    panic!("star near {x},{y} not in list");
}

fn unmeasured(r: &MultiStarFrameResult) -> Vec<TrackedStarStatus> {
    r.stars
        .iter()
        .skip(1)
        .map(|s| s.status)
        .filter(|s| s.is_unmeasured())
        .collect()
}

fn guiding_settling() -> TrackerState {
    TrackerState {
        is_settling: true,
        ..TrackerState::new(true)
    }
}

#[test]
fn no_star_selected_initially() {
    let mut tr = new_tracker(None, None);
    let res = tr.process_frame(
        &Scene::new().render(0.0, 0.0, 1),
        GuidePoint::INVALID,
        TrackerState::LOOPING,
        t0(),
    );
    assert_eq!(res.outcome, TrackerOutcome::NoStarSelected);
    assert!(!res.has_offset());
}

#[test]
fn auto_select_initialises_primary_and_secondaries() {
    let mut tr = new_tracker(None, None);
    let sel = auto_select(&mut tr, &Scene::new().render(0.0, 0.0, 1));
    assert!(sel.success);
    assert_approx(sel.primary.position.x, 200.3, 0.2);
    assert_eq!(sel.lock_position(), sel.primary.position);
    assert_eq!(tr.guide_star_count(), 7);
    assert!(tr.is_stabilizing(), "lock position was set");
    assert!(tr.is_locked());
}

#[test]
fn tracking_reports_offset_from_lock_while_looping() {
    let mut tr = new_tracker(None, None);
    let scene = Scene::new();
    let lock_pos = auto_select(&mut tr, &scene.render(0.0, 0.0, 1)).lock_position();
    let res = tr.process_frame(
        &scene.render(1.0, -0.5, 2),
        lock_pos,
        TrackerState::LOOPING,
        t(1),
    );
    assert_eq!(res.outcome, TrackerOutcome::Found);
    assert_approx(res.camera_offset.x, 1.0, 0.1);
    assert_approx(res.camera_offset.y, -0.5, 0.1);
    assert!(!res.refined, "secondaries are only used while guiding");
    assert!(
        res.stars
            .iter()
            .skip(1)
            .all(|s| s.status == TrackedStarStatus::NotGuiding)
    );
    assert_eq!(res.stars[0].status, TrackedStarStatus::Primary);
}

#[test]
fn unmeasured_secondaries_say_why() {
    let scene = Scene::new();
    let mut tr = new_tracker(None, None);
    let lock_pos = auto_select(&mut tr, &scene.render(0.0, 0.0, 1)).lock_position();
    let check = |v: Vec<TrackedStarStatus>, expected: TrackedStarStatus, n: usize, why: &str| {
        assert_eq!(v.len(), n, "{why}");
        assert!(v.iter().all(|s| *s == expected), "{why}: {v:?}");
    };
    check(
        unmeasured(&tr.process_frame(
            &scene.render(0.0, 0.0, 2),
            GuidePoint::INVALID,
            TrackerState::LOOPING,
            t(1),
        )),
        TrackedStarStatus::NotGuiding,
        6,
        "no lock position",
    );
    check(
        unmeasured(&tr.process_frame(
            &scene.render(0.0, 0.0, 3),
            lock_pos,
            guiding_settling(),
            t(2),
        )),
        TrackedStarStatus::Settling,
        6,
        "settling",
    );
    check(
        unmeasured(&tr.process_frame(
            &scene.render(0.0, 0.0, 4),
            lock_pos,
            TrackerState::GUIDING,
            t(3),
        )),
        TrackedStarStatus::Stabilizing,
        6,
        "the first guiding frames stabilise",
    );

    // MaxStars 3: the primary and two secondaries, the other four wait
    let mut limited = new_tracker(
        None,
        Some(StarFinderOptions {
            max_stars: 3,
            ..StarFinderOptions::default()
        }),
    );
    let mut results = Vec::new();
    select_and_guide(&mut limited, &scene, 20, Some(&mut results));
    let last = results.last().unwrap();
    assert_eq!(
        last.stars
            .iter()
            .skip(1)
            .filter(|s| !s.status.is_unmeasured())
            .count(),
        2
    );
    check(
        unmeasured(last),
        TrackedStarStatus::BeyondMaxStars,
        4,
        "beyond max stars",
    );

    // a lost primary without the dropout estimate leaves the others unmeasured
    let mut no_fallback = new_tracker(
        Some(MultiStarOptions {
            primary_dropout_fallback: false,
            ..MultiStarOptions::default()
        }),
        None,
    );
    let lock2 = select_and_guide(&mut no_fallback, &scene, 20, None);
    check(
        unmeasured(&no_fallback.process_frame(
            &scene.render_omit(0.8, -0.6, 800, &[0]),
            lock2,
            TrackerState::GUIDING,
            t(21),
        )),
        TrackedStarStatus::GuideStarLost,
        6,
        "primary lost",
    );
}

#[test]
fn unmeasured_reasons_include_the_old_not_measured() {
    for (reason, expected) in [
        (Some("NotMeasured"), true),
        (Some("NotGuiding"), true),
        (Some("Stabilizing"), true),
        (Some("BeyondMaxStars"), true),
        (Some("Lost"), false),
        (Some("Miss"), false),
        (Some("3"), false),
        (None, false),
    ] {
        assert_eq!(
            TrackedStarStatus::is_unmeasured_reason(reason),
            expected,
            "{reason:?}"
        );
    }
}

#[test]
fn guiding_stabilises_then_uses_weighted_secondaries() {
    let mut tr = new_tracker(None, None);
    let mut results = Vec::new();
    select_and_guide(&mut tr, &Scene::new(), 40, Some(&mut results));

    assert!(
        results.iter().take(5).all(|r| r.stabilizing),
        "first 5 frames always stabilise"
    );
    assert!(
        results.iter().any(|r| r
            .stars
            .iter()
            .any(|s| s.status == TrackedStarStatus::Resnapped)),
        "references re-snap after the lock was set"
    );
    let used: Vec<_> = results
        .iter()
        .skip(10)
        .filter(|r| r.stars.iter().any(|s| s.status == TrackedStarStatus::Used))
        .collect();
    assert_ne!(used.len(), 0);
    for r in used {
        for s in r
            .stars
            .iter()
            .filter(|s| s.status == TrackedStarStatus::Used)
        {
            assert_approx(s.weight, s.star.snr / r.primary.snr, 1e-12);
        }
        assert!(r.stars_used > 1 && r.stars_used <= 9);
        if r.refined {
            assert!(
                r.camera_offset.distance() < r.primary_only_offset.distance(),
                "weighted offset only used when smaller"
            );
        } else {
            assert_eq!(r.camera_offset, r.primary_only_offset);
        }
    }

    assert!(results.iter().any(|r| r.refined));
    // refined offsets still follow the true drift
    for (i, r) in results.iter().enumerate().skip(10) {
        let (dx, dy) = drift(i32::try_from(i).unwrap() + 1);
        assert_approx(r.camera_offset.x, dx, 0.2);
        assert_approx(r.camera_offset.y, dy, 0.2);
    }
}

#[test]
fn large_primary_excursion_enters_stabilisation() {
    let mut tr = new_tracker(None, None);
    let scene = Scene::new();
    let lock_pos = select_and_guide(&mut tr, &scene, 25, None);
    assert!(!tr.is_stabilizing());
    let res = tr.process_frame(
        &scene.render(4.0, 3.0, 999),
        lock_pos,
        TrackerState::GUIDING,
        t(26),
    );
    assert!(res.stabilizing, "distance > 5 sigma");
    assert!(!res.refined);
    assert_approx(res.camera_offset.x, 4.0, 0.15);
    // back near the lock: leaves stabilisation (distance <= 2 sigma)
    let mut last = res;
    let mut i = 27;
    while i < 35 && last.stabilizing {
        last = tr.process_frame(
            &scene.render(0.0, 0.0, 1000 + i),
            lock_pos,
            TrackerState::GUIDING,
            t(i64::from(i)),
        );
        i += 1;
    }
    assert!(!last.stabilizing);
}

#[test]
fn secondary_excursion_is_rejected_as_miss_then_reference_reset_after_ten_misses() {
    let mut tr = new_tracker(None, None);
    let scene = Scene::new();
    let lock_pos = select_and_guide(&mut tr, &scene, 20, None);
    let idx = find_index(&tr, 80.2, 70.9);
    let extra: Extra = HashMap::from([(1, (3.0, 0.0))]);
    let mut statuses = Vec::new();
    for i in 21..=33 {
        let (dx, dy) = drift(i);
        let res = tr.process_frame(
            &scene.render_with(dx, dy, 100 + i, Some(&extra), None, None),
            lock_pos,
            TrackerState::GUIDING,
            t(i64::from(i)),
        );
        let s = res
            .stars
            .iter()
            .find(|s| s.index == i32::try_from(idx).unwrap())
            .unwrap();
        statuses.push(s.status);
    }

    // Misses may already have accumulated before the excursion (PHD2 gates |displacement| at
    // 2.5 sigma of the primary distance), so the reset can come earlier than 11 frames; until
    // then the star is never used.
    let reset = statuses
        .iter()
        .position(|s| *s == TrackedStarStatus::ReferenceReset)
        .expect("a reference reset");
    assert!(
        statuses[..reset]
            .iter()
            .all(|s| *s == TrackedStarStatus::Miss)
    );
    assert!(tr.guide_star(idx).unwrap().miss_count <= 10);
}

#[test]
fn static_hot_pixel_blob_is_evicted() {
    let mut tr = new_tracker(
        None,
        Some(StarFinderOptions {
            auto_find_scoring: false,
            ..StarFinderOptions::default()
        }),
    );
    let mut scene = Scene::new();
    scene.noise_free = true;
    scene.static_blob = Some((140, 40));
    let mut results = Vec::new();
    select_and_guide(&mut tr, &scene, 20, Some(&mut results));
    assert!(
        results
            .iter()
            .flat_map(|r| r.stars.iter())
            .any(|s| s.status == TrackedStarStatus::DroppedZero)
    );
    assert!(
        !tr.guide_stars()
            .iter()
            .any(|s| (s.x() - 140.0).abs() < 1.0 && (s.y() - 40.0).abs() < 1.0)
    );
}

#[test]
fn lock_position_change_resnaps_references_after_stabilising() {
    let mut tr = new_tracker(None, None);
    let scene = Scene::new();
    let lock_pos = select_and_guide(&mut tr, &scene, 20, None);
    let new_lock = GuidePoint::new(lock_pos.x + 3.0, lock_pos.y - 2.0);
    // the star has not moved yet when the lock position changes (dither)
    let mut res = tr.process_frame(
        &scene.render(0.0, 0.0, 500),
        new_lock,
        TrackerState::GUIDING,
        t(21),
    );
    assert!(res.stabilizing);
    let mut resnapped = false;
    let mut i = 22;
    while i < 40 && !resnapped {
        res = tr.process_frame(
            &scene.render(3.0, -2.0, 500 + i),
            new_lock,
            TrackerState::GUIDING,
            t(i64::from(i)),
        );
        resnapped = res
            .stars
            .iter()
            .any(|s| s.status == TrackedStarStatus::Resnapped);
        i += 1;
    }

    assert!(resnapped);
    for gs in tr.guide_stars().iter().skip(1) {
        assert_eq!(gs.reference_point, gs.position);
    }
}

#[test]
fn lost_secondary_is_searched_at_primary_plus_offset() {
    let mut tr = new_tracker(None, None);
    let scene = Scene::new();
    let lock_pos = select_and_guide(&mut tr, &scene, 20, None);
    let idx = find_index(&tr, 320.7, 60.3);
    let find = |r: &MultiStarFrameResult| {
        r.stars
            .iter()
            .find(|s| s.index == i32::try_from(idx).unwrap())
            .unwrap()
            .status
    };
    let res = tr.process_frame(
        &scene.render_omit(0.0, 0.0, 700, &[2]),
        lock_pos,
        TrackerState::GUIDING,
        t(21),
    );
    assert_eq!(find(&res), TrackedStarStatus::Lost);
    assert!(tr.guide_star(idx).unwrap().was_lost);
    let res = tr.process_frame(
        &scene.render(0.2, 0.1, 701),
        lock_pos,
        TrackerState::GUIDING,
        t(22),
    );
    assert!(matches!(
        find(&res),
        TrackedStarStatus::Used | TrackedStarStatus::Miss
    ));
    assert!(!tr.guide_star(idx).unwrap().was_lost);
}

#[test]
fn primary_dropout_is_estimated_from_secondaries() {
    let mut tr = new_tracker(None, None);
    let scene = Scene::new();
    let lock_pos = select_and_guide(&mut tr, &scene, 20, None);
    let res = tr.process_frame(
        &scene.render_omit(0.8, -0.6, 800, &[0]),
        lock_pos,
        TrackerState::GUIDING,
        t(21),
    );
    assert_eq!(res.outcome, TrackerOutcome::Estimated);
    assert!(res.is_estimated());
    assert!(res.star_found());
    assert_ne!(res.error_code, StarFindResult::Ok);
    assert_approx(res.camera_offset.x, 0.8, 0.15);
    assert_approx(res.camera_offset.y, -0.6, 0.15);
    assert!(
        res.stars
            .iter()
            .filter(|s| s.status == TrackedStarStatus::FallbackUsed)
            .count()
            >= 3
    );
    assert_eq!(res.stars[0].status, TrackedStarStatus::PrimaryLost);

    // primary back: normal tracking resumes, searching at the estimated position
    let res = tr.process_frame(
        &scene.render(0.9, -0.5, 801),
        lock_pos,
        TrackerState::GUIDING,
        t(22),
    );
    assert_eq!(
        res.outcome,
        TrackerOutcome::Found,
        "an estimated frame does not arm the jump filter"
    );
    assert_approx(res.primary_only_offset.x, 0.9, 0.2);
}

#[test]
fn primary_dropout_fallback_disabled_reports_lost() {
    let mut tr = new_tracker(
        Some(MultiStarOptions {
            primary_dropout_fallback: false,
            ..MultiStarOptions::default()
        }),
        None,
    );
    let scene = Scene::new();
    let lock_pos = select_and_guide(&mut tr, &scene, 20, None);
    let res = tr.process_frame(
        &scene.render_omit(0.8, -0.6, 800, &[0]),
        lock_pos,
        TrackerState::GUIDING,
        t(21),
    );
    assert_eq!(res.outcome, TrackerOutcome::Lost);
    assert!(!res.has_offset());
    assert!(!res.star_found());
    assert!(res.status.starts_with("Star lost"), "{}", res.status);
}

#[test]
fn primary_dropout_too_few_or_disagreeing_secondaries_reports_lost() {
    let mut tr = new_tracker(None, None);
    let scene = Scene::new();
    let lock_pos = select_and_guide(&mut tr, &scene, 20, None);
    // only two secondaries visible
    let res = tr.process_frame(
        &scene.render_omit(0.2, 0.1, 900, &[0, 3, 4, 5, 6]),
        lock_pos,
        TrackerState::GUIDING,
        t(21),
    );
    assert_eq!(res.outcome, TrackerOutcome::Lost);

    let mut t2 = new_tracker(None, None);
    let lock2 = select_and_guide(&mut t2, &scene, 20, None);
    let chaos: Extra = HashMap::from([
        (1, (2.5, 0.0)),
        (2, (-2.5, 1.0)),
        (3, (0.0, 3.0)),
        (4, (-1.0, -3.0)),
        (5, (3.0, 3.0)),
        (6, (-3.0, 2.0)),
    ]);
    let omit: HashSet<usize> = HashSet::from([0]);
    let res = t2.process_frame(
        &scene.render_with(0.0, 0.0, 901, Some(&chaos), Some(&omit), None),
        lock2,
        TrackerState::GUIDING,
        t(21),
    );
    assert_eq!(res.outcome, TrackerOutcome::Lost);
}

#[test]
fn primary_dropout_not_used_while_not_guiding() {
    let mut tr = new_tracker(None, None);
    let scene = Scene::new();
    let lock_pos = auto_select(&mut tr, &scene.render(0.0, 0.0, 1)).lock_position();
    let res = tr.process_frame(
        &scene.render_omit(0.0, 0.0, 2, &[0]),
        lock_pos,
        TrackerState::LOOPING,
        t(1),
    );
    assert_eq!(res.outcome, TrackerOutcome::Lost);
}

#[test]
fn saturated_primary_configured_as_lost_uses_fallback() {
    let scene = Scene::new();
    let mut tr = new_tracker(
        Some(MultiStarOptions {
            saturated_primary_is_lost: true,
            mass_change_threshold_enabled: false,
            ..MultiStarOptions::default()
        }),
        Some(StarFinderOptions {
            saturation_adu: 20000,
            ..StarFinderOptions::default()
        }),
    );
    let lock_pos = select_and_guide(&mut tr, &scene, 20, None);
    let res = tr.process_frame(
        &scene.render_scaled(0.1, 0.1, 950, 0, 30.0),
        lock_pos,
        TrackerState::GUIDING,
        t(21),
    );
    assert_eq!(res.error_code, StarFindResult::Saturated);
    assert_eq!(res.outcome, TrackerOutcome::Estimated);

    let mut t2 = new_tracker(
        Some(MultiStarOptions {
            mass_change_threshold_enabled: false,
            ..MultiStarOptions::default()
        }),
        Some(StarFinderOptions {
            saturation_adu: 20000,
            ..StarFinderOptions::default()
        }),
    );
    let lock2 = select_and_guide(&mut t2, &scene, 20, None);
    let res2 = t2.process_frame(
        &scene.render_scaled(0.1, 0.1, 950, 0, 30.0),
        lock2,
        TrackerState::GUIDING,
        t(21),
    );
    assert_eq!(
        res2.outcome,
        TrackerOutcome::Found,
        "PHD2 treats saturated stars as found"
    );
    assert_eq!(res2.error_code, StarFindResult::Saturated);
}

#[test]
fn mass_change_is_detected() {
    let scene = Scene::new();
    let mut tr = new_tracker(
        Some(MultiStarOptions {
            primary_dropout_fallback: false,
            ..MultiStarOptions::default()
        }),
        None,
    );
    let lock_pos = select_and_guide(&mut tr, &scene, 10, None);
    let res = tr.process_frame(
        &scene.render_scaled(0.0, 0.0, 960, 0, 0.3),
        lock_pos,
        TrackerState::GUIDING,
        t(11),
    );
    assert_eq!(res.outcome, TrackerOutcome::Lost);
    assert_eq!(res.error_code, StarFindResult::MassChange);
    assert_eq!(res.primary.result, StarFindResult::MassChange);
    assert!(res.mass_limits.is_some());
    assert_eq!(res.status, "Star lost - mass changed");
    assert!(!tr.is_locked());

    // with the fallback the frame is still usable
    let mut t2 = new_tracker(None, None);
    let lock2 = select_and_guide(&mut t2, &scene, 10, None);
    let res2 = t2.process_frame(
        &scene.render_scaled(0.0, 0.0, 960, 0, 0.3),
        lock2,
        TrackerState::GUIDING,
        t(11),
    );
    assert_eq!(res2.error_code, StarFindResult::MassChange);
    assert_eq!(res2.outcome, TrackerOutcome::Estimated);
}

#[test]
fn tolerate_jumps_rejects_large_jump_then_recovers_after_five_seconds() {
    let scene = Scene::new();
    let mut tr = new_tracker(
        Some(MultiStarOptions {
            tolerate_jumps_enabled: true,
            tolerate_jumps_threshold: 4.0,
            multi_star_enabled: false,
            ..MultiStarOptions::default()
        }),
        None,
    );
    let lock_pos = select_and_guide(&mut tr, &scene, 15, None);
    let jump = tr.process_frame(
        &scene.render(6.0, 0.0, 970),
        lock_pos,
        TrackerState::GUIDING,
        t(16),
    );
    assert_eq!(jump.outcome, TrackerOutcome::JumpRejected);
    assert!(!jump.has_offset());
    let at = |s: i64| t(16) + SignedDuration::from_secs(s);
    assert_eq!(
        tr.process_frame(
            &scene.render(6.0, 0.0, 971),
            lock_pos,
            TrackerState::GUIDING,
            at(2)
        )
        .outcome,
        TrackerOutcome::JumpRejected
    );
    assert_eq!(
        tr.process_frame(
            &scene.render(6.0, 0.0, 972),
            lock_pos,
            TrackerState::GUIDING,
            at(6)
        )
        .outcome,
        TrackerOutcome::Found
    );

    // disabled: jumps are accepted
    let mut t2 = new_tracker(
        Some(MultiStarOptions {
            multi_star_enabled: false,
            ..MultiStarOptions::default()
        }),
        None,
    );
    let lock2 = select_and_guide(&mut t2, &scene, 15, None);
    assert_eq!(
        t2.process_frame(
            &scene.render(6.0, 0.0, 970),
            lock2,
            TrackerState::GUIDING,
            t(16)
        )
        .outcome,
        TrackerOutcome::Found
    );
}

#[test]
fn subframe_mode_single_star() {
    let scene = Scene::new();
    let mut tr = new_tracker(
        Some(MultiStarOptions {
            use_subframes: true,
            ..MultiStarOptions::default()
        }),
        None,
    );
    let sel = auto_select(&mut tr, &scene.render(0.0, 0.0, 1));
    assert!(sel.success);
    assert_eq!(tr.guide_star_count(), 1);
    let bx = tr.get_bounding_box(
        BoundingBoxState::Guiding,
        sel.lock_position(),
        400,
        300,
        false,
    );
    assert_eq!(bx.width, 31);
    assert!(bx.contains_f(sel.lock_position().x, sel.lock_position().y));
    let mut f = scene.render(0.5, 0.5, 2);
    f.subframe = bx;
    let res = tr.process_frame(&f, sel.lock_position(), TrackerState::GUIDING, t(1));
    assert_eq!(res.outcome, TrackerOutcome::Found);
    assert_approx(res.camera_offset.x, 0.5, 0.1);
    assert!(
        tr.get_bounding_box(
            BoundingBoxState::Other,
            sel.lock_position(),
            400,
            300,
            false
        )
        .is_empty()
    );
}

#[test]
fn single_star_mode_never_refines() {
    let mut tr = new_tracker(
        Some(MultiStarOptions {
            multi_star_enabled: false,
            ..MultiStarOptions::default()
        }),
        None,
    );
    let mut results = Vec::new();
    select_and_guide(&mut tr, &Scene::new(), 20, Some(&mut results));
    assert_eq!(tr.guide_star_count(), 1);
    assert!(results.iter().all(|r| !r.refined && r.stars_used == 1));
}

fn external_auto_find(frame: &GuideFrame) -> Vec<GuideStar> {
    GuideStar::auto_find(
        frame,
        0,
        15,
        IntRect::EMPTY,
        12,
        &StarFinderOptions::default(),
        None,
    )
}

#[test]
fn initialize_from_external_auto_find() {
    let scene = Scene::new();
    let frame = scene.render(0.0, 0.0, 1);
    let found = external_auto_find(&frame);
    let mut tr = new_tracker(None, None);
    let sel = tr.initialize(&frame, &found, None);
    assert!(sel.success);
    assert_eq!(tr.guide_star_count(), found.len());
    assert_eq!(
        tr.process_frame(
            &scene.render(0.3, 0.3, 2),
            sel.lock_position(),
            TrackerState::LOOPING,
            t(1)
        )
        .outcome,
        TrackerOutcome::Found
    );
}

#[test]
fn initialize_from_search_gives_the_secondaries_offsets_from_the_chosen_star() {
    // a reacquire takes the star nearest the last position, not AutoFind's primary: AutoFind's
    // offsets are from its own primary and sent the secondaries' search to the wrong places
    let scene = Scene::new();
    let frame = scene.render(0.0, 0.0, 1);
    let found = external_auto_find(&frame);
    assert!(found.len() >= 3);
    let chosen = found.last().unwrap();
    let mut tr = new_tracker(None, None);

    let sel = tr.initialize_from_search(&frame, chosen, &found);

    assert!(sel.success);
    let primary = GuidePoint::new(tr.primary_star().x(), tr.primary_star().y());
    assert!(primary.distance_to(chosen.position) < 1.0);
    assert!(tr.guide_star_count() > 1);
    for secondary in tr.guide_stars().iter().skip(1) {
        assert!(
            (primary + secondary.offset_from_primary).distance_to(secondary.reference_point) < 0.5
        );
        assert!(
            secondary.position.distance_to(primary) > 15.0,
            "a star crowding the primary is no secondary"
        );
    }
}

#[test]
fn select_star_at_manual_single_star() {
    let scene = Scene::new();
    let frame = scene.render(0.0, 0.0, 1);
    let mut tr = new_tracker(None, None);
    auto_select(&mut tr, &frame);
    assert!(tr.select_star_at(&frame, GuidePoint::new(81.0, 71.0)));
    assert_approx(tr.primary_star().x(), 80.2, 0.2);
    assert_eq!(tr.guide_star_count(), 1);
}

#[test]
fn select_star_makes_the_chosen_star_primary_and_finds_secondaries_around_it() {
    let scene = Scene::new();
    let frame = scene.render(0.0, 0.0, 1);
    let mut tr = new_tracker(None, None);
    assert_approx(auto_select(&mut tr, &frame).primary.position.x, 200.3, 0.2); // AutoFind picks the brightest star

    // a tap a few px off the star
    let r = tr.select_star(&frame, GuidePoint::new(84.0, 74.0));

    assert!(r.success());
    assert_approx(r.primary.position.x, 80.2, 0.2);
    assert_approx(r.primary.position.y, 70.9, 0.2);
    assert_approx(tr.primary_star().x(), 80.2, 0.2);
    let count = i32::try_from(tr.guide_star_count()).unwrap();
    assert_eq!(r.secondary_stars, count - 1);
    assert!(r.secondary_stars > 2);
    assert_approx(tr.guide_star(0).unwrap().x(), 80.2, 0.2);
    for gs in tr.guide_stars().iter().skip(1) {
        assert!(
            (gs.position - tr.primary_star().position).distance() > 15.0,
            "the primary is not also a secondary"
        );
        let expected = tr.primary_star().position + gs.offset_from_primary;
        assert_approx(expected.x, gs.x(), 0.01);
        assert_approx(expected.y, gs.y(), 0.01);
    }

    assert!(
        tr.guide_stars()
            .iter()
            .skip(1)
            .any(|gs| (gs.x() - 200.3).abs() < 0.5),
        "the previous primary is now a secondary"
    );
    let res = tr.process_frame(
        &scene.render(0.3, 0.2, 2),
        r.primary.position,
        TrackerState::LOOPING,
        t(1),
    );
    assert_approx(res.primary.position.x, 80.5, 0.3);
}

#[test]
fn select_star_single_star_mode_has_no_secondaries() {
    let scene = Scene::new();
    let mut tr = new_tracker(
        Some(MultiStarOptions {
            multi_star_enabled: false,
            ..MultiStarOptions::default()
        }),
        None,
    );
    let r = tr.select_star(&scene.render(0.0, 0.0, 1), GuidePoint::new(81.0, 71.0));
    assert!(r.success());
    assert_eq!(r.secondary_stars, 0);
    assert_eq!(tr.guide_star_count(), 1);
}

#[test]
fn select_star_without_a_star_there_keeps_the_selection() {
    let scene = Scene::new();
    let frame = scene.render(0.0, 0.0, 1);
    let mut tr = new_tracker(None, None);
    auto_select(&mut tr, &frame);
    let stars = tr.guide_star_count();

    assert_eq!(
        tr.select_star(&frame, GuidePoint::new(370.0, 170.0)).error,
        StarSelectionError::NoStar
    );
    assert_eq!(
        tr.select_star(&frame, GuidePoint::new(-5.0, 170.0)).error,
        StarSelectionError::NoStar
    );

    assert_approx(tr.primary_star().x(), 200.3, 0.2);
    assert_eq!(tr.guide_star_count(), stars);
}

#[test]
fn select_star_too_close_to_the_edge_is_rejected() {
    let mut scene = Scene::new();
    scene.stars.push((9.5, 150.5, 40000.0));
    let frame = scene.render(0.0, 0.0, 1);
    let mut tr = new_tracker(None, None);
    auto_select(&mut tr, &frame);

    let r = tr.select_star(&frame, GuidePoint::new(10.0, 150.0));

    assert_eq!(r.error, StarSelectionError::NearEdge);
    assert_approx(r.primary.position.x, 9.5, 0.5); // the star was found, only too close to the edge
    assert_approx(tr.primary_star().x(), 200.3, 0.2);
}

#[test]
fn refresh_secondary_stars_replaces_secondaries_that_belong_to_another_field() {
    // the primary changed to a star with other neighbours: same primary position, the rest of the
    // field differs
    let scene = Scene::new();
    let mut other = Scene::new();
    other.stars.truncate(1);
    other.stars.extend([
        (50.5, 40.2, 50000.0),
        (350.4, 200.7, 45000.0),
        (120.3, 180.9, 40000.0),
        (280.6, 270.1, 35000.0),
        (60.2, 270.4, 30000.0),
    ]);
    let mut tr = new_tracker(None, None);
    let sel = auto_select(&mut tr, &scene.render(0.0, 0.0, 1));
    let before = tr.guide_star_count() - 1;
    assert_eq!(before, 6);
    for i in 1..=8 {
        let res = tr.process_frame(
            &other.render(0.0, 0.0, 10 + i),
            sel.lock_position(),
            TrackerState::GUIDING,
            t(i64::from(i)),
        );
        assert_eq!(res.outcome, TrackerOutcome::Found);
    }

    let frame = other.render(0.0, 0.0, 30);
    tr.process_frame(&frame, sel.lock_position(), TrackerState::GUIDING, t(9));
    let r = tr.refresh_secondary_stars(&frame, false);

    assert_eq!(
        r,
        SecondaryRefreshResult {
            before: 6,
            found: 5,
            replaced: true
        }
    );
    assert_eq!(tr.guide_star_count(), 6);
    assert_approx(tr.guide_star(0).unwrap().x(), 200.3, 0.3);
    for &(x, y, _) in other.stars.iter().skip(1) {
        let n = tr
            .guide_stars()
            .iter()
            .skip(1)
            .filter(|gs| (gs.x() - x).abs() < 0.5 && (gs.y() - y).abs() < 0.5)
            .count();
        assert_eq!(n, 1, "star at {x},{y}");
    }
    assert!(
        tr.is_stabilizing(),
        "the new reference points are re-snapped once the primary is back at the lock position"
    );
}

#[test]
fn refresh_secondary_stars_keeps_secondaries_that_are_still_there() {
    let scene = Scene::new();
    let frame = scene.render(0.0, 0.0, 1);
    let mut tr = new_tracker(None, None);
    auto_select(&mut tr, &frame);
    let stars: Vec<GuideStar> = tr.guide_stars().into_iter().cloned().collect();
    let lock = tr.primary_star().position;
    tr.process_frame(
        &scene.render(0.2, 0.1, 2),
        lock,
        TrackerState::LOOPING,
        t(1),
    );

    assert!(
        !tr.refresh_secondary_stars(&scene.render(0.2, 0.1, 2), false)
            .replaced
    );

    let now: Vec<GuideStar> = tr.guide_stars().into_iter().cloned().collect();
    assert_eq!(now, stars);
}

#[test]
fn refresh_secondary_stars_keeps_the_list_when_few_stars_are_found() {
    // clouds: only the primary and one secondary are visible
    let scene = Scene::new();
    let mut tr = new_tracker(None, None);
    auto_select(&mut tr, &scene.render(0.0, 0.0, 1));
    let stars: Vec<GuideStar> = tr.guide_stars().into_iter().cloned().collect();
    let cloudy = scene.render_omit(0.0, 0.0, 2, &[2, 3, 4, 5, 6]);
    let lock = tr.primary_star().position;
    tr.process_frame(&cloudy, lock, TrackerState::LOOPING, t(1));

    let r = tr.refresh_secondary_stars(&cloudy, true);

    assert_eq!(
        r,
        SecondaryRefreshResult {
            before: 6,
            found: 1,
            replaced: false
        }
    );
    let now: Vec<GuideStar> = tr.guide_stars().into_iter().cloned().collect();
    assert_eq!(now, stars);
}

#[test]
fn distance_averages_follow_phd2_smoothing() {
    let mut tr = new_tracker(None, None);
    let scene = Scene::new();
    let lock_pos = auto_select(&mut tr, &scene.render(0.0, 0.0, 1)).lock_position();
    tr.process_frame(
        &scene.render(1.0, 0.0, 2),
        lock_pos,
        TrackerState::LOOPING,
        t(1),
    );
    assert_eq!(tr.distances.frame_count(), 1);
    assert_approx(
        tr.distances.current_error(false, t(1).as_millisecond()),
        1.0,
        0.1,
    );
    assert!(
        (tr.distances.current_error(false, t(20).as_millisecond())
            - DistanceAverager::LARGE_DISTANCE)
            .abs()
            < f64::EPSILON,
        "stale after 20 s"
    );
    for i in 2..6 {
        tr.process_frame(
            &scene.render(0.0, 0.0, 2 + i),
            lock_pos,
            TrackerState::GUIDING,
            t(i64::from(i)),
        );
    }
    assert_eq!(tr.distances.frame_count(), 5);
}
