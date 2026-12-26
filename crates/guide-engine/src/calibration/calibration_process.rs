// SPDX-License-Identifier: MPL-2.0 AND BSD-3-Clause
// Copyright (c) 2006-2010 Craig Stark
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Calibration/CalibrationProcess.cs (PHD2 src/scope.cpp a6c02722)

//! Port of `Calibration/CalibrationProcess.cs` (PHD2 `BeginCalibration`,
//! `UpdateCalibrationState`): the host-agnostic calibration state machine.
//!
//! Call [`CalibrationProcess::begin`] with the current star position, then
//! [`CalibrationProcess::update`] once per guide frame with the measured star position (invalid
//! when the star was lost) and issue the returned pulses.

use std::collections::BTreeSet;
use std::f64::consts::PI;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::calibration_data::{CalibrationData, CalibrationPoint, DecTakeUpPoint, GuideParity};
use super::mount_transform::{MountTransform, norm, norm_angle, phd_angle_between, radians};
use super::sanity_checker::{self, CalibrationIssueType, CalibrationSanityResult};
use super::step_calculator::{self, CalibrationStepCheck};
use crate::core::clock::{Clock, SystemClock};
use crate::core::directions::{DecGuideMode, GuideDirection};
use crate::core::guide_point::GuidePoint;
use crate::core::hardware::MountSnapshot;
use crate::core::optics::GuideOptics;
use crate::core::pulse_command::PulseCommand;

/// Calibration state (PHD2 `CALIBRATION_STATE` plus `Failed`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum CalibrationState {
    /// Not started.
    #[default]
    Cleared,
    /// West leg.
    GoWest,
    /// East return.
    GoEast,
    /// Clearing the Dec backlash with North pulses.
    ClearBacklash,
    /// North leg.
    GoNorth,
    /// South return.
    GoSouth,
    /// Nudging south to the start.
    NudgeSouth,
    /// Done.
    Complete,
    /// Failed.
    Failed,
}

/// Stable calibration failure codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum CalibrationErrorCode {
    /// No error.
    #[default]
    None,
    /// `begin` without a valid star/lock position.
    InvalidLockPosition,
    /// "RA Calibration Failed: star did not move enough".
    RaStarDidNotMove,
    /// "Backlash Clearing Failed: star did not move enough".
    BacklashClearingFailed,
    /// "DEC Calibration Failed: star did not move enough".
    DecStarDidNotMove,
}

/// Misuse of the state machine (C# `InvalidOperationException`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CalibrationProcessError {
    /// `begin` was called twice.
    #[error("Calibration already started")]
    AlreadyStarted,
    /// `update` was called when no calibration is running.
    #[error("Calibration is not running (state {0:?})")]
    NotRunning(CalibrationState),
}

/// Calibration settings (PHD2 per-mount profile values).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools, reason = "1:1 port of the C# record")]
pub struct CalibrationSettings {
    /// Calibration pulse duration, ms (PHD2 `CalibrationDuration`, default 750).
    pub step_ms: i32,
    /// Calibration distance, px (PHD2 `CalibrationDistance`, default 25).
    pub distance_px: i32,
    /// Largest RA pulse, ms (default 2500).
    pub max_ra_duration_ms: i32,
    /// Largest Dec pulse, ms (default 2500).
    pub max_dec_duration_ms: i32,
    /// PHD2 fast recenter (on by default): return moves use the largest pulse that keeps the star
    /// in the search region.
    pub fast_recenter: bool,
    /// PHD2 `Guider::GetMaxMovePixels` = search region, px (default 15).
    pub max_move_pixels: i32,
    /// PHD2 `AssumeOrthogonal`: force `y_angle` to `x_angle ± 90°`.
    pub assume_orthogonal: bool,
    /// Dec guide mode; [`DecGuideMode::Off`] calibrates RA only (default `Auto`).
    pub dec_guide_mode: DecGuideMode,
    /// True when corrections go through an ST4 port (PHD2 `!CanPulseGuide`): enables the
    /// East-return advisory.
    pub is_st4: bool,
    /// PHD2 `UseDecComp`, used by the sanity check (default true).
    pub dec_compensation_enabled: bool,
    /// Run `CheckCalibrationDuration` at Begin (PHD2 always does; default true).
    pub recompute_step_size: bool,
    /// Sanity issue types the user does not want alerts for.
    pub suppressed_issues: Option<BTreeSet<CalibrationIssueType>>,
}

impl Default for CalibrationSettings {
    fn default() -> Self {
        Self {
            step_ms: step_calculator::DEFAULT_CALIBRATION_DURATION_MS,
            distance_px: step_calculator::DEFAULT_DISTANCE_PX,
            max_ra_duration_ms: 2500,
            max_dec_duration_ms: 2500,
            fast_recenter: true,
            max_move_pixels: 15,
            assume_orthogonal: false,
            dec_guide_mode: DecGuideMode::Auto,
            is_st4: false,
            dec_compensation_enabled: true,
            recompute_step_size: true,
            suppressed_issues: None,
        }
    }
}

/// Equipment context of a calibration run.
#[derive(Clone)]
pub struct CalibrationContext {
    /// Guide optics; `binning` is the current camera binning.
    pub optics: GuideOptics,
    /// The previous calibration (for `CheckCalibrationDuration` and the "different" sanity check).
    pub previous_calibration: Option<CalibrationData>,
    /// Time source for the calibration timestamp.
    pub clock: Arc<dyn Clock>,
}

impl CalibrationContext {
    /// A context with the system clock and no previous calibration.
    #[must_use]
    pub fn new(optics: GuideOptics) -> Self {
        Self {
            optics,
            previous_calibration: None,
            clock: Arc::new(SystemClock),
        }
    }
}

/// Calibration step info (PHD2 `CalibrationStepInfo`). `direction` is "West", "East", "Backlash",
/// "North", "South" or "`NudgeSouth`". `dx`/`dy` are start - current (px), `distance` the distance
/// from the start of the leg.
#[derive(Debug, Clone, PartialEq)]
pub struct CalibrationStepInfo {
    /// Direction of the leg.
    pub direction: &'static str,
    /// Step number within the leg.
    pub step_number: i32,
    /// Start x minus current x, px.
    pub dx: f64,
    /// Start y minus current y, px.
    pub dy: f64,
    /// Star position.
    pub position: GuidePoint,
    /// Distance from the start of the leg, px.
    pub distance: f64,
    /// Status message; the PHD2 'Calibrating' event field "State".
    pub message: Option<String>,
}

impl CalibrationStepInfo {
    /// A step info without a message.
    #[must_use]
    pub fn new(
        direction: &'static str,
        step_number: i32,
        dx: f64,
        dy: f64,
        position: GuidePoint,
        distance: f64,
    ) -> Self {
        Self {
            direction,
            step_number,
            dx,
            dy,
            position,
            distance,
            message: None,
        }
    }
}

/// One calibrated direction finished (PHD2 `GuideLog.CalibrationDirectComplete`).
#[derive(Debug, Clone, PartialEq)]
pub struct CalibrationDirectionComplete {
    /// "West" or "North".
    pub direction: &'static str,
    /// Measured angle, radians.
    pub angle_rad: f64,
    /// Measured rate, px/ms.
    pub rate_px_per_ms: f64,
    /// Measured guide parity.
    pub parity: GuideParity,
}

/// A calibration advisory (not a failure).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalibrationAdvisory {
    /// Stable code.
    pub code: &'static str,
    /// PHD2 text.
    pub message: String,
    /// False for advisories PHD2 only writes to the debug log.
    pub show_to_user: bool,
}

/// Result of one [`CalibrationProcess::update`] (or `begin`) call.
#[derive(Debug, Clone, Default)]
pub struct CalibrationUpdate {
    /// State after this update.
    pub state: CalibrationState,
    /// Pulses to issue now, in order (usually zero or one). The guider waits for them before the
    /// next exposure.
    pub pulses: Vec<PulseCommand>,
    /// Calibration steps to write to the guide log (PHD2 `GuideLog.CalibrationStep`), in order.
    pub logged_steps: Vec<CalibrationStepInfo>,
    /// Step to publish as a PHD2 'Calibrating' event (message = state), `None` when PHD2 sends
    /// none.
    pub status: Option<CalibrationStepInfo>,
    /// Directions completed during this update (West and/or North).
    pub directions_completed: Vec<CalibrationDirectionComplete>,
    /// Advisories raised during this update.
    pub advisories: Vec<CalibrationAdvisory>,
    /// True when the frame had no star; nothing was done (PHD2 "blundering on").
    pub star_lost: bool,
    /// Completed calibration (`state == Complete`).
    pub result: Option<CalibrationData>,
    /// Sanity check of the completed calibration.
    pub sanity: Option<CalibrationSanityResult>,
    /// Failure code.
    pub error_code: CalibrationErrorCode,
    /// PHD2 failure message (`state == Failed`).
    pub failure_reason: Option<String>,
    /// Calibration pulses issued so far (for a progress indicator).
    pub steps_issued: i32,
    /// Estimated total pulses (≥ `steps_issued`; refined as the calibration proceeds).
    pub estimated_total_steps: i32,
}

impl CalibrationUpdate {
    /// The calibration completed.
    #[must_use]
    pub fn is_complete(&self) -> bool {
        self.state == CalibrationState::Complete
    }

    /// The calibration failed.
    #[must_use]
    pub fn is_failed(&self) -> bool {
        self.state == CalibrationState::Failed
    }
}

/// Most calibration steps before giving up (`MAX_CALIBRATION_STEPS`).
pub const MAX_CALIBRATION_STEPS: i32 = 60;
/// Most nudges (`MAX_NUDGES`).
pub const MAX_NUDGES: i32 = 3;
/// Nudge tolerance, px (`NUDGE_TOLERANCE`).
pub const NUDGE_TOLERANCE: f64 = 2.0;
/// Accepted moves needed to end the backlash clearing (`BL_BACKLASH_MIN_COUNT`).
pub const BACKLASH_MIN_COUNT: i32 = 3;
/// Longest backlash clearing, ms (`BL_MAX_CLEARING_TIME`).
pub const BACKLASH_MAX_CLEARING_TIME_MS: i32 = 60000;
/// Smallest star motion that makes an exhausted backlash clearing acceptable, px
/// (`BL_MIN_CLEARING_DISTANCE`).
pub const BACKLASH_MIN_CLEARING_DISTANCE: i32 = 3;

const ONE_ARCSEC_HOURS: f64 = 24.0 / (360.0 * 60.0 * 60.0);
const ONE_ARCSEC_DEGREES: f64 = 1.0 / (60.0 * 60.0);

/// Per-update output being collected.
#[derive(Default)]
struct Out {
    pulses: Vec<PulseCommand>,
    logged: Vec<CalibrationStepInfo>,
    directions: Vec<CalibrationDirectionComplete>,
    advisories: Vec<CalibrationAdvisory>,
    status: Option<CalibrationStepInfo>,
}

impl Out {
    fn set_status(&mut self, info: &CalibrationStepInfo, msg: String) {
        self.status = Some(CalibrationStepInfo {
            message: Some(msg),
            ..info.clone()
        });
    }
}

/// Host-agnostic port of PHD2 `Scope::BeginCalibration` / `Scope::UpdateCalibrationState`.
pub struct CalibrationProcess {
    settings: CalibrationSettings,
    context: CalibrationContext,
    ra_steps: Vec<GuidePoint>,
    dec_steps: Vec<GuidePoint>,

    calibration_steps: i32,
    calibration_initial_location: GuidePoint,
    calibration_starting_location: GuidePoint,
    calibration_starting_coords: GuidePoint,
    east_starting_location: GuidePoint,
    south_starting_location: GuidePoint,

    // Dec take-up after the reversal at the end of the North leg: South pulse time sent so far
    // and the star positions after it
    south_track: Vec<(f64, GuidePoint)>,
    south_pulse_ms: f64,
    bl_marker_point: GuidePoint,
    bl_expected_backlash_step: f64,
    bl_max_clearing_pulses: i32,
    bl_last_cum_distance: f64,
    bl_accepted_moves: i32,
    bl_distance_moved: f64,
    recenter_remaining: i32,
    recenter_duration: i32,
    north_dir_cos_x: f64,
    north_dir_cos_y: f64,
    total_south_amt: f64,
    ra_step_count: i32,
    dec_step_count: i32,

    x_angle: f64,
    y_angle: f64,
    x_rate: f64,
    y_rate: f64,
    ra_parity: GuideParity,
    dec_parity: GuideParity,

    // progress bookkeeping
    steps_issued: i32,
    west_estimate: i32,
    north_estimate: i32,
    phase_pulses: i32,

    points: Vec<CalibrationPoint>,
    state: CalibrationState,
    step_ms: i32,
    distance_px: i32,
    step_check: Option<CalibrationStepCheck>,
    result: Option<CalibrationData>,
}

impl CalibrationProcess {
    /// Creates a process in the [`CalibrationState::Cleared`] state.
    #[must_use]
    pub fn new(settings: CalibrationSettings, context: CalibrationContext) -> Self {
        let step_ms = if settings.step_ms > 0 {
            settings.step_ms
        } else {
            step_calculator::DEFAULT_CALIBRATION_DURATION_MS
        };
        let distance_px = if settings.distance_px > 0 {
            settings.distance_px
        } else {
            step_calculator::DEFAULT_DISTANCE_PX
        };
        Self {
            settings,
            context,
            ra_steps: Vec::new(),
            dec_steps: Vec::new(),
            calibration_steps: 0,
            calibration_initial_location: GuidePoint::INVALID,
            calibration_starting_location: GuidePoint::INVALID,
            calibration_starting_coords: GuidePoint::INVALID,
            east_starting_location: GuidePoint::INVALID,
            south_starting_location: GuidePoint::INVALID,
            south_track: Vec::new(),
            south_pulse_ms: 0.0,
            bl_marker_point: GuidePoint::INVALID,
            bl_expected_backlash_step: 0.0,
            bl_max_clearing_pulses: 0,
            bl_last_cum_distance: 0.0,
            bl_accepted_moves: 0,
            bl_distance_moved: 0.0,
            recenter_remaining: 0,
            recenter_duration: 0,
            north_dir_cos_x: 0.0,
            north_dir_cos_y: 0.0,
            total_south_amt: 0.0,
            ra_step_count: 0,
            dec_step_count: 0,
            x_angle: 0.0,
            y_angle: 0.0,
            x_rate: 0.0,
            y_rate: 0.0,
            ra_parity: GuideParity::Unknown,
            dec_parity: GuideParity::Unknown,
            steps_issued: 0,
            west_estimate: 0,
            north_estimate: 0,
            phase_pulses: 0,
            points: Vec::new(),
            state: CalibrationState::Cleared,
            step_ms,
            distance_px,
            step_check: None,
            result: None,
        }
    }

    /// Current state.
    #[must_use]
    pub fn state(&self) -> CalibrationState {
        self.state
    }

    /// Calibration pulse duration in use (may have been refined at `begin`; persist when
    /// [`CalibrationProcess::step_check`] says so).
    #[must_use]
    pub fn step_ms(&self) -> i32 {
        self.step_ms
    }

    /// Calibration distance in use, px (PHD2 `CalibrationTotDistance`, also the `AutoFind` edge
    /// allowance).
    #[must_use]
    pub fn distance_px(&self) -> i32 {
        self.distance_px
    }

    /// Result of `CheckCalibrationDuration` at `begin`, `None` if not run.
    #[must_use]
    pub fn step_check(&self) -> Option<&CalibrationStepCheck> {
        self.step_check.as_ref()
    }

    /// Calibration pulses issued so far.
    #[must_use]
    pub fn steps_issued(&self) -> i32 {
        self.steps_issued
    }

    /// Completed calibration after [`CalibrationState::Complete`].
    #[must_use]
    pub fn result(&self) -> Option<&CalibrationData> {
        self.result.as_ref()
    }

    /// Port of `Scope::BeginCalibration`.
    ///
    /// # Errors
    /// [`CalibrationProcessError::AlreadyStarted`] when called twice.
    pub fn begin(
        &mut self,
        current_location: GuidePoint,
        mount: &MountSnapshot,
    ) -> Result<CalibrationUpdate, CalibrationProcessError> {
        if self.state != CalibrationState::Cleared {
            return Err(CalibrationProcessError::AlreadyStarted);
        }

        if !current_location.is_valid {
            return Ok(self.fail(
                CalibrationErrorCode::InvalidLockPosition,
                "Must have a valid lock position",
                Vec::new(),
            ));
        }

        if self.settings.recompute_step_size {
            // Make sure guide speeds or binning haven't changed underneath us
            let check = step_calculator::check_calibration_duration(
                self.step_ms,
                self.distance_px,
                &self.context.optics,
                mount.guide_rate_ra,
                self.context.previous_calibration.as_ref(),
            );
            if check.step_ms > 0 {
                self.step_ms = check.step_ms;
            }
            if check.distance_px > 0 {
                self.distance_px = check.distance_px;
            }
            self.step_check = Some(check);
        }

        self.calibration_steps = 0;
        self.points.clear();
        self.points.push(CalibrationPoint {
            direction: "Start".to_string(),
            step: 0,
            x: current_location.x,
            y: current_location.y,
        });
        self.calibration_initial_location = current_location;
        self.calibration_starting_location = GuidePoint::INVALID;
        self.calibration_starting_coords = GuidePoint::INVALID;
        self.state = CalibrationState::GoWest;
        self.ra_steps.clear();
        self.dec_steps.clear();
        self.south_track.clear();
        self.south_pulse_ms = 0.0;
        self.ra_step_count = 0;
        self.dec_step_count = 0;
        self.init_estimates(mount);

        Ok(CalibrationUpdate {
            state: self.state,
            steps_issued: 0,
            estimated_total_steps: self.estimate_total(),
            ..CalibrationUpdate::default()
        })
    }

    fn schedule(&mut self, out: &mut Out, dir: GuideDirection, duration_ms: i32) {
        // Deviation from PHD2: zero-length pulses (possible for tiny nudges) are not emitted.
        if duration_ms > 0 {
            out.pulses.push(PulseCommand::new(dir, duration_ms));
        }

        self.steps_issued += 1;
        self.phase_pulses += 1;
    }

    /// Port of `Scope::UpdateCalibrationState`, called once per guide frame. An invalid position
    /// (star lost) is skipped as in PHD2 ("blundering on").
    ///
    /// # Errors
    /// [`CalibrationProcessError::NotRunning`] when the calibration is not running.
    #[allow(clippy::too_many_lines, reason = "1:1 port of the C# state machine")]
    #[allow(
        clippy::cognitive_complexity,
        reason = "1:1 port of the C# state machine"
    )]
    pub fn update(
        &mut self,
        current_location: GuidePoint,
        mount: &MountSnapshot,
    ) -> Result<CalibrationUpdate, CalibrationProcessError> {
        // Complete without a result happens after an RA-only calibration: PHD2 finishes it on the
        // next frame.
        if matches!(
            self.state,
            CalibrationState::Cleared | CalibrationState::Failed
        ) || (self.state == CalibrationState::Complete && self.result.is_some())
        {
            return Err(CalibrationProcessError::NotRunning(self.state));
        }

        if !current_location.is_valid {
            return Ok(CalibrationUpdate {
                state: self.state,
                star_lost: true,
                steps_issued: self.steps_issued,
                estimated_total_steps: self.estimate_total(),
                ..CalibrationUpdate::default()
            });
        }

        let mut out = Out::default();
        let mut result: Option<CalibrationData> = None;
        let mut sanity: Option<CalibrationSanityResult> = None;

        if !self.calibration_starting_location.is_valid {
            self.calibration_starting_location = current_location;
            self.calibration_starting_coords = get_ra_dec_coordinates(mount);
        }

        let mut d_x = self.calibration_starting_location.dx(current_location);
        let mut d_y = self.calibration_starting_location.dy(current_location);
        let mut dist = self
            .calibration_starting_location
            .distance_to(current_location);
        let dist_crit = f64::from(self.distance_px);

        // `goto case X` is `continue` with the state set; `break` leaves the switch.
        loop {
            match self.state {
                CalibrationState::GoWest => {
                    // step number in the log is the step that just finished
                    let info = CalibrationStepInfo::new(
                        "West",
                        self.calibration_steps,
                        d_x,
                        d_y,
                        current_location,
                        dist,
                    );
                    out.logged.push(info.clone());
                    self.ra_steps.push(GuidePoint::new(d_x, d_y));

                    if dist < dist_crit {
                        let old = self.calibration_steps;
                        self.calibration_steps += 1;
                        if old > MAX_CALIBRATION_STEPS {
                            return Ok(self.fail(
                                CalibrationErrorCode::RaStarDidNotMove,
                                "RA Calibration Failed: star did not move enough",
                                out.logged,
                            ));
                        }

                        out.set_status(
                            &info,
                            format!(
                                "West step {:>3}, dist={:>4.1}",
                                self.calibration_steps, dist
                            ),
                        );
                        self.schedule(&mut out, GuideDirection::West, self.step_ms);
                        break;
                    }

                    // West calibration complete
                    self.x_angle =
                        phd_angle_between(self.calibration_starting_location, current_location);
                    self.x_rate =
                        dist / (f64::from(self.calibration_steps) * f64::from(self.step_ms));

                    self.ra_parity = GuideParity::Unknown;
                    if self.calibration_starting_coords.is_valid {
                        let ending_coords = get_ra_dec_coordinates(mount);
                        if ending_coords.is_valid {
                            // true westward motion decreases RA
                            // Deviation from PHD2: the RA difference is wrapped to ±12 h so a
                            // 0h/24h crossing is handled.
                            let dra = norm(
                                ending_coords.x - self.calibration_starting_coords.x,
                                -12.0,
                                12.0,
                            );
                            if dra < -ONE_ARCSEC_HOURS {
                                self.ra_parity = GuideParity::Even;
                            } else if dra > ONE_ARCSEC_HOURS {
                                self.ra_parity = GuideParity::Odd;
                            }
                        }
                    }

                    self.ra_step_count = self.calibration_steps;
                    out.directions.push(CalibrationDirectionComplete {
                        direction: "West",
                        angle_rad: self.x_angle,
                        rate_px_per_ms: self.x_rate,
                        parity: self.ra_parity,
                    });

                    // for GO_EAST recenter_remaining contains the total remaining duration.
                    // Choose the largest pulse size that will not lose the guide star or exceed
                    // the user-specified max pulse
                    self.recenter_remaining = self.calibration_steps * self.step_ms;

                    if self.settings.fast_recenter {
                        self.recenter_duration = safe_floor_to_int(
                            f64::from(self.settings.max_move_pixels) / self.x_rate,
                        );
                        if self.recenter_duration > self.settings.max_ra_duration_ms {
                            self.recenter_duration = self.settings.max_ra_duration_ms;
                        }

                        if self.recenter_duration < self.step_ms {
                            self.recenter_duration = self.step_ms;
                        }
                    } else {
                        self.recenter_duration = self.step_ms;
                    }

                    self.calibration_steps =
                        div_round_up(self.recenter_remaining, self.recenter_duration);
                    self.state = CalibrationState::GoEast;
                    self.phase_pulses = 0;
                    self.east_starting_location = current_location;
                }

                CalibrationState::GoEast => {
                    let info = CalibrationStepInfo::new(
                        "East",
                        self.calibration_steps,
                        d_x,
                        d_y,
                        current_location,
                        dist,
                    );
                    out.logged.push(info.clone());
                    self.ra_steps.push(GuidePoint::new(d_x, d_y));

                    if self.recenter_remaining > 0 {
                        let mut duration = self.recenter_duration;
                        if duration > self.recenter_remaining {
                            duration = self.recenter_remaining;
                        }

                        out.set_status(
                            &info,
                            format!(
                                "East step {:>3}, dist={:>4.1}",
                                self.calibration_steps, dist
                            ),
                        );

                        self.recenter_remaining -= duration;
                        self.calibration_steps -= 1;

                        self.schedule(&mut out, GuideDirection::East, duration);
                        break;
                    }

                    // If not pulse-guiding check for obvious guide cable problem and no useful
                    // east moves
                    if self.settings.is_st4 {
                        let east_dist_moved =
                            self.east_starting_location.distance_to(current_location);
                        let west_dist_moved = self
                            .calibration_starting_location
                            .distance_to(self.east_starting_location);
                        let east_angle =
                            phd_angle_between(self.east_starting_location, current_location);

                        // Want a significant east movement that re-traces the west vector to
                        // within 30 degrees
                        if east_dist_moved.abs() < 0.25 * west_dist_moved
                            || norm_angle(east_angle - (self.x_angle + PI)).abs() > radians(30.0)
                        {
                            out.advisories.push(CalibrationAdvisory {
                                code: "CAL_NO_EAST_MOVEMENT",
                                message: "Advisory: Little or no east movement was measured, so guiding will probably be impaired. \
                                          Check the guide cable and use the Manual Guide tool to confirm basic operation of the mount."
                                    .to_string(),
                                show_to_user: true,
                            });
                        }
                    }

                    // setup for clear backlash
                    self.calibration_steps = 0;
                    dist = 0.0;
                    d_x = 0.0;
                    d_y = 0.0;
                    self.calibration_starting_location = current_location;

                    if self.settings.dec_guide_mode == DecGuideMode::Off {
                        // Skipping Dec calibration as DecGuideMode == NONE
                        self.state = CalibrationState::Complete;
                        self.y_angle = norm_angle(self.x_angle + PI / 2.0); // arbitrary angle perpendicular to xAngle
                        self.y_rate = 0.0; // lack of Dec calibration data (PHD2 CALIBRATION_RATE_UNCALIBRATED)
                        self.dec_parity = GuideParity::Unknown;
                        break;
                    }

                    self.state = CalibrationState::ClearBacklash;
                    self.phase_pulses = 0;
                    self.bl_marker_point = current_location;
                    self.calibration_starting_coords = get_ra_dec_coordinates(mount);
                    self.bl_expected_backlash_step = self.x_rate * f64::from(self.step_ms) * 0.6;

                    #[allow(
                        clippy::float_cmp,
                        reason = "C# `raSpeed != 0.0 && raSpeed != decSpeed`"
                    )]
                    if let (Some(ra_speed), Some(dec_speed)) =
                        (mount.guide_rate_ra, mount.guide_rate_dec)
                        && ra_speed != 0.0
                        && ra_speed != dec_speed
                    {
                        self.bl_expected_backlash_step *= dec_speed / ra_speed;
                    }

                    self.bl_max_clearing_pulses =
                        i32::max(8, BACKLASH_MAX_CLEARING_TIME_MS / self.step_ms);
                    self.bl_last_cum_distance = 0.0;
                    self.bl_accepted_moves = 0;
                }

                CalibrationState::ClearBacklash => {
                    let info = CalibrationStepInfo::new(
                        "Backlash",
                        self.calibration_steps,
                        d_x,
                        d_y,
                        current_location,
                        dist,
                    );
                    out.logged.push(info.clone());
                    let bl_delta = self.bl_marker_point.distance_to(current_location);
                    let bl_cum_delta = dist;

                    // Want to see the mount moving north for 3 moves of >= expected distance
                    // pixels without any direction reversals
                    if self.calibration_steps == 0 {
                        // Get things moving with the first clearing pulse
                        self.schedule(&mut out, GuideDirection::North, self.step_ms);
                        self.calibration_steps = 1;
                        out.set_status(&info, "Clearing backlash step 1".to_string());
                        break;
                    }

                    if bl_delta >= self.bl_expected_backlash_step {
                        if self.bl_accepted_moves == 0 || bl_cum_delta > self.bl_last_cum_distance {
                            // Just starting or still moving in same direction
                            self.bl_accepted_moves += 1;
                        } else {
                            self.bl_accepted_moves = 0; // Reset on a direction reversal
                        }
                    } else if bl_cum_delta < self.bl_last_cum_distance {
                        self.bl_accepted_moves = 0; // small direction reversal
                    }

                    if self.bl_accepted_moves < BACKLASH_MIN_COUNT {
                        // More work to do
                        if self.calibration_steps < self.bl_max_clearing_pulses
                            && bl_cum_delta < dist_crit
                        {
                            // Still have attempts left, haven't moved the star by 25 px yet
                            self.schedule(&mut out, GuideDirection::North, self.step_ms);
                            self.calibration_steps += 1;
                            self.bl_marker_point = current_location;
                            self.calibration_starting_coords = get_ra_dec_coordinates(mount);
                            self.bl_last_cum_distance = bl_cum_delta;
                            out.set_status(
                                &info,
                                format!("Clearing backlash step {:>3}", self.calibration_steps),
                            );
                            break;
                        }

                        // Used up all our attempts - might be ok or not
                        if bl_cum_delta >= f64::from(BACKLASH_MIN_CLEARING_DISTANCE) {
                            // Exhausted all the clearing pulses without reaching the goal - but
                            // we did move the mount > 3 px
                            self.calibration_steps = 0;
                            self.calibration_starting_location = current_location;
                            d_x = 0.0;
                            d_y = 0.0;
                            dist = 0.0;
                        } else {
                            return Ok(self.fail(
                                CalibrationErrorCode::BacklashClearingFailed,
                                "Backlash Clearing Failed: star did not move enough",
                                out.logged,
                            ));
                        }
                    } else {
                        // Got our 3 moves, move ahead. We know the last backlash clearing move
                        // was big enough - include that as a north calibration move. Log the
                        // starting point.
                        out.logged.push(CalibrationStepInfo::new(
                            "North",
                            0,
                            0.0,
                            0.0,
                            self.bl_marker_point,
                            0.0,
                        ));
                        self.dec_steps.push(GuidePoint::new(0.0, 0.0));

                        self.calibration_steps = 1;
                        self.calibration_starting_location = self.bl_marker_point;
                        d_x = self.bl_marker_point.dx(current_location);
                        d_y = self.bl_marker_point.dy(current_location);
                        dist = self.bl_marker_point.distance_to(current_location);
                    }

                    // Need this to set nudging limit
                    self.bl_distance_moved = self
                        .bl_marker_point
                        .distance_to(self.calibration_initial_location);
                    self.state = CalibrationState::GoNorth;
                    self.phase_pulses = self.calibration_steps;
                }

                CalibrationState::GoNorth => {
                    let info = CalibrationStepInfo::new(
                        "North",
                        self.calibration_steps,
                        d_x,
                        d_y,
                        current_location,
                        dist,
                    );
                    out.logged.push(info.clone());
                    self.dec_steps.push(GuidePoint::new(d_x, d_y));

                    if dist < dist_crit {
                        let old = self.calibration_steps;
                        self.calibration_steps += 1;
                        if old > MAX_CALIBRATION_STEPS {
                            return Ok(self.fail(
                                CalibrationErrorCode::DecStarDidNotMove,
                                "DEC Calibration Failed: star did not move enough",
                                out.logged,
                            ));
                        }

                        out.set_status(
                            &info,
                            format!(
                                "North step {:>3}, dist={:>4.1}",
                                self.calibration_steps, dist
                            ),
                        );
                        self.schedule(&mut out, GuideDirection::North, self.step_ms);
                        break;
                    }

                    // note: this calculation is reversed from the ra calculation, because that
                    // one was calibrating WEST, but the angle is really relative to EAST
                    if self.settings.assume_orthogonal {
                        let a1 = norm_angle(self.x_angle + PI / 2.0);
                        let a2 = norm_angle(self.x_angle - PI / 2.0);
                        let measured =
                            phd_angle_between(current_location, self.calibration_starting_location);
                        self.y_angle =
                            if norm_angle(a1 - measured).abs() < norm_angle(a2 - measured).abs() {
                                a1
                            } else {
                                a2
                            };
                        let dec_dist = dist * (measured - self.y_angle).cos();
                        self.y_rate = dec_dist
                            / (f64::from(self.calibration_steps) * f64::from(self.step_ms));
                    } else {
                        self.y_angle =
                            phd_angle_between(current_location, self.calibration_starting_location);
                        self.y_rate =
                            dist / (f64::from(self.calibration_steps) * f64::from(self.step_ms));
                    }

                    self.dec_step_count = self.calibration_steps;

                    self.dec_parity = GuideParity::Unknown;
                    if self.calibration_starting_coords.is_valid {
                        let ending_coords = get_ra_dec_coordinates(mount);
                        if ending_coords.is_valid {
                            // real Northward motion increases Dec
                            let ddec = ending_coords.y - self.calibration_starting_coords.y;
                            if ddec > ONE_ARCSEC_DEGREES {
                                self.dec_parity = GuideParity::Even;
                            } else if ddec < -ONE_ARCSEC_DEGREES {
                                self.dec_parity = GuideParity::Odd;
                            }
                        }
                    }

                    out.directions.push(CalibrationDirectionComplete {
                        direction: "North",
                        angle_rad: self.y_angle,
                        rate_px_per_ms: self.y_rate,
                        parity: self.dec_parity,
                    });

                    // for GO_SOUTH recenter_remaining contains the total remaining duration.
                    self.recenter_remaining = self.calibration_steps * self.step_ms;

                    if self.settings.fast_recenter {
                        self.recenter_duration = safe_floor_to_int(
                            0.8 * f64::from(self.settings.max_move_pixels) / self.y_rate,
                        );
                        if self.recenter_duration > self.settings.max_dec_duration_ms {
                            self.recenter_duration = self.settings.max_dec_duration_ms;
                        }

                        if self.recenter_duration < self.step_ms {
                            self.recenter_duration = self.step_ms;
                        }
                    } else {
                        self.recenter_duration = self.step_ms;
                    }

                    self.calibration_steps =
                        div_round_up(self.recenter_remaining, self.recenter_duration);
                    self.state = CalibrationState::GoSouth;
                    self.phase_pulses = 0;
                    self.south_starting_location = current_location;
                    self.south_track.clear();
                    self.south_pulse_ms = 0.0;
                }

                CalibrationState::GoSouth => {
                    self.track_south(current_location);
                    let info = CalibrationStepInfo::new(
                        "South",
                        self.calibration_steps,
                        d_x,
                        d_y,
                        current_location,
                        dist,
                    );
                    out.logged.push(info.clone());
                    self.dec_steps.push(GuidePoint::new(d_x, d_y));

                    if self.recenter_remaining > 0 {
                        let mut duration = self.recenter_duration;
                        if duration > self.recenter_remaining {
                            duration = self.recenter_remaining;
                        }

                        out.set_status(
                            &info,
                            format!(
                                "South step {:>3}, dist={:>4.1}",
                                self.calibration_steps, dist
                            ),
                        );

                        self.recenter_remaining -= duration;
                        self.calibration_steps -= 1;

                        self.schedule(&mut out, GuideDirection::South, duration);
                        self.south_pulse_ms += f64::from(duration);
                        break;
                    }

                    // Check for obvious guide cable problem and no useful south moves
                    let south_dist_moved =
                        self.south_starting_location.distance_to(current_location);
                    let north_dist_moved = self
                        .calibration_starting_location
                        .distance_to(self.south_starting_location);
                    let south_angle =
                        phd_angle_between(current_location, self.south_starting_location);

                    // Want a significant south movement that re-traces the north vector to
                    // within 30 degrees
                    if south_dist_moved.abs() < 0.25 * north_dist_moved
                        || norm_angle(south_angle - (self.y_angle + PI)).abs() > radians(30.0)
                    {
                        let msg = if self.settings.is_st4 {
                            if south_dist_moved.abs() < 0.10 * north_dist_moved {
                                "Advisory: Calibration successful but little or no south movement was measured, so guiding will \
                                 probably be impaired. This is usually caused by a faulty guide cable or very large Dec backlash. \
                                 Check the guide cable and read the online Help for how to identify these types of problems \
                                 (Manual Guide, Declination backlash)."
                            } else {
                                "Advisory: Calibration successful but little south movement was measured, so guiding will probably \
                                 be impaired. This is usually caused by very large Dec backlash or other problems with the mount \
                                 mechanics. Read the online Help for how to identify these types of problems (Manual Guide, \
                                 Declination backlash)."
                            }
                        } else {
                            "Advisory: Calibration successful but little south movement was measured, so guiding may be \
                             impaired. This is usually caused by very large Dec backlash or other problems with the mount \
                             mechanics. Read the online help for how to deal with this type of problem (Declination backlash)."
                        };

                        // PHD2 omits this alert (debug log only)
                        out.advisories.push(CalibrationAdvisory {
                            code: "CAL_LITTLE_SOUTH_MOVEMENT",
                            message: msg.to_string(),
                            show_to_user: false,
                        });
                    }

                    // Compute the vector for the north moves we made - use it to make sure any
                    // nudging is going in the correct direction. These are the direction cosines
                    // of the vector
                    let init_to_south = self
                        .calibration_initial_location
                        .distance_to(self.south_starting_location);
                    self.north_dir_cos_x = self
                        .calibration_initial_location
                        .dx(self.south_starting_location)
                        / init_to_south;
                    self.north_dir_cos_y = self
                        .calibration_initial_location
                        .dy(self.south_starting_location)
                        / init_to_south;

                    // Get magnitude and sign convention for the south moves we already made
                    self.total_south_amt =
                        self.mount_coords_y(self.south_starting_location - current_location);
                    self.state = CalibrationState::NudgeSouth;
                    self.calibration_steps = 0;
                    self.phase_pulses = 0;
                }

                CalibrationState::NudgeSouth => {
                    self.track_south(current_location);
                    // Nudge further South on Dec, get within 2 px North/South of starting point,
                    // don't try more than 3 times and don't do nudging at all if we're starting
                    // too far away from the target
                    let nudge_amt = current_location.distance_to(self.calibration_initial_location);

                    // Compute the direction cosines for the expected nudge op
                    let nudge_dir_cos_x =
                        current_location.dx(self.calibration_initial_location) / nudge_amt;
                    let nudge_dir_cos_y =
                        current_location.dy(self.calibration_initial_location) / nudge_amt;

                    // Compute the angle between the nudge and north move vector - they should be
                    // reversed, i.e. close to 180°
                    let cos_theta = nudge_dir_cos_x * self.north_dir_cos_x
                        + nudge_dir_cos_y * self.north_dir_cos_y;
                    let theta = cos_theta.acos();
                    if (theta.abs() * 180.0 / PI - 180.0).abs() < 40.0 {
                        // at least roughly in the right direction
                        // Note: PHD2 tests steps <= MAX_NUDGES before incrementing, so up to
                        // MAX_NUDGES + 1 nudges are sent.
                        if self.calibration_steps <= MAX_NUDGES
                            && nudge_amt > NUDGE_TOLERANCE
                            && nudge_amt < dist_crit + self.bl_distance_moved
                        {
                            // Compute how much more south we need to go
                            let mut dec_amt = self.mount_coords_y(
                                current_location - self.calibration_initial_location,
                            );

                            if dec_amt * self.total_south_amt > 0.0 {
                                // still need to move south to reach target based on matching sign
                                dec_amt = dec_amt.abs(); // Sign doesn't matter now, we're always moving south
                                dec_amt =
                                    f64::min(dec_amt, f64::from(self.settings.max_move_pixels));
                                let mut pulse_amt = safe_floor_to_int(dec_amt / self.y_rate);
                                if pulse_amt > self.step_ms {
                                    pulse_amt = self.step_ms; // Be conservative, use durations that pushed us north in the first place
                                }

                                self.calibration_steps += 1;
                                let nudge_info = CalibrationStepInfo::new(
                                    "NudgeSouth",
                                    self.calibration_steps,
                                    d_x,
                                    d_y,
                                    current_location,
                                    dist,
                                );
                                out.set_status(
                                    &nudge_info,
                                    format!("Nudge South {:>3}", self.calibration_steps),
                                );
                                self.schedule(&mut out, GuideDirection::South, pulse_amt);
                                self.south_pulse_ms += f64::from(pulse_amt);
                                break;
                            }
                        }
                    }

                    self.state = CalibrationState::Complete;
                }

                CalibrationState::Complete => {
                    let mut cal = CalibrationData {
                        x_angle: self.x_angle,
                        y_angle: self.y_angle,
                        x_rate: self.x_rate,
                        y_rate: self.y_rate,
                        declination: if mount.is_connected {
                            mount.declination_deg.map(radians)
                        } else {
                            None
                        },
                        pier_side: mount.pier_side,
                        rotator_angle_deg: mount.rotator_angle_deg,
                        binning: self.context.optics.binning,
                        ra_guide_parity: self.ra_parity,
                        dec_guide_parity: self.dec_parity,
                        guide_rate_ra: mount.guide_rate_ra,
                        guide_rate_dec: mount.guide_rate_dec,
                        pixel_scale: self.context.optics.pixel_scale(),
                        pixel_size_um: self.context.optics.pixel_size_um,
                        focal_length_mm: self.context.optics.focal_length_mm,
                        timestamp: self.context.clock.utc_now(),
                        ra_step_count: self.ra_step_count,
                        dec_step_count: self.dec_step_count,
                        ra_steps: self.ra_steps.clone(),
                        dec_steps: self.dec_steps.clone(),
                        points: self
                            .points
                            .iter()
                            .cloned()
                            .chain(out.logged.iter().map(to_point))
                            .collect(),
                        calibration_step_ms: self.step_ms,
                        dec_take_up: self.dec_take_up(),
                        calibration_distance_px: self.distance_px,
                        ..CalibrationData::default()
                    };

                    let s = sanity_checker::check(
                        &cal,
                        self.context.previous_calibration.as_ref(),
                        self.settings.dec_compensation_enabled,
                        self.settings.suppressed_issues.as_ref(),
                    );
                    cal.last_issue = s.reported_type();
                    sanity = Some(s);
                    result = Some(cal.clone());
                    self.result = Some(cal);
                    self.state = CalibrationState::Complete;
                    break;
                }

                CalibrationState::Cleared | CalibrationState::Failed => break,
            }
        }

        self.points.extend(out.logged.iter().map(to_point));
        Ok(CalibrationUpdate {
            state: self.state,
            pulses: out.pulses,
            logged_steps: out.logged,
            status: out.status,
            directions_completed: out.directions,
            advisories: out.advisories,
            result,
            sanity,
            steps_issued: self.steps_issued,
            estimated_total_steps: self.estimate_total(),
            ..CalibrationUpdate::default()
        })
    }

    fn fail(
        &mut self,
        code: CalibrationErrorCode,
        reason: &str,
        logged: Vec<CalibrationStepInfo>,
    ) -> CalibrationUpdate {
        self.state = CalibrationState::Failed;
        CalibrationUpdate {
            state: self.state,
            logged_steps: logged,
            error_code: code,
            failure_reason: Some(reason.to_string()),
            steps_issued: self.steps_issued,
            estimated_total_steps: self.steps_issued,
            ..CalibrationUpdate::default()
        }
    }

    // the star's position after the South pulses so far (each frame of GoSouth/NudgeSouth enters
    // once: a goto from GoSouth to NudgeSouth sees the same frame again)
    fn track_south(&mut self, location: GuidePoint) {
        if self.south_pulse_ms > 0.0
            && self
                .south_track
                .last()
                .is_none_or(|(pulse, _)| *pulse < self.south_pulse_ms)
        {
            self.south_track.push((self.south_pulse_ms, location));
        }
    }

    // the Dec return as pulse time and Dec motion since the reversal (mount px, positive towards
    // South)
    fn dec_take_up(&self) -> Vec<DecTakeUpPoint> {
        if self.south_track.is_empty() || !self.south_starting_location.is_valid {
            return Vec::new();
        }

        let moved: Vec<(f64, f64)> = self
            .south_track
            .iter()
            .map(|(pulse, loc)| {
                (
                    *pulse,
                    self.mount_coords_y(self.south_starting_location - *loc),
                )
            })
            .collect();
        let last = moved[moved.len() - 1].1;
        // Math.Sign: 0 for zero (a NaN would throw in C#; treated as none here)
        let sign = if last > 0.0 {
            1.0
        } else if last < 0.0 {
            -1.0
        } else {
            return Vec::new();
        };
        moved
            .into_iter()
            .map(|(pulse_ms, m)| DecTakeUpPoint {
                pulse_ms,
                moved_px: sign * m,
            })
            .collect()
    }

    // Convert camera coords to mount coords (scope.cpp static MountCoords), Y component
    fn mount_coords_y(&self, camera_vector: GuidePoint) -> f64 {
        MountTransform::new(self.x_angle, self.y_angle, 1.0, 1.0)
            .camera_to_mount(camera_vector)
            .y
    }

    // ---- progress estimation (not in PHD2) ----

    fn init_estimates(&mut self, mount: &MountSnapshot) {
        let scale = self.context.optics.pixel_scale();
        let cos_dec = mount
            .declination_deg
            .map_or(1.0, |dec| f64::max(radians(dec).cos(), 0.1));
        self.west_estimate = self.estimate_leg_steps(mount.guide_rate_ra, scale, cos_dec);
        self.north_estimate =
            self.estimate_leg_steps(mount.guide_rate_dec.or(mount.guide_rate_ra), scale, 1.0);
        self.phase_pulses = 0;
    }

    fn estimate_leg_steps(&self, guide_rate: Option<f64>, scale: f64, cos_dec: f64) -> i32 {
        let Some(rate) = guide_rate.filter(|r| *r > 0.0) else {
            return step_calculator::DEFAULT_STEPS;
        };
        if scale.is_nan() || scale <= 0.0 {
            return step_calculator::DEFAULT_STEPS;
        }

        let px_per_step = rate * 15.0 * cos_dec / scale * f64::from(self.step_ms) / 1000.0;
        let n = safe_to_int((f64::from(self.distance_px) / px_per_step).ceil());
        n.clamp(1, MAX_CALIBRATION_STEPS + 1)
    }

    fn recenter_estimate(
        &self,
        leg_steps: i32,
        rate_px_per_ms: f64,
        factor: f64,
        max_duration: i32,
    ) -> i32 {
        let mut dur = self.step_ms;
        if self.settings.fast_recenter && rate_px_per_ms > 0.0 {
            dur = safe_floor_to_int(
                factor * f64::from(self.settings.max_move_pixels) / rate_px_per_ms,
            )
            .clamp(self.step_ms, i32::max(self.step_ms, max_duration));
        }

        div_round_up(leg_steps * self.step_ms, dur)
    }

    fn estimate_total(&self) -> i32 {
        let est_x_rate =
            f64::from(self.distance_px) / (f64::from(self.west_estimate) * f64::from(self.step_ms));
        let est_y_rate = f64::from(self.distance_px)
            / (f64::from(self.north_estimate) * f64::from(self.step_ms));
        let dec = self.settings.dec_guide_mode != DecGuideMode::Off;
        let dec_remaining = |north_left: i32| {
            if dec {
                BACKLASH_MIN_COUNT
                    + north_left
                    + self.recenter_estimate(
                        self.north_estimate,
                        est_y_rate,
                        0.8,
                        self.settings.max_dec_duration_ms,
                    )
                    + 1
            } else {
                0
            }
        };

        let remaining = match self.state {
            CalibrationState::Cleared | CalibrationState::GoWest => {
                i32::max(self.west_estimate - self.phase_pulses, 1)
                    + self.recenter_estimate(
                        i32::max(self.west_estimate, self.phase_pulses),
                        est_x_rate,
                        1.0,
                        self.settings.max_ra_duration_ms,
                    )
                    + dec_remaining(self.north_estimate)
            }
            CalibrationState::GoEast => {
                i32::max(self.calibration_steps, 0) + dec_remaining(self.north_estimate)
            }
            CalibrationState::ClearBacklash => {
                i32::max(BACKLASH_MIN_COUNT - self.phase_pulses, 1)
                    + self.north_estimate
                    + self.recenter_estimate(
                        self.north_estimate,
                        est_y_rate,
                        0.8,
                        self.settings.max_dec_duration_ms,
                    )
                    + 1
            }
            CalibrationState::GoNorth => {
                i32::max(self.north_estimate - self.phase_pulses, 1)
                    + self.recenter_estimate(
                        i32::max(self.north_estimate, self.phase_pulses),
                        est_y_rate,
                        0.8,
                        self.settings.max_dec_duration_ms,
                    )
                    + 1
            }
            CalibrationState::GoSouth => i32::max(self.calibration_steps, 0) + 1,
            CalibrationState::NudgeSouth => i32::max(1 - self.phase_pulses, 0),
            _ => 0,
        };

        self.steps_issued + remaining
    }
}

fn to_point(s: &CalibrationStepInfo) -> CalibrationPoint {
    CalibrationPoint {
        direction: s.direction.to_string(),
        step: s.step_number,
        x: s.position.x,
        y: s.position.y,
    }
}

fn get_ra_dec_coordinates(mount: &MountSnapshot) -> GuidePoint {
    match (
        mount.is_connected,
        mount.right_ascension_hours,
        mount.declination_deg,
    ) {
        (true, Some(ra), Some(dec)) => GuidePoint::new(ra, dec),
        _ => GuidePoint::INVALID,
    }
}

fn div_round_up(x: i32, y: i32) -> i32 {
    (x + y - 1) / y
}

/// C# `(int)d`: truncates, saturates, NaN is 0.
#[allow(
    clippy::cast_possible_truncation,
    reason = "C# `(int)` conversion, saturating in Rust"
)]
fn safe_to_int(d: f64) -> i32 {
    d as i32
}

fn safe_floor_to_int(v: f64) -> i32 {
    if v.is_nan() {
        return 0;
    }

    safe_to_int(v.floor())
}
