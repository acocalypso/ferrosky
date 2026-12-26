// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The optional motorized adjuster within a session.
//!
//! One run of the adjuster lasts from the start of the adjustment, or the end of a pause, until
//! the next pause or the end of the session. When the adjuster fails or is stopped from
//! elsewhere, the session goes on and the operator turns the knobs; a pause and resume tries the
//! motors again.

use ferrosky_core::error::{DeviceError, ErrorKind};

use super::{PaEvent, sweep::SessionContext};
use crate::workflow::seams::{PaAdjusterOutcome, PaAdjusterSample, PaAdjusterStep};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum State {
    /// The adjustment has not begun.
    #[default]
    Idle,
    /// A run begins with the next measurement.
    Waiting,
    /// A run takes the measurements.
    Running,
    /// The motors dropped out: adjusting by hand.
    Manual,
}

/// Where the session stands with its adjuster.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Motors {
    state: State,
    /// Pauses requested when the state was entered.
    pauses: u64,
}

impl<F: FnMut(PaEvent) + Send> SessionContext<'_, F> {
    /// Wait out a pause. The axes rest before the pause is reported.
    pub(super) async fn ready(&mut self) -> Result<(), crate::workflow::seams::PaError> {
        while self.control.is_paused() {
            self.release_motors(0).await;
            self.control.ready(self.emit).await?;
        }
        self.control.check()
    }

    /// Begin a run of the adjuster, if the session has one. Moves nothing.
    pub(super) async fn begin_motors(&mut self, sample_index: u64) {
        let Some(adjuster) = self.devices.adjuster else {
            return;
        };
        self.motors.pauses = self.control.pauses();
        match adjuster.begin().await {
            Ok(()) => {
                self.motors.state = State::Running;
                self.motor_event(
                    sample_index,
                    PaAdjusterStep::new(PaAdjusterOutcome::Started),
                );
            }
            Err(error) if error.kind == ErrorKind::Busy => {
                self.motors.state = State::Waiting;
                self.motor_event(
                    sample_index,
                    PaAdjusterStep::failure(PaAdjusterOutcome::Skipped, &error),
                );
            }
            Err(error) => self.lose_motors(sample_index, &error),
        }
    }

    /// Give one measurement to the adjuster and wait for its move.
    pub(super) async fn drive_motors(&mut self, sample_index: u64, sample: PaAdjusterSample) {
        let Some(adjuster) = self.devices.adjuster else {
            return;
        };
        if self.control.pauses() != self.motors.pauses {
            // Also a pause that was over before anything looked at it.
            self.release_motors(sample_index).await;
        }
        if self.control.is_paused() || self.control.check().is_err() {
            return;
        }
        if self.motors.state == State::Waiting {
            self.begin_motors(sample_index).await;
        }
        if self.motors.state != State::Running {
            return;
        }
        let cancel = self.control.cancellation().child_token();
        let result = {
            let mut correction = adjuster.correct(sample, &cancel);
            tokio::select! {
                biased;
                () = self.control.paused_after(self.motors.pauses) => {
                    cancel.cancel();
                    correction.await
                }
                result = &mut correction => result,
            }
        };
        match result {
            Ok(step) => self.motor_event(sample_index, step),
            Err(error) => {
                let interrupted = self.control.pauses() != self.motors.pauses
                    || self.control.cancellation().is_cancelled();
                if interrupted {
                    self.motors.state = State::Waiting;
                    if error.kind != ErrorKind::Cancelled {
                        self.motor_failure(sample_index, &error);
                    }
                } else {
                    self.lose_motors(sample_index, &error);
                }
            }
        }
    }

    /// The alignment is confirmed: end the run with the axes at rest. False when the adjuster
    /// failed, so that the session must not end as achieved.
    pub(super) async fn finish_motors(&mut self, sample_index: u64) -> bool {
        let Some(adjuster) = self
            .devices
            .adjuster
            .filter(|_| self.motors.state == State::Running)
        else {
            return true;
        };
        match adjuster.finish().await {
            Ok(()) => {
                self.motors.state = State::Idle;
                self.motor_event(
                    sample_index,
                    PaAdjusterStep::new(PaAdjusterOutcome::Finished),
                );
                true
            }
            Err(error) => {
                self.lose_motors(sample_index, &error);
                false
            }
        }
    }

    /// End a run early and wait until the axes rest. A later measurement may begin a new one.
    pub(super) async fn release_motors(&mut self, sample_index: u64) {
        let before = self.motors.state;
        if before == State::Idle {
            return;
        }
        self.motors = Motors {
            state: State::Waiting,
            pauses: self.control.pauses(),
        };
        if before == State::Running
            && let Some(adjuster) = self.devices.adjuster
            && let Err(error) = adjuster.cancel().await
        {
            self.motor_failure(sample_index, &error);
        }
    }

    fn lose_motors(&mut self, sample_index: u64, error: &DeviceError) {
        self.motors.state = State::Manual;
        if error.kind == ErrorKind::Cancelled {
            self.motor_event(
                sample_index,
                PaAdjusterStep::new(PaAdjusterOutcome::Stopped),
            );
        } else {
            self.motor_failure(sample_index, error);
        }
    }

    fn motor_failure(&mut self, sample_index: u64, error: &DeviceError) {
        self.motor_event(
            sample_index,
            PaAdjusterStep::failure(PaAdjusterOutcome::Failed, error),
        );
    }

    fn motor_event(&mut self, sample_index: u64, step: PaAdjusterStep) {
        (self.emit)(PaEvent::Adjuster {
            sample_index,
            step,
            automatic: self.motors.state != State::Manual,
        });
    }
}
