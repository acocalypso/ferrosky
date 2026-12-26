// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The leader's mount-motion log: barrier windows plus observed slews and pulse guiding.

use ferrosky_proto::Timestamp;
use ferrosky_proto::coord::{CoordPhase, CoordPhaseEvent, MotionCause, MotionWindowDto};
use std::collections::{HashMap, VecDeque};
use uuid::Uuid;

/// Closed windows kept in memory.
const CAPACITY: usize = 512;

/// Closed motion windows and the ones still open.
#[derive(Debug, Default)]
pub(super) struct MotionLog {
    windows: VecDeque<MotionWindowDto>,
    barriers: HashMap<Uuid, Timestamp>,
    slew: Option<Timestamp>,
    pulse: Option<Timestamp>,
}

impl MotionLog {
    /// A barrier changed phase: `executing` opens its window, every end closes it.
    pub(super) fn barrier_phase(&mut self, at: Timestamp, ev: &CoordPhaseEvent) {
        match ev.phase {
            CoordPhase::Executing => {
                self.barriers.entry(ev.id).or_insert(at);
            }
            CoordPhase::Released | CoordPhase::Failed | CoordPhase::Cancelled => {
                if let Some(from) = self.barriers.remove(&ev.id) {
                    self.push(MotionWindowDto {
                        from,
                        to: at,
                        cause: MotionCause::Barrier,
                        request_id: Some(ev.id),
                    });
                }
            }
            _ => {}
        }
    }

    /// The mount status changed.
    pub(super) fn mount(&mut self, at: Timestamp, slewing: bool, pulse_guiding: bool) {
        if let Some(window) = track(&mut self.slew, slewing, at, MotionCause::Slew) {
            self.push(window);
        }
        if let Some(window) = track(&mut self.pulse, pulse_guiding, at, MotionCause::PulseGuide) {
            self.push(window);
        }
    }

    /// The newest `limit` closed windows, oldest first.
    pub(super) fn windows(&self, limit: usize) -> Vec<MotionWindowDto> {
        let skip = self.windows.len().saturating_sub(limit);
        self.windows.iter().skip(skip).cloned().collect()
    }

    fn push(&mut self, window: MotionWindowDto) {
        self.windows.push_back(window);
        while self.windows.len() > CAPACITY {
            self.windows.pop_front();
        }
    }
}

/// Open or close the window of one motion cause; a closed window is returned.
fn track(
    open: &mut Option<Timestamp>,
    active: bool,
    at: Timestamp,
    cause: MotionCause,
) -> Option<MotionWindowDto> {
    match (*open, active) {
        (None, true) => {
            *open = Some(at);
            None
        }
        (Some(from), false) => {
            *open = None;
            Some(MotionWindowDto {
                from,
                to: at,
                cause,
                request_id: None,
            })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrosky_proto::coord::CoordKind;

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

    #[test]
    fn barrier_and_mount_windows_close_in_order() {
        let mut log = MotionLog::default();
        log.barrier_phase(ts(0), &event(1, CoordPhase::Preparing));
        log.barrier_phase(ts(2), &event(1, CoordPhase::Executing));
        log.mount(ts(3), true, false);
        log.mount(ts(5), false, true);
        log.barrier_phase(ts(8), &event(1, CoordPhase::Released));
        log.mount(ts(9), false, false);
        let windows = log.windows(10);
        assert_eq!(windows.len(), 3);
        assert_eq!(windows[0].cause, MotionCause::Slew);
        assert_eq!((windows[0].from, windows[0].to), (ts(3), ts(5)));
        assert_eq!(windows[1].cause, MotionCause::Barrier);
        assert_eq!(windows[1].request_id, Some(Uuid::from_u128(1)));
        assert_eq!((windows[1].from, windows[1].to), (ts(2), ts(8)));
        assert_eq!(windows[2].cause, MotionCause::PulseGuide);
        assert_eq!(log.windows(1).len(), 1);
    }
}
