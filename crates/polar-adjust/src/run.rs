// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) the N.I.N.A. Three Point Polar Alignment contributors
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a PolarAlignment/TPAPAVM.cs (MoveCloser)
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a PolarAlignment/Instructions/PolarAlignment.cs (no move while a result awaits confirmation)
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a PolarAlignment/OAPA/UniversalPolarAlignmentOAPAVM.cs (OnAlignmentError, WatchForAMove, TakeControllerCalibration)

// Ported-From: nina.plugin.MLAstroRPA@f818062d28171c1aa8762943bbc01c03acbd35bd MLAstroRPA-broker/Broker/BridgeRunner.cs (one correction per measurement)

//! The automated adjustment: one measured error in, one correction out, until the session ends.

use std::sync::Arc;
use std::time::Duration;

use ferrosky_core::CancellationToken;
use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_core::units::Angle;
use tokio::time::Instant;

use crate::adjuster::{AdjusterKind, Axis, MotionPermit, MoveOutcome, PolarAdjuster};
use crate::controller::{AutomatedAdjustmentController, AutomatedAdjustmentPlan};
use crate::convergence::{AxisTracker, Verdict};
use crate::mlastro;
use crate::oapa::{ControllerStatus, SelfAligning};
use crate::settings::AdjusterSettings;

/// Between two questions whether the controller still moves.
const WATCH_POLL: Duration = Duration::from_millis(250);
/// A move starts at the latest this long after the reading that causes it.
const MOVE_START_WINDOW: Duration = Duration::from_secs(2);
/// Measuring goes on after this long, whatever the controller says.
const MOVE_WAIT_LIMIT: Duration = Duration::from_secs(180);
/// Failed moves in a row that end the run: a stalled motor is not driven again and again.
const MAX_FAILURES: u32 = 3;

/// One live measurement of the polar error.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AdjustmentSample {
    /// Azimuth error.
    pub azimuth: Angle,
    /// Altitude error.
    pub altitude: Angle,
    /// Total error at which the session finishes.
    pub tolerance: Angle,
    /// The estimate is usable.
    pub stable: bool,
    /// The field is too close to due east or west for a correction planned here.
    pub near_east_west: bool,
}

/// Why nothing was done with a measurement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkipReason {
    /// The estimate was unstable.
    Unstable,
    /// The field is close to due east or west.
    NearEastWest,
}

/// What a measurement led to. Take the next one after it.
#[derive(Clone, Debug, PartialEq)]
pub enum AdjustmentStep {
    /// Nothing was planned.
    Skipped(SkipReason),
    /// The plan was to stay, with the reason.
    Held(&'static str),
    /// The axes moved and settled. After a failure of the altitude axis only the azimuth part.
    Moved(AutomatedAdjustmentPlan),
    /// The move failed and the axes are stopped; the next measurement plans anew.
    Failed(String),
    /// The controller took the measurement and decided itself.
    Controller {
        /// Its state after its move, if it made one.
        status: ControllerStatus,
        /// It still moved at the limit of the wait.
        still_moving: bool,
        /// It finished a calibration: the settings to store.
        calibrated: Option<Box<AdjusterSettings>>,
        /// What it logged meanwhile.
        events: Vec<String>,
    },
}

/// Automated adjustment of one alignment session.
///
/// Every error ends the run with both axes stopped; in particular a lost link is an error and
/// never the end of an alignment. Dropping the run, or the future of [`correct`](Self::correct),
/// stops both axes too. Whether the alignment is achieved is for the caller to decide, who then
/// calls [`finish`](Self::finish).
pub struct AdjustmentRun {
    adjuster: Arc<dyn PolarAdjuster>,
    permit: MotionPermit,
    controller: AutomatedAdjustmentController,
    /// Azimuth and altitude of an adjuster that is told angles.
    trackers: [AxisTracker; 2],
    turned_round: [bool; 2],
    corrections: u32,
    southern: bool,
    failures: u32,
    calibrating: bool,
    ended: bool,
}

impl AdjustmentRun {
    /// Start a run on a connected adjuster. Moves nothing.
    pub fn start(adjuster: Arc<dyn PolarAdjuster>) -> DeviceResult<Self> {
        let identity = adjuster.identity().ok_or_else(DeviceError::not_connected)?;
        if adjuster
            .self_aligning()
            .is_some_and(|controller| !controller.runs_alignment())
        {
            let why = identity.warning.unwrap_or_default();
            return Err(DeviceError::new(ErrorKind::NotSupported, why)
                .with_reason("polar-adjuster-cannot-align"));
        }
        Ok(Self {
            permit: adjuster.permit(),
            adjuster,
            controller: AutomatedAdjustmentController::default(),
            trackers: [AxisTracker::default(); 2],
            turned_round: [false; 2],
            corrections: 0,
            southern: false,
            failures: 0,
            calibrating: false,
            ended: false,
        })
    }

    /// Say where the mount stands; without it, north of the equator. On an `MLAstro` RPA the altitude
    /// axis moves the other way south of it. The other adjusters do not need it.
    #[must_use]
    pub fn with_latitude(mut self, latitude: Angle) -> Self {
        self.southern = latitude.rad() < 0.0;
        self
    }

    /// Act on one measurement and return when the next one makes sense.
    ///
    /// `cancel` stops both axes at once. A stop from elsewhere ends the run as `Cancelled`.
    pub async fn correct(
        &mut self,
        sample: AdjustmentSample,
        cancel: &CancellationToken,
    ) -> DeviceResult<AdjustmentStep> {
        if self.ended || self.permit != self.adjuster.permit() {
            self.ended = true;
            return Err(DeviceError::cancelled());
        }
        let adjuster = Arc::clone(&self.adjuster);
        let guard = StopOnDrop::new(&*adjuster);
        let result = tokio::select! {
            biased;
            () = cancel.cancelled() => Err(DeviceError::cancelled()),
            result = self.step(sample) => result,
        };
        guard.disarm();
        match result {
            Ok(step) => Ok(step),
            Err(error) => {
                self.ended = true;
                match adjuster.stop().await {
                    Err(stop) if error.kind == ErrorKind::Cancelled => Err(stop),
                    _ => Err(error),
                }
            }
        }
    }

    /// End the run after the alignment was confirmed. The controller's own run is ended and the
    /// axes are confirmed to rest.
    pub async fn finish(mut self) -> DeviceResult<()> {
        if self.adjuster.self_aligning().is_none() {
            // Every move was awaited.
            self.ended = true;
            return Ok(());
        }
        let stopped = self.adjuster.stop();
        self.ended = true;
        stopped.await
    }

    /// Give up: stop both axes and wait until they rest.
    pub async fn cancel(mut self) -> DeviceResult<()> {
        let stopped = self.adjuster.stop();
        self.ended = true;
        stopped.await
    }

    async fn step(&mut self, sample: AdjustmentSample) -> DeviceResult<AdjustmentStep> {
        let finite = sample.azimuth.rad().is_finite() && sample.altitude.rad().is_finite();
        if !(sample.stable && finite) {
            return Ok(AdjustmentStep::Skipped(SkipReason::Unstable));
        }
        let adjuster = Arc::clone(&self.adjuster);
        match adjuster.self_aligning() {
            Some(controller) => self.hand_over(controller, sample).await,
            None if adjuster.kind() == AdjusterKind::AvalonUpa => {
                self.drive(&*adjuster, sample).await
            }
            None => self.correct_by_angle(&*adjuster, sample).await,
        }
    }

    /// Plan and make one move here.
    async fn drive(
        &mut self,
        adjuster: &dyn PolarAdjuster,
        sample: AdjustmentSample,
    ) -> DeviceResult<AdjustmentStep> {
        let total = sample.azimuth.arcmin().hypot(sample.altitude.arcmin());
        if total <= sample.tolerance.arcmin() {
            // The confirming measurement has to see the same state.
            return Ok(AdjustmentStep::Held("Within the tolerance."));
        }
        self.controller
            .update_observation(sample.azimuth.deg(), sample.altitude.deg());
        if sample.near_east_west {
            return Ok(AdjustmentStep::Skipped(SkipReason::NearEastWest));
        }
        let plan = self.controller.create_plan();
        if !plan.has_movement() {
            return Ok(AdjustmentStep::Held(plan.reason));
        }
        tracing::info!(?plan, "polar adjustment");
        let mut executed = AutomatedAdjustmentPlan {
            azimuth: 0.0,
            altitude: 0.0,
            ..plan
        };
        let mut failure = None;
        for (axis, amount) in [
            (Axis::Azimuth, plan.azimuth),
            (Axis::Altitude, plan.altitude),
        ] {
            if amount.abs() > 0.0 {
                failure = self.make_move(adjuster, axis, amount).await?;
                if failure.is_some() {
                    break;
                }
                match axis {
                    Axis::Azimuth => executed.azimuth = amount,
                    Axis::Altitude => executed.altitude = amount,
                }
            }
        }
        if let Some(message) = failure {
            self.failures += 1;
            if self.failures >= MAX_FAILURES {
                return Err(DeviceError::new(
                    ErrorKind::Driver,
                    format!("{MAX_FAILURES} adjustment moves failed in a row: {message}"),
                )
                .with_reason("polar-adjuster-stuck"));
            }
            if !executed.has_movement() {
                self.controller.note_failure();
                return Ok(AdjustmentStep::Failed(message));
            }
        } else {
            self.failures = 0;
        }
        self.controller.note_success(executed);
        tokio::time::sleep(adjuster.settings().settle).await;
        Ok(AdjustmentStep::Moved(executed))
    }

    /// Correct with an adjuster whose moves are known angles, so nothing has to be learnt (AAPA,
    /// `MLAstro` RPA). Unlike in [`drive`](Self::drive), a move that does not arrive ends the run.
    async fn correct_by_angle(
        &mut self,
        adjuster: &dyn PolarAdjuster,
        sample: AdjustmentSample,
    ) -> DeviceResult<AdjustmentStep> {
        let error = [sample.azimuth.arcmin(), sample.altitude.arcmin()];
        let tolerance = sample.tolerance.arcmin().max(0.0);
        if error[0].hypot(error[1]) <= tolerance {
            self.note_commanded([false; 2]);
            return Ok(AdjustmentStep::Held("Within the tolerance."));
        }
        if sample.near_east_west {
            self.note_commanded([false; 2]);
            return Ok(AdjustmentStep::Skipped(SkipReason::NearEastWest));
        }
        self.judge(adjuster, error, tolerance).await?;
        let settings = adjuster.settings();
        let (amounts, reason) = if adjuster.kind() == AdjusterKind::MlastroRpa {
            let plan = mlastro::plan(error, tolerance, self.southern, &settings.mlastro);
            if plan.small_overshoot {
                tracing::warn!("the overshoot should be larger than the alignment tolerance");
            }
            let reason = if plan.holds {
                "One axis is within the tolerance and is held."
            } else {
                "Correcting a part of the measured error."
            };
            ([plan.azimuth, plan.altitude], reason)
        } else {
            let amounts = settings.aapa.next_correction(error, self.corrections)?;
            (amounts, "Correcting the measured error.")
        };
        let plan = AutomatedAdjustmentPlan {
            azimuth: amounts[0],
            altitude: amounts[1],
            probe: false,
            reason,
        };
        tracing::info!(?plan, "polar adjustment");
        self.note_commanded(amounts.map(|amount| amount.abs() > 0.0));
        self.corrections += 1;
        let outcome = adjuster
            .move_axes(self.permit, plan.azimuth, plan.altitude)
            .await?;
        if outcome != MoveOutcome::Reached {
            return Err(DeviceError::new(
                ErrorKind::Driver,
                "the controller ended the correction early; check the limits and the mechanics",
            )
            .with_reason("polar-adjuster-stuck"));
        }
        tokio::time::sleep(settings.settle).await;
        Ok(AdjustmentStep::Moved(plan))
    }

    fn note_commanded(&mut self, commanded: [bool; 2]) {
        for (tracker, commanded) in self.trackers.iter_mut().zip(commanded) {
            tracker.commanded(commanded);
        }
    }

    /// End the run when the corrections make an error larger, or turn the axis round once where
    /// the settings allow it.
    async fn judge(
        &mut self,
        adjuster: &dyn PolarAdjuster,
        error: [f64; 2],
        tolerance: f64,
    ) -> DeviceResult<()> {
        for (axis, name) in [(Axis::Azimuth, "azimuth"), (Axis::Altitude, "altitude")] {
            let index = axis.index();
            match self.trackers[index].observe(error[index], tolerance) {
                Verdict::Fine => {}
                Verdict::NotConverging => {
                    return Err(not_converging(format!(
                        "the {name} error keeps growing although the axis moved the right way \
                         before; check the mechanics"
                    )));
                }
                Verdict::WrongDirection => {
                    let mut settings = adjuster.settings();
                    let may_turn = adjuster.kind() == AdjusterKind::MlastroRpa
                        && settings.mlastro.auto_reverse;
                    if !may_turn || std::mem::replace(&mut self.turned_round[index], true) {
                        return Err(DeviceError::new(
                            ErrorKind::Driver,
                            format!(
                                "the {name} error grows with every correction; reverse the \
                                 {name} axis in the settings of the adjuster"
                            ),
                        )
                        .with_reason("polar-adjuster-wrong-direction"));
                    }
                    let own = match axis {
                        Axis::Azimuth => &mut settings.azimuth,
                        Axis::Altitude => &mut settings.altitude,
                    };
                    own.reversed = !own.reversed;
                    let reversed = own.reversed;
                    tracing::warn!(name, reversed, "wrong direction, the axis is turned round");
                    adjuster.apply_settings(settings).await?;
                    self.trackers[index].turned_round();
                }
            }
        }
        Ok(())
    }

    /// `Some` when the axis did not get there but the link is fine.
    async fn make_move(
        &self,
        adjuster: &dyn PolarAdjuster,
        axis: Axis,
        amount: f64,
    ) -> DeviceResult<Option<String>> {
        match adjuster.move_relative(self.permit, axis, amount).await {
            Ok(MoveOutcome::Reached) => Ok(None),
            Ok(MoveOutcome::EndedEarly) => Ok(Some("the controller ended the move early".into())),
            Err(error) if error.kind == ErrorKind::Timeout => {
                tracing::warn!(%error, ?axis, "polar adjustment move failed");
                Ok(Some(error.to_string()))
            }
            Err(error) => Err(error),
        }
    }

    /// Give the measurement to a controller that moves by itself and wait for its move: frames
    /// taken meanwhile would be of no use.
    async fn hand_over(
        &mut self,
        controller: &dyn SelfAligning,
        sample: AdjustmentSample,
    ) -> DeviceResult<AdjustmentStep> {
        controller.sync_tolerance(sample.tolerance.arcmin()).await?;
        controller
            .forward_error(
                self.permit,
                sample.azimuth.arcmin(),
                sample.altitude.arcmin(),
            )
            .await?;
        let mut status = controller.controller_status().await?;
        let mut events = controller.drain_events().await?;
        let calibrating = std::mem::replace(&mut self.calibrating, status.is_calibrating());
        // Only now: until it has calibrated, the result it holds is an earlier one.
        let calibrated = if calibrating && !status.is_calibrating() {
            controller.take_calibration().await?.map(Box::new)
        } else {
            None
        };

        let moves = status.moves;
        let start_by = Instant::now() + MOVE_START_WINDOW;
        while !status.is_moving() && status.moves <= moves && Instant::now() < start_by {
            tokio::time::sleep(WATCH_POLL).await;
            status = controller.controller_status().await?;
        }
        let end_by = Instant::now() + MOVE_WAIT_LIMIT;
        while status.is_moving() && Instant::now() < end_by {
            tokio::time::sleep(WATCH_POLL).await;
            status = controller.controller_status().await?;
        }
        if status.moves > moves || status.is_moving() {
            events.extend(controller.drain_events().await?);
        }
        tracing::info!(status = status.description, "OAPA controller");
        Ok(AdjustmentStep::Controller {
            still_moving: status.is_moving(),
            status,
            calibrated,
            events,
        })
    }
}

fn not_converging(message: String) -> DeviceError {
    DeviceError::new(ErrorKind::Driver, message).with_reason("polar-adjuster-not-converging")
}

impl Drop for AdjustmentRun {
    fn drop(&mut self) {
        if !self.ended {
            self.adjuster.request_stop();
        }
    }
}

/// Stops both axes unless the operation came to an orderly end.
pub(crate) struct StopOnDrop<'a>(Option<&'a dyn PolarAdjuster>);

impl<'a> StopOnDrop<'a> {
    pub(crate) fn new(adjuster: &'a dyn PolarAdjuster) -> Self {
        Self(Some(adjuster))
    }

    pub(crate) fn disarm(mut self) {
        self.0 = None;
    }
}

impl Drop for StopOnDrop<'_> {
    fn drop(&mut self) {
        if let Some(adjuster) = self.0 {
            adjuster.request_stop();
        }
    }
}
