// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The scoring rules and the deterministic tie-break.

use jiff::Timestamp;

use super::filters::{Candidate, Status};
use super::select::{choose, descending};
use super::{ScoreRow, Snapshot};
use crate::sky::SIDEREAL_DAY_S;

/// Hour-angle distance at which the meridian-window rule reaches zero.
const MERIDIAN_SCALE_S: f64 = 6.0 * 3600.0;

fn seconds_between(a: Timestamp, b: Timestamp) -> f64 {
    a.duration_since(b).as_secs_f64()
}

fn window_end(candidate: &Candidate<'_>) -> Timestamp {
    match candidate.status {
        Status::Ready { window_end } => window_end,
        Status::Later { at } => at,
    }
}

/// Weight of a rule, and whether it is evaluated at all.
fn rule(weight: u32, evaluate: impl FnOnce() -> f64) -> f64 {
    if weight == 0 {
        0.0
    } else {
        evaluate().clamp(0.0, 1.0)
    }
}

fn score(snapshot: &Snapshot<'_>, candidate: &Candidate<'_>) -> ScoreRow {
    let weights = candidate
        .project
        .weights
        .unwrap_or(snapshot.settings.weights);
    let now = snapshot.now;
    let night = &snapshot.night.night;
    let priority = rule(weights.priority, || {
        let n = snapshot.projects.len();
        if n <= 1 {
            1.0
        } else {
            (n - 1 - candidate.index.min(n - 1)) as f64 / (n - 1) as f64
        }
    });
    let percent_complete = rule(weights.percent_complete, || candidate.percent());
    let setting_soonest = rule(weights.setting_soonest, || {
        let length = seconds_between(night.end, night.start);
        if length <= 0.0 {
            0.0
        } else {
            1.0 - seconds_between(window_end(candidate), night.start) / length
        }
    });
    let meridian_window = rule(weights.meridian_window, || {
        candidate.windows.transit.map_or(0.0, |transit| {
            let offset = seconds_between(now, transit).rem_euclid(SIDEREAL_DAY_S);
            let distance = offset.min(SIDEREAL_DAY_S - offset);
            1.0 - distance / MERIDIAN_SCALE_S
        })
    });
    let stickiness = rule(weights.stickiness, || {
        let same = snapshot
            .previous
            .is_some_and(|visit| visit.target_id == candidate.target.id);
        if same { 1.0 } else { 0.0 }
    });
    let moon_tolerance = rule(weights.moon_tolerance, || {
        if snapshot.night.moon_up.contains(now) {
            choose(snapshot, candidate, window_end(candidate))
                .map_or(0.0, |goal| 1.0 - goal.moon_tolerance())
        } else {
            0.0
        }
    });
    let parts = [
        (weights.priority, priority),
        (weights.percent_complete, percent_complete),
        (weights.setting_soonest, setting_soonest),
        (weights.meridian_window, meridian_window),
        (weights.stickiness, stickiness),
        (weights.moon_tolerance, moon_tolerance),
    ];
    let sum: u32 = parts.iter().map(|(weight, _)| weight).sum();
    let total = if sum == 0 {
        0.0
    } else {
        parts
            .iter()
            .map(|(weight, value)| f64::from(*weight) * value)
            .sum::<f64>()
            / f64::from(sum)
    };
    ScoreRow {
        target_id: candidate.target.id,
        total,
        priority,
        percent_complete,
        setting_soonest,
        meridian_window,
        stickiness,
        moon_tolerance,
        tie_rank: 0,
    }
}

/// Totals equal to nine decimals tie.
fn rounded(total: f64) -> f64 {
    (total * 1e9).round()
}

/// Score every ready target and order them: higher total, lower project rank, higher percent
/// complete, earlier end of tonight's window, lower target UUID. Returns the rows by tie rank
/// and the candidate indexes in the same order.
pub(crate) fn rank(
    snapshot: &Snapshot<'_>,
    ready: &[Candidate<'_>],
) -> (Vec<ScoreRow>, Vec<usize>) {
    let rows: Vec<ScoreRow> = ready.iter().map(|c| score(snapshot, c)).collect();
    let mut order: Vec<usize> = (0..ready.len()).collect();
    order.sort_by(|&a, &b| {
        let (ca, cb) = (&ready[a], &ready[b]);
        descending(rounded(rows[a].total), rounded(rows[b].total))
            .then(ca.project.rank.cmp(&cb.project.rank))
            .then(descending(ca.percent(), cb.percent()))
            .then(window_end(ca).cmp(&window_end(cb)))
            .then(ca.target.id.cmp(&cb.target.id))
    });
    let mut sorted = Vec::with_capacity(rows.len());
    for (position, &index) in order.iter().enumerate() {
        let mut row = rows[index].clone();
        row.tie_rank = u32::try_from(position).unwrap_or(u32::MAX);
        sorted.push(row);
    }
    (sorted, order)
}
