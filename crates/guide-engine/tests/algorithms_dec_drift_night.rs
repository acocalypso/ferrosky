// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Algorithms/DecDriftNightTests.cs

//! Dec guide mode Drift on real nights of one EQMod mount (`tests/data/dec-drift-*.csv`, from
//! its guide logs): the frames, pulses and dithers are replayed into `DecDriftEstimator` the
//! way the guider feeds it, and `DecDirectionPolicy` tells which direction Drift would have
//! picked. The mount drifts about +1"/min in Dec (corrected by South pulses) at 3.11"/px,
//! about 0.005 px/s.

#![allow(
    clippy::doc_markdown,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    reason = "faithful port of the C# tests"
)]

use ferrosky_guide_engine::{
    algorithms::{
        dec_direction_policy::{
            DecDirectionNote, DecDirectionNoteKind, DecDirectionPolicy, SIGNIFICANCE_SIGMAS,
        },
        dec_drift_estimator::{DecDriftEstimator, DriftEstimate},
    },
    core::{clock::Time, directions::DecGuideDirection},
};
use jiff::SignedDuration;

const PIXEL_SCALE: f64 = 3.11;
const DEC_RATE_PX_PER_MS: f64 = 2.419 / 1000.0;

fn t0() -> Time {
    "2026-09-26T20:13:33Z".parse().unwrap()
}

/// One guide-log row: the measured Dec offset (None when the star was lost), the Dec pulse.
struct Row {
    t: f64,
    dec_px: Option<f64>,
    pulse_ms: i32,
    settling: bool,
    dither_px: f64,
}

struct Frame {
    minutes: f64,
    drift: Option<DriftEstimate>,
    direction: DecGuideDirection,
}

struct Replay {
    frames: Vec<Frame>,
    notes: Vec<(f64, DecDirectionNote)>,
    estimator: DecDriftEstimator,
}

impl Replay {
    fn picked_minutes(&self, direction: DecGuideDirection) -> f64 {
        self.frames
            .iter()
            .find(|f| f.direction == direction)
            .map_or(f64::INFINITY, |f| f.minutes)
    }

    fn estimates(&self) -> Vec<f64> {
        let mut e: Vec<f64> = self
            .frames
            .iter()
            .filter_map(|f| f.drift.map(|d| d.px_per_sec))
            .collect();
        e.sort_by(f64::total_cmp);
        e
    }
}

fn load(file: &str) -> Vec<Row> {
    let path = format!("{}/tests/data/{file}", env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(path).unwrap();
    text.lines()
        .filter(|l| l.chars().next().is_some_and(|c| c.is_ascii_digit()))
        .map(|l| {
            let p: Vec<&str> = l.split(',').collect();
            Row {
                t: p[0].parse().unwrap(),
                dec_px: if p[1].is_empty() {
                    None
                } else {
                    Some(p[1].parse().unwrap())
                },
                pulse_ms: p[2].parse().unwrap(),
                settling: p[3] == "1",
                dither_px: p[4].parse().unwrap(),
            }
        })
        .collect()
}

/// Feeds the estimator as the guider does (dither, then the frame unless settling, then the
/// pulse that went out), both directions guided, and the policy every frame.
fn replay(rows: &[Row]) -> Replay {
    let mut estimator = DecDriftEstimator::default();
    let mut policy = DecDirectionPolicy::default();
    let mut frames = Vec::new();
    let mut notes = Vec::new();
    let start = rows[0].t;
    for row in rows {
        let time = t0()
            .checked_add(SignedDuration::from_secs_f64(row.t))
            .unwrap();
        let minutes = (row.t - start) / 60.0;
        if row.dither_px != 0.0 || row.dec_px.is_none() {
            estimator.break_segment();
        }
        let Some(dec) = row.dec_px else { continue };
        if !row.settling {
            estimator.add(time, dec);
        }
        let drift = estimator.estimate();
        policy.update(time, drift, dec, row.settling, PIXEL_SCALE);
        notes.extend(policy.take_notes().into_iter().map(|n| (minutes, n)));
        frames.push(Frame {
            minutes,
            drift,
            direction: policy.direction(),
        });
        if row.pulse_ms != 0 {
            estimator.correction_applied(f64::from(row.pulse_ms) * DEC_RATE_PX_PER_MS);
        }
    }
    Replay {
        frames,
        notes,
        estimator,
    }
}

fn print(r: &Replay) {
    for f in r.frames.iter().step_by(50) {
        println!("{:5.1} min | {:?} | {:?}", f.minutes, f.drift, f.direction);
    }
    let e = r.estimates();
    println!(
        "median drift {:.2} mpx/s, {} jumps, dead band {} px",
        e[e.len() / 2] * 1000.0,
        r.estimator.jumps(),
        r.estimator.backlash_px()
    );
    for (m, n) in r
        .notes
        .iter()
        .filter(|(_, n)| n.kind != DecDirectionNoteKind::Summary)
    {
        println!("{m:.1} min {:?}: {}", n.kind, n.message);
    }
}

#[test]
fn tonight_in_auto_the_one_sided_drift_shows_within_minutes() {
    // 22:43-23:43 with Auto and Predictive: 37 % of the Dec pulses reversed, and 10 ms
    // reversals left the motor running
    let r = replay(&load("dec-drift-night-2026-09-26.csv"));
    print(&r);

    let first = r
        .frames
        .iter()
        .find(|f| f.drift.is_some_and(|d| d.sigmas() >= SIGNIFICANCE_SIGMAS))
        .unwrap();
    assert!(first.minutes < 5.0, "{}", first.minutes);
    let px = first.drift.unwrap().px_per_sec;
    assert!(
        (0.003..=0.009).contains(&px),
        "about +1\"/min, corrected by South pulses: {px}"
    );
    assert!(r.picked_minutes(DecGuideDirection::South) < 5.0);
    assert!(
        !r.notes
            .iter()
            .any(|(_, n)| n.message.contains("North only"))
    );

    let estimates = r.estimates();
    let positive = estimates.iter().filter(|d| **d > 0.0).count();
    assert!(
        positive > estimates.len() * 95 / 100,
        "the drift is one-sided all hour"
    );
    let median = estimates[estimates.len() / 2];
    assert!((0.004..=0.008).contains(&median), "{median}");
    assert!(
        r.estimator.jumps() > 5,
        "the motor runs after very short reversals are no drift"
    );
    assert!(
        r.estimator.backlash_px() <= 1.0,
        "about 200 ms (0.5 px) per reversal"
    );
}

#[test]
fn the_south_night_keeps_south() {
    // 25 Sept, the same mount and target guided South only: the drift is as clear, and
    // nothing reverses
    let r = replay(&load("dec-drift-south-2026-09-25.csv"));
    print(&r);

    assert!(r.picked_minutes(DecGuideDirection::South) < 5.0);
    let switches = r
        .notes
        .iter()
        .filter(|(_, n)| n.kind == DecDirectionNoteKind::Switch)
        .count();
    assert_eq!(switches, 1, "South all session");
    let estimates = r.estimates();
    assert!(estimates.iter().all(|d| *d > 0.0));
    let median = estimates[estimates.len() / 2];
    assert!((0.004..=0.009).contains(&median), "{median}");
    assert!(r.estimator.jumps() <= 1, "a seeing outlier at most");
}
