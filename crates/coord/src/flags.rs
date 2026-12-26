// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! What each exposure saw of the group (`FSKGRP`, `FSKBARR`, `FSKDIST`, `FSKDITH`, `FSKGUIDE`).
//!
//! Everything is derived from events this instance observed itself, never from comparing clocks
//! across hosts. The tracker keeps a bounded interval log of one hour.

use ferrosky_proto::Timestamp;
use ferrosky_proto::coord::{CoordKind, CoordPhase, CoordPhaseEvent};
use std::collections::VecDeque;
use std::time::Duration;
use uuid::Uuid;

/// How long intervals are kept.
const RETENTION: Duration = Duration::from_secs(3600);

/// Flags of one exposure.
#[derive(Clone, Debug, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools, reason = "one bool per header keyword")]
pub struct FrameFlags {
    /// Group name (`FSKGRP`).
    pub group: String,
    /// Id of the last barrier released before the exposure ended (`FSKBARR`).
    pub last_barrier: Option<Uuid>,
    /// A barrier was executing or settling while the shutter was open (`FSKDIST`).
    pub disturbed: bool,
    /// The leader link was up for the whole exposure (`FSKDITH`).
    pub dither_available: bool,
    /// Leader guiding was active and not lost for the whole exposure (`FSKGUIDE`).
    pub guiding_ok: bool,
}

/// A stretch of time; an open end is still going on.
#[derive(Clone, Copy, Debug)]
struct Interval {
    start: Timestamp,
    end: Option<Timestamp>,
}

impl Interval {
    fn overlaps(&self, start: Timestamp, end: Timestamp) -> bool {
        self.start < end && self.end.is_none_or(|e| e > start)
    }
}

/// Bounded interval log behind the frame flags.
#[derive(Debug)]
pub struct FlagTracker {
    group: String,
    /// Barrier windows: `executing` until `released`, with the barrier id.
    barriers: VecDeque<(Uuid, Interval)>,
    /// Released barriers with their release time.
    released: VecDeque<(Timestamp, Uuid)>,
    link_down: VecDeque<Interval>,
    guiding_off: VecDeque<Interval>,
}

impl FlagTracker {
    /// Create a tracker for `group`. The leader link counts as up and guiding as not active
    /// until [`FlagTracker::guiding`] says otherwise.
    #[must_use]
    pub fn new(group: impl Into<String>) -> Self {
        let mut guiding_off = VecDeque::new();
        guiding_off.push_back(Interval {
            start: Timestamp(jiff::Timestamp::MIN),
            end: None,
        });
        Self {
            group: group.into(),
            barriers: VecDeque::new(),
            released: VecDeque::new(),
            link_down: VecDeque::new(),
            guiding_off,
        }
    }

    /// Feed a phase event seen at `at`: `executing` opens a disturbance window, `released`
    /// closes it and becomes the last barrier.
    pub fn barrier_phase(&mut self, at: Timestamp, ev: &CoordPhaseEvent) {
        match ev.phase {
            CoordPhase::Executing => {
                if !self.barriers.iter().any(|(id, _)| *id == ev.id) {
                    self.barriers.push_back((
                        ev.id,
                        Interval {
                            start: at,
                            end: None,
                        },
                    ));
                }
            }
            CoordPhase::Released => {
                if let Some((_, interval)) = self.barriers.iter_mut().find(|(id, _)| *id == ev.id) {
                    interval.end = Some(at);
                }
                self.released.push_back((at, ev.id));
            }
            _ => {}
        }
        self.prune(at);
    }

    /// Feed a guiding notification (`guidingStarted`/`guidingRecovered` are good,
    /// `guidingStopped`/`guidingLost` are bad); other kinds are ignored.
    pub fn guiding_event(&mut self, at: Timestamp, kind: CoordKind) {
        match kind {
            CoordKind::GuidingStarted | CoordKind::GuidingRecovered => self.guiding(at, true),
            CoordKind::GuidingStopped | CoordKind::GuidingLost => self.guiding(at, false),
            _ => {}
        }
    }

    /// Set whether leader guiding is active and locked.
    pub fn guiding(&mut self, at: Timestamp, ok: bool) {
        toggle(&mut self.guiding_off, at, !ok);
        self.prune(at);
    }

    /// Set whether the leader link is up.
    pub fn leader_link(&mut self, at: Timestamp, up: bool) {
        toggle(&mut self.link_down, at, !up);
        self.prune(at);
    }

    /// The flags of an exposure that ran from `start` to `end`.
    #[must_use]
    pub fn flags(&self, start: Timestamp, end: Timestamp) -> FrameFlags {
        FrameFlags {
            group: self.group.clone(),
            last_barrier: self
                .released
                .iter()
                .rev()
                .find(|(at, _)| *at <= end)
                .map(|(_, id)| *id),
            disturbed: self.barriers.iter().any(|(_, i)| i.overlaps(start, end)),
            dither_available: !self.link_down.iter().any(|i| i.overlaps(start, end)),
            guiding_ok: !self.guiding_off.iter().any(|i| i.overlaps(start, end)),
        }
    }

    fn prune(&mut self, at: Timestamp) {
        let Some(cutoff) = at.0.checked_sub(RETENTION).ok().map(Timestamp) else {
            return;
        };
        self.barriers
            .retain(|(_, i)| i.end.is_none_or(|e| e >= cutoff));
        while self.released.front().is_some_and(|(t, _)| *t < cutoff) {
            self.released.pop_front();
        }
        for log in [&mut self.link_down, &mut self.guiding_off] {
            log.retain(|i| i.end.is_none_or(|e| e >= cutoff));
        }
    }
}

/// Open an interval at `at` when `bad` and none is open, close the open one when not `bad`.
fn toggle(log: &mut VecDeque<Interval>, at: Timestamp, bad: bool) {
    let open = log.back_mut().filter(|i| i.end.is_none());
    match (open, bad) {
        (None, true) => log.push_back(Interval {
            start: at,
            end: None,
        }),
        (Some(interval), false) => interval.end = Some(at),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ts(s: i64) -> Timestamp {
        Timestamp(jiff::Timestamp::from_second(1_800_000_000 + s).expect("timestamp"))
    }

    fn event(id: u128, phase: CoordPhase) -> CoordPhaseEvent {
        CoordPhaseEvent {
            id: Uuid::from_u128(id),
            kind: CoordKind::Dither,
            phase,
            peers: Vec::new(),
        }
    }

    fn tracker() -> FlagTracker {
        let mut t = FlagTracker::new("duo");
        t.guiding(ts(0), true);
        t
    }

    #[test]
    fn flags_mark_a_frame_overlapping_execution_as_disturbed() {
        let mut t = tracker();
        t.barrier_phase(ts(100), &event(1, CoordPhase::Executing));
        t.barrier_phase(ts(110), &event(1, CoordPhase::Released));
        // overlaps the window
        let hit = t.flags(ts(90), ts(105));
        assert!(hit.disturbed);
        assert_eq!(hit.group, "duo");
        // ended before and started after
        assert!(!t.flags(ts(50), ts(99)).disturbed);
        assert!(!t.flags(ts(110), ts(150)).disturbed);
        // last barrier is the one released before the exposure ended
        assert_eq!(
            t.flags(ts(111), ts(150)).last_barrier,
            Some(Uuid::from_u128(1))
        );
        assert_eq!(t.flags(ts(20), ts(30)).last_barrier, None);
        // a barrier still executing disturbs everything after it started
        t.barrier_phase(ts(200), &event(2, CoordPhase::Executing));
        assert!(t.flags(ts(210), ts(240)).disturbed);
    }

    #[test]
    fn flags_mark_frames_without_leader_as_no_dither() {
        let mut t = tracker();
        assert!(t.flags(ts(10), ts(20)).dither_available);
        t.leader_link(ts(30), false);
        t.leader_link(ts(60), true);
        assert!(!t.flags(ts(25), ts(35)).dither_available);
        assert!(!t.flags(ts(40), ts(50)).dither_available);
        assert!(!t.flags(ts(55), ts(70)).dither_available);
        assert!(t.flags(ts(60), ts(70)).dither_available);
        assert!(t.flags(ts(10), ts(30)).dither_available);
    }

    #[test]
    fn guiding_lost_clears_guiding_ok() {
        let mut t = FlagTracker::new("duo");
        // guiding was never reported active
        assert!(!t.flags(ts(1), ts(2)).guiding_ok);
        t.guiding_event(ts(10), CoordKind::GuidingStarted);
        assert!(t.flags(ts(11), ts(20)).guiding_ok);
        t.guiding_event(ts(30), CoordKind::GuidingLost);
        t.guiding_event(ts(40), CoordKind::GuidingRecovered);
        assert!(!t.flags(ts(25), ts(35)).guiding_ok);
        assert!(!t.flags(ts(35), ts(45)).guiding_ok);
        assert!(t.flags(ts(40), ts(50)).guiding_ok);
    }

    #[test]
    fn the_log_stays_bounded() {
        let mut t = tracker();
        for i in 0..2000_i64 {
            t.leader_link(ts(i * 10), false);
            t.leader_link(ts(i * 10 + 5), true);
            t.barrier_phase(
                ts(i * 10),
                &event(u128::try_from(i).expect("id"), CoordPhase::Executing),
            );
            t.barrier_phase(
                ts(i * 10 + 5),
                &event(u128::try_from(i).expect("id"), CoordPhase::Released),
            );
        }
        assert!(t.link_down.len() <= 400);
        assert!(t.barriers.len() <= 400);
        assert!(t.released.len() <= 400);
    }
}
