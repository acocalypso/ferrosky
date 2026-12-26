// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Guiding/Guider.Rotator.cs

//! A rotator that turns the guide camera (`GuiderSettings::rotator_turns_guide_camera`, an
//! off-axis guider behind the rotator; port of `Guider.Rotator.cs`). After a rotation the guide
//! camera looks at another piece of sky, so the guide star is gone, and the frames taken while it
//! turns are smeared. Guiding waits for the rotator to stop and starts again with a new star;
//! `adjust_calibration` turns the calibration when guiding starts.

use std::time::Duration;

use super::coach::CoachInterruptReason;
use super::{Guider, GuiderInner, duration_ticks, ticks_between};
use crate::calibration::adjuster::{self, CalibrationAdjustment, RotatorGuideCamera};
use crate::calibration::mount_transform;
use crate::core::clock::Time;
use crate::core::hardware::MountSnapshot;
use crate::guiding::guide_errors::GuideErrorCode;

/// The rotator state of the guider (fields of `Guider.Rotator.cs`).
#[derive(Debug, Default)]
pub(crate) struct RotatorState {
    // the rotator angle the current star was selected at, None when unknown
    star_angle: Option<f64>,
    // guide frames in a row in which a running guide saw the rotator's angle turn
    turn_frames: i32,
    // since when a start waits for the rotator. A wait that ran out ignores the flag that kept it
    // (the driver's moving state, or the angle's recent change) until that flag clears, also for
    // later starts; the other one still counts
    pub(super) wait_since: Option<Time>,
    moving_ignored: bool,
    turning_ignored: bool,
    // the run was stopped for the rotator (the wait says so), and the rotator move a new star was
    // selected for: told together with the turned calibration, so that one rotation gives one
    // message
    stopped_run: bool,
    new_star_after_rotation: Option<(f64, f64)>,
}

impl Guider {
    /// A rotator that keeps reporting moving or turning for longer than this no longer holds
    /// guiding back.
    pub const ROTATOR_WAIT_LIMIT: Duration = Duration::from_mins(2);

    /// The largest rotator turn since the star was selected that keeps the star (degrees), as for
    /// the calibration.
    pub const ROTATOR_TURN_TOLERANCE_DEG: f64 = adjuster::ROTATOR_TOLERANCE_DEG;

    /// Guide frames in a row that must see the rotator's angle turn before a running guide stops
    /// for it, so that a jittering readout does not stop it. The driver's moving state stops it
    /// at the first frame.
    pub const ROTATOR_TURN_FRAMES_TO_STOP: i32 = 2;
}

impl GuiderInner {
    fn rotator_turns_guide_camera(&self) -> bool {
        self.settings.rotator_turns_guide_camera != RotatorGuideCamera::No
    }

    /// The star (or lock position) was chosen in this snapshot's field; an unreadable angle keeps
    /// the last one.
    pub(super) fn note_star_rotator_angle(&mut self, snapshot: &MountSnapshot) {
        self.rotator.turn_frames = 0;
        if let Some(angle) = snapshot.rotator_angle_deg {
            self.rotator.star_angle = Some(angle);
        }
    }

    /// The rotator turned the guide camera since the star was selected (the shorter way round).
    fn rotator_turn_since_selection(&self, snapshot: &MountSnapshot) -> Option<f64> {
        if !self.rotator_turns_guide_camera() {
            return None;
        }
        let (Some(now), Some(then)) = (snapshot.rotator_angle_deg, self.rotator.star_angle) else {
            return None;
        };

        let turn = mount_transform::norm(now - then, -180.0, 180.0);
        (turn.abs() > Guider::ROTATOR_TURN_TOLERANCE_DEG).then_some(turn)
    }

    /// The rotator moves or turns, as far as the wait still counts its flags.
    fn rotator_busy(&mut self, snapshot: &MountSnapshot) -> bool {
        if !snapshot.rotator_moving {
            self.rotator.moving_ignored = false;
        }

        if !snapshot.rotator_turning {
            self.rotator.turning_ignored = false;
        }

        (snapshot.rotator_moving && !self.rotator.moving_ignored)
            || (snapshot.rotator_turning && !self.rotator.turning_ignored)
    }

    /// A running guide stops for the rotator: at once when the driver reports it moving, for a
    /// turn since the star was selected only when it shows on enough frames in a row. While a
    /// wait gave up on an angle that kept changing (a slow creep), the turn does not stop the run
    /// either; once the angle holds, it does.
    fn rotator_stops_run(&mut self, snapshot: &MountSnapshot, resume: bool) -> bool {
        // also clears the flags a wait gave up on, once they cleared
        self.rotator_busy(snapshot);

        if snapshot.rotator_moving && !self.rotator.moving_ignored {
            return true;
        }

        if self.rotator.turning_ignored || self.rotator_turn_since_selection(snapshot).is_none() {
            self.rotator.turn_frames = 0;
            return false;
        }

        if resume {
            return true;
        }

        self.rotator.turn_frames += 1;
        self.rotator.turn_frames >= Guider::ROTATOR_TURN_FRAMES_TO_STOP
    }

    /// A start is due (`looping_frame`): false while the rotator that turns the guide camera
    /// still moves, so no star is selected in a smeared frame. Gives up after
    /// [`Guider::ROTATOR_WAIT_LIMIT`]. When the rotator turned since the star was selected, a new
    /// star is selected first.
    pub(super) fn rotator_allows_start(&mut self, snapshot: &MountSnapshot, now: Time) -> bool {
        if !self.rotator_turns_guide_camera() {
            return true;
        }

        if self.rotator_busy(snapshot) {
            let Some(since) = self.rotator.wait_since else {
                self.rotator.wait_since = Some(now);
                let detail = if self.rotator.stopped_run {
                    "Guiding stopped while the rotator turns; it starts again once the rotator has stopped"
                } else {
                    "Waiting for the rotator to stop before guiding starts"
                };
                self.alert(
                    GuideErrorCode::RotatorTurnedGuideCamera,
                    Some(detail.to_owned()),
                );
                self.rotator.stopped_run = false;
                return false;
            };

            if ticks_between(now, since) < duration_ticks(Guider::ROTATOR_WAIT_LIMIT) {
                return false;
            }

            self.rotator.moving_ignored = snapshot.rotator_moving;
            self.rotator.turning_ignored = snapshot.rotator_turning;
            let minutes = Guider::ROTATOR_WAIT_LIMIT.as_secs() / 60;
            let detail = if snapshot.rotator_moving {
                format!(
                    "The rotator still reports moving after {minutes} minutes; guiding starts anyway"
                )
            } else {
                format!(
                    "The rotator angle still changes after {minutes} minutes; guiding starts anyway"
                )
            };
            self.alert(GuideErrorCode::RotatorTurnedGuideCamera, Some(detail));
        }

        self.rotator.wait_since = None;
        self.rotator.stopped_run = false;

        if self.rotator_turn_since_selection(snapshot).is_some()
            && let (Some(from), Some(to)) = (self.rotator.star_angle, snapshot.rotator_angle_deg)
        {
            self.rotator.new_star_after_rotation = Some((from, to));
            if !self.auto_select_requested {
                self.request_auto_select();
            }
        }

        true
    }

    /// While guiding or calibrating (not paused): the rotator that turns the guide camera started
    /// moving or turned. The run stops and starts again, which waits for the rotator and selects
    /// a new star. A pending start or dither settles on the new star, and a calibration that was
    /// asked for is made again. After a meridian flip the flip time stays. Per guide frame a turn
    /// of the angle counts only on [`Guider::ROTATOR_TURN_FRAMES_TO_STOP`] frames in a row;
    /// `resume` (a single check after a pause) counts it at once.
    pub(super) fn restart_if_rotator_turned(
        &mut self,
        snapshot: &MountSnapshot,
        resume: bool,
    ) -> bool {
        if !self.rotator_turns_guide_camera() {
            return false;
        }

        if !self.rotator_stops_run(snapshot, resume) {
            return false;
        }

        self.rotator.turn_frames = 0;

        if self.calibration_process.is_some() {
            // the old calibration is still kept: without this the restart would guide with it,
            // turned
            self.force_calibration = true;
        }

        self.rotator.stopped_run = true;
        self.interrupt_coach_on_loop(CoachInterruptReason::Guiding);
        self.stop_run_core();
        self.start_guiding_requested = true;

        // the star may have been lost already (the rotation smeared it): a start with no star
        // selects one
        if !self.tracker.is_locked() {
            self.request_auto_select();
        }

        true
    }

    /// The calibration was turned for a rotator move (`adjust_calibration`), with a new star when
    /// one was selected for it.
    pub(super) fn alert_rotator_turn(&mut self, adj: &CalibrationAdjustment) {
        let Some(turn) = adj.rotator_turn else {
            return;
        };

        let what = if self.rotator.new_star_after_rotation.is_some() {
            "new guide star selected, calibration"
        } else {
            "calibration"
        };
        self.rotator.new_star_after_rotation = None;
        self.alert(
            GuideErrorCode::RotatorTurnedGuideCamera,
            Some(format!(
                "Rotator moved from {:.1}° to {:.1}°: {what} turned by {:+.1}°",
                turn.from_deg, turn.to_deg, turn.calibration_turn_deg
            )),
        );
    }

    /// A new star was selected after a rotation, and no calibration was turned for it.
    pub(super) fn alert_new_star_after_rotation(&mut self) {
        let Some((from, to)) = self.rotator.new_star_after_rotation.take() else {
            return;
        };

        self.alert(
            GuideErrorCode::RotatorTurnedGuideCamera,
            Some(format!(
                "Rotator moved from {from:.1}° to {to:.1}°: new guide star selected"
            )),
        );
    }

    /// A start that was asked for: the wait for the rotator begins afresh. A flag the last wait
    /// gave up on stays ignored until it clears, so a driver stuck at moving does not hold back
    /// every start for the full wait.
    pub(super) fn reset_rotator_wait(&mut self) {
        self.rotator.wait_since = None;
        self.rotator.turn_frames = 0;
        self.rotator.stopped_run = false;
        self.rotator.new_star_after_rotation = None;
    }
}
