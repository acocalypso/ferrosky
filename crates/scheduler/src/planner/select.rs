// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Exposure selection within one target: batch, cycle with a persisted pointer, or the most
//! Moon-tolerant goal first while the Moon is up.

use std::cmp::Ordering;

use jiff::Timestamp;
use uuid::Uuid;

use super::Snapshot;
use super::filters::{Candidate, Work};
use crate::model::{ExposureGoal, ExposureOrder};

/// The cadence pointer after a frame for `goal` was booked: the same goal counts up, another
/// goal starts at one.
#[must_use]
pub fn next_cadence(pointer: Option<(Uuid, u32)>, goal: Uuid) -> (Uuid, u32) {
    match pointer {
        Some((current, taken)) if current == goal => (goal, taken.saturating_add(1)),
        _ => (goal, 1),
    }
}

/// The goal of the next exposure: among the work goals whose window contains `now` and whose
/// exposure ends before `limit`, by the project's exposure order.
pub(crate) fn choose<'a>(
    snapshot: &Snapshot<'_>,
    candidate: &Candidate<'a>,
    limit: Timestamp,
) -> Option<&'a ExposureGoal> {
    let now = snapshot.now;
    let open: Vec<&Work<'a>> = candidate
        .work
        .iter()
        .filter(|work| candidate.exposable(work, now, Some(limit)))
        .collect();
    let first = open.first()?;
    let chosen = match candidate.project.exposure_order {
        ExposureOrder::Batch
        | ExposureOrder::Cycle {
            frames_per_switch: 0,
        } => first.goal,
        ExposureOrder::Cycle { frames_per_switch } => cycle(
            candidate,
            &open,
            snapshot.cadence.get(&candidate.target.id).copied(),
            frames_per_switch,
        ),
        ExposureOrder::MoonTolerantFirst => {
            if snapshot.night.moon_up.contains(now) {
                open.iter()
                    .min_by(|a, b| {
                        a.goal
                            .moon_tolerance()
                            .total_cmp(&b.goal.moon_tolerance())
                            .then(a.fraction.total_cmp(&b.fraction))
                            .then(a.goal.id.cmp(&b.goal.id))
                    })
                    .map_or(first.goal, |work| work.goal)
            } else {
                first.goal
            }
        }
    };
    Some(chosen)
}

/// Cycle order: stay on the pointer's goal for `per_switch` frames, then move to the next open
/// goal in goal order (wrapping); a closed pointer goal also moves on.
fn cycle<'a>(
    candidate: &Candidate<'a>,
    open: &[&Work<'a>],
    pointer: Option<(Uuid, u32)>,
    per_switch: u32,
) -> &'a ExposureGoal {
    let Some((goal, taken)) = pointer else {
        return open[0].goal;
    };
    let goals = &candidate.target.goals;
    let Some(at) = goals.iter().position(|g| g.id == goal) else {
        return open[0].goal;
    };
    let is_open = |id: Uuid| open.iter().any(|work| work.goal.id == id);
    if taken < per_switch && is_open(goal) {
        return &goals[at];
    }
    let count = goals.len();
    (1..=count)
        .map(|step| &goals[(at + step) % count])
        .find(|g| is_open(g.id))
        .unwrap_or(open[0].goal)
}

/// Order of two floats where a larger value comes first.
pub(crate) fn descending(a: f64, b: f64) -> Ordering {
    b.total_cmp(&a)
}
