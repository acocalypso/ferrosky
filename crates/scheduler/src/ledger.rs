// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The append-only progress ledger: frame bookings, grades and cadence pointers, replayed from
//! JSON lines into an in-memory state.

use std::collections::HashMap;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::model::Project;

/// Quality measurements of one frame; every value is optional.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FrameMetrics {
    /// Detected stars.
    #[serde(default)]
    pub star_count: Option<f64>,
    /// Half-flux radius in pixels.
    #[serde(default)]
    pub hfr_px: Option<f64>,
    /// Full width at half maximum in pixels.
    #[serde(default)]
    pub fwhm_px: Option<f64>,
    /// Star eccentricity.
    #[serde(default)]
    pub eccentricity: Option<f64>,
    /// Guide RMS in arcseconds.
    #[serde(default)]
    pub guide_rms_arcsec: Option<f64>,
}

/// Why a frame was rejected.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum GradeReason {
    /// Guide RMS above the limit.
    GuideRms,
    /// Star count outside the window.
    StarCount,
    /// HFR outside the window.
    Hfr,
    /// FWHM outside the window.
    Fwhm,
    /// Eccentricity outside the window.
    Eccentricity,
    /// Rejected by hand.
    Manual,
}

/// Grade of a frame.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Grade {
    /// Not graded yet.
    Pending,
    /// Counts towards the goal.
    Accepted,
    /// Does not count.
    Rejected {
        /// All reasons that applied.
        reasons: Vec<GradeReason>,
    },
}

/// One booked frame.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FrameEntry {
    /// Image id of the saved frame.
    pub image_id: Uuid,
    /// Target the frame was taken for.
    pub target_id: Uuid,
    /// Goal the frame was taken for.
    pub goal_id: Uuid,
    /// Capture time.
    pub captured_at: Timestamp,
    /// Filter.
    #[serde(default)]
    pub filter: Option<String>,
    /// Exposure length in seconds.
    pub exposure_s: f64,
    /// Gain.
    #[serde(default)]
    pub gain: Option<i32>,
    /// Offset.
    #[serde(default)]
    pub offset: Option<i32>,
    /// Binning.
    pub binning: u32,
    /// Measurements.
    #[serde(default)]
    pub metrics: FrameMetrics,
    /// Current grade.
    pub grade: Grade,
    /// The grade was set by hand and is final.
    #[serde(default)]
    pub manual: bool,
    /// File name of the saved frame.
    #[serde(default)]
    pub file_name: Option<String>,
}

/// One line of a ledger file.
#[allow(
    clippy::large_enum_variant,
    reason = "lines are short lived and boxing would leak into the wire type"
)]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum LedgerLine {
    /// A frame was booked.
    Booked(FrameEntry),
    /// A frame's grade changed.
    Graded {
        /// The frame.
        image_id: Uuid,
        /// Its new grade.
        grade: Grade,
        /// Set by hand.
        manual: bool,
    },
    /// The exposure cadence pointer of a target moved.
    Cadence {
        /// The target.
        target_id: Uuid,
        /// The goal the pointer rests on.
        goal_id: Uuid,
        /// Frames already taken at this position.
        position: u32,
    },
}

/// Progress of one goal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct GoalProgress {
    /// The goal.
    pub goal_id: Uuid,
    /// Frames wanted.
    pub wanted: u32,
    /// Frames booked, whatever their grade.
    pub acquired: u32,
    /// Accepted frames.
    pub accepted: u32,
    /// Rejected frames.
    pub rejected: u32,
    /// Frames waiting for a grade.
    pub pending: u32,
    /// The goal needs no more frames.
    pub complete: bool,
}

/// Progress of one target.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TargetProgress {
    /// The target.
    pub target_id: Uuid,
    /// Progress per goal, in goal order.
    pub goals: Vec<GoalProgress>,
    /// Integration-time based completion over the enabled goals, 0 to 100.
    pub percent: f64,
}

/// Replayed ledger state of one project.
#[derive(Clone, Debug, Default)]
pub struct Ledger {
    frames: Vec<FrameEntry>,
    index: HashMap<Uuid, usize>,
    cadence: HashMap<Uuid, (Uuid, u32)>,
    lines: usize,
}

fn same_exposure(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-6
}

impl Ledger {
    /// An empty ledger.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether replaying `line` would change the state.
    #[must_use]
    pub fn accepts(&self, line: &LedgerLine) -> bool {
        match line {
            LedgerLine::Booked(entry) => !self.index.contains_key(&entry.image_id),
            LedgerLine::Graded { image_id, .. } => self.index.contains_key(image_id),
            LedgerLine::Cadence { .. } => true,
        }
    }

    /// Apply one line; returns whether it changed the state. Counts towards the file line total.
    pub fn apply(&mut self, line: LedgerLine) -> bool {
        self.lines += 1;
        match line {
            LedgerLine::Booked(entry) => self.insert(entry),
            LedgerLine::Graded {
                image_id,
                grade,
                manual,
            } => self.set_grade(image_id, grade, manual),
            LedgerLine::Cadence {
                target_id,
                goal_id,
                position,
            } => {
                self.cadence.insert(target_id, (goal_id, position));
                true
            }
        }
    }

    /// Book a frame; `false` when its image id is already known.
    pub fn book(&mut self, entry: FrameEntry) -> bool {
        self.apply(LedgerLine::Booked(entry))
    }

    fn insert(&mut self, entry: FrameEntry) -> bool {
        if self.index.contains_key(&entry.image_id) {
            return false;
        }
        self.index.insert(entry.image_id, self.frames.len());
        self.frames.push(entry);
        true
    }

    fn set_grade(&mut self, image_id: Uuid, grade: Grade, manual: bool) -> bool {
        let Some(&at) = self.index.get(&image_id) else {
            return false;
        };
        let entry = &mut self.frames[at];
        entry.grade = grade;
        entry.manual = manual;
        true
    }

    /// Change the grade of a frame; `None` when the image id is unknown.
    pub fn grade(&mut self, image_id: Uuid, grade: Grade, manual: bool) -> Option<&FrameEntry> {
        if !self.apply(LedgerLine::Graded {
            image_id,
            grade,
            manual,
        }) {
            return None;
        }
        self.index.get(&image_id).map(|&at| &self.frames[at])
    }

    /// All frames in booking order.
    #[must_use]
    pub fn frames(&self) -> &[FrameEntry] {
        &self.frames
    }

    /// The frame with this image id.
    #[must_use]
    pub fn frame(&self, image_id: Uuid) -> Option<&FrameEntry> {
        self.index.get(&image_id).map(|&at| &self.frames[at])
    }

    /// Lines in the ledger file, live and dead.
    #[must_use]
    pub const fn line_count(&self) -> usize {
        self.lines
    }

    /// Lines a compacted file would hold: one per frame and one per cadence pointer.
    #[must_use]
    pub fn live_line_count(&self) -> usize {
        self.frames.len() + self.cadence.len()
    }

    /// The lines of a compacted file; replaying them rebuilds the same state.
    #[must_use]
    pub fn compacted_lines(&self) -> Vec<LedgerLine> {
        let mut lines: Vec<LedgerLine> = self
            .frames
            .iter()
            .cloned()
            .map(LedgerLine::Booked)
            .collect();
        let mut cadence: Vec<_> = self.cadence.iter().collect();
        cadence.sort_by_key(|(target, _)| **target);
        lines.extend(
            cadence
                .into_iter()
                .map(|(target, (goal, position))| LedgerLine::Cadence {
                    target_id: *target,
                    goal_id: *goal,
                    position: *position,
                }),
        );
        lines
    }

    /// Count a ledger line that could not be decoded; it is dead weight until compaction.
    pub fn skip_line(&mut self) {
        self.lines += 1;
    }

    /// Mark the file as rewritten with exactly the compacted lines.
    pub fn mark_compacted(&mut self) {
        self.lines = self.live_line_count();
    }

    /// Progress of every target of `project`. Frames of goals that no longer exist are ignored.
    ///
    /// Without grading a goal is complete at `ceil(wanted * throttle / 100)` booked frames; with
    /// grading at `accepted >= wanted`. With delayed grading pending frames count provisionally.
    #[must_use]
    pub fn progress(&self, project: &Project, throttle_percent: u32) -> Vec<TargetProgress> {
        let rules = &project.grading;
        let provisional = rules.enabled && rules.delay_percent > 0;
        let mut counts: HashMap<(Uuid, Uuid), [u32; 4]> = HashMap::new();
        for frame in &self.frames {
            let slot = counts.entry((frame.target_id, frame.goal_id)).or_default();
            slot[0] += 1;
            match frame.grade {
                Grade::Accepted => slot[1] += 1,
                Grade::Rejected { .. } => slot[2] += 1,
                Grade::Pending => slot[3] += 1,
            }
        }
        project
            .targets
            .iter()
            .map(|target| {
                let mut done_s = 0.0;
                let mut wanted_s = 0.0;
                let goals = target
                    .goals
                    .iter()
                    .map(|goal| {
                        let [acquired, accepted, rejected, pending] = counts
                            .get(&(target.id, goal.id))
                            .copied()
                            .unwrap_or_default();
                        let effective = if rules.enabled {
                            accepted + if provisional { pending } else { 0 }
                        } else {
                            acquired - rejected.min(acquired)
                        };
                        let needed = if rules.enabled {
                            goal.wanted
                        } else {
                            let throttled = u64::from(goal.wanted) * u64::from(throttle_percent);
                            u32::try_from(throttled.div_ceil(100)).unwrap_or(u32::MAX)
                        };
                        if goal.enabled {
                            done_s += f64::from(effective.min(goal.wanted)) * goal.exposure_s;
                            wanted_s += f64::from(goal.wanted) * goal.exposure_s;
                        }
                        GoalProgress {
                            goal_id: goal.id,
                            wanted: goal.wanted,
                            acquired,
                            accepted,
                            rejected,
                            pending,
                            complete: effective >= needed,
                        }
                    })
                    .collect();
                TargetProgress {
                    target_id: target.id,
                    goals,
                    percent: if wanted_s > 0.0 {
                        100.0 * done_s / wanted_s
                    } else {
                        0.0
                    },
                }
            })
            .collect()
    }

    /// Metrics of the last `n` accepted frames with the same target, filter, exposure, gain,
    /// offset and binning as `like`, excluding `like` itself.
    #[must_use]
    pub fn population(&self, like: &FrameEntry, n: usize) -> Vec<FrameMetrics> {
        let mut found: Vec<FrameMetrics> = self
            .frames
            .iter()
            .rev()
            .filter(|f| {
                f.image_id != like.image_id
                    && f.grade == Grade::Accepted
                    && f.target_id == like.target_id
                    && f.filter == like.filter
                    && same_exposure(f.exposure_s, like.exposure_s)
                    && f.gain == like.gain
                    && f.offset == like.offset
                    && f.binning == like.binning
            })
            .take(n)
            .map(|f| f.metrics)
            .collect();
        found.reverse();
        found
    }

    /// Image ids of the pending frames of a goal, in booking order.
    #[must_use]
    pub fn pending(&self, goal: Uuid) -> Vec<Uuid> {
        self.frames
            .iter()
            .filter(|f| f.goal_id == goal && f.grade == Grade::Pending)
            .map(|f| f.image_id)
            .collect()
    }

    /// The cadence pointer of a target: goal id and frames taken at that position.
    #[must_use]
    pub fn cadence(&self, target: Uuid) -> Option<(Uuid, u32)> {
        self.cadence.get(&target).copied()
    }
}

#[cfg(test)]
pub(crate) mod tests;
