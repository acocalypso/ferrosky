// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Polar alignment sessions and their latest observations.

use std::{collections::VecDeque, sync::Arc};

use ferrosky_core::{CancellationToken, bus::EventBus, error::ErrorReason};
use ferrosky_polar::workflow::session::{PaControl, PaEvent, PaOutcome};
use jiff::Timestamp;
use parking_lot::Mutex;
use uuid::Uuid;

use crate::{
    Event,
    jobs::{JobError, JobSnapshot},
    polar_adjuster::PolarAdjusterService,
};

pub use ferrosky_polar::{
    math::error_detail::ErrorDetail,
    workflow::seams::{PaAdjusterOutcome, PaAdjusterStep},
    workflow::session::{PaEstimation, PaMeasurement, PaMeasurementStatus, PaMethod, PaStep},
};
pub use ferrosky_proto::PolarStartRequest;

const KEEP_ENDED: usize = 16;

/// Current lifecycle phase.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PolarSessionPhase {
    /// Taking measurements or waiting for alignment.
    Running,
    /// The operator has paused the workflow.
    Paused,
    /// The workflow has ended and released its devices.
    Ended,
}

/// Reason a session terminated.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PolarEndReason {
    /// The workflow finished normally.
    Completed,
    /// A stop was requested.
    Cancelled,
    /// An operation failed.
    Failed,
}

/// Why a session failed.
#[derive(Clone, Debug)]
pub struct PolarFailure {
    /// English text.
    pub message: String,
    /// Stable reason, when there is one.
    pub reason: Option<ErrorReason>,
}

/// Final result of a session.
#[derive(Clone, Debug)]
pub struct PolarEnd {
    /// Terminal reason.
    pub reason: PolarEndReason,
    /// Whether the requested alignment was verified.
    pub achieved: bool,
    /// Most recent measurement, when available.
    pub final_measurement: Option<PaMeasurement>,
    /// When the last measurement was taken.
    pub measured_at: Option<Timestamp>,
    /// Why it failed.
    pub error: Option<PolarFailure>,
}

/// A session update published on the application bus.
#[derive(Clone, Debug)]
#[allow(
    missing_docs,
    reason = "variant fields use the same names as the documented wire DTOs"
)]
pub enum PolarEvent {
    /// The workflow advanced to another stage.
    Step {
        session_id: Uuid,
        step: PaStep,
        index: u32,
    },
    /// Status of the current operation.
    Progress {
        session_id: Uuid,
        status: &'static str,
        fraction: Option<f64>,
    },
    /// A new alignment estimate.
    Measurement {
        session_id: Uuid,
        at: Timestamp,
        measurement: PaMeasurement,
    },
    /// A captured image and its correction overlay.
    Frame {
        session_id: Uuid,
        image_id: Uuid,
        reference_star: Option<[f64; 2]>,
        correction: Option<ErrorDetail>,
        scale_arcsec_per_px: Option<f64>,
    },
    /// What the motorized adjuster did with a measurement.
    Adjuster {
        session_id: Uuid,
        at: Timestamp,
        sample_index: u64,
        step: PaAdjusterStep,
        automatic: bool,
    },
    /// The session ended.
    Ended {
        session_id: Uuid,
        end: Arc<PolarEnd>,
    },
}

/// Snapshot of an active or recently completed session.
#[derive(Clone, Debug)]
pub struct PolarSessionSnapshot {
    /// Session identifier.
    pub id: Uuid,
    /// Associated background job.
    pub job_id: Uuid,
    /// How the session finds the axis.
    pub method: PaMethod,
    /// Current lifecycle phase.
    pub phase: PolarSessionPhase,
    /// Latest step.
    pub step: Option<Arc<PolarEvent>>,
    /// Latest progress update.
    pub progress: Option<Arc<PolarEvent>>,
    /// Latest measurement.
    pub measurement: Option<Arc<PolarEvent>>,
    /// Latest frame metadata and overlay.
    pub frame: Option<Arc<PolarEvent>>,
    /// Latest step of the motorized adjuster.
    pub adjuster: Option<Arc<PolarEvent>>,
    /// Final result after termination.
    pub result: Option<Arc<PolarEnd>>,
}

/// Failure to start or control a session.
#[derive(Debug, thiserror::Error)]
pub enum PolarServiceError {
    /// The session ID is unknown.
    #[error("polar alignment session not found")]
    NotFound,
    /// Another session is active or this one has already ended.
    #[error("polar alignment session conflicts with the current session state")]
    Conflict,
    /// The selected options or equipment are unsuitable.
    #[error("{0}")]
    Invalid(&'static str),
    /// The equipment cannot do this now: the reason id for clients and the English text.
    #[error("{1}")]
    Refused(&'static str, &'static str),
    /// The background job could not be started.
    #[error(transparent)]
    Job(#[from] JobError),
}

struct Active {
    snapshot: PolarSessionSnapshot,
    control: Arc<PaControl>,
}

#[derive(Default)]
struct Sessions {
    active: Option<Active>,
    ended: VecDeque<PolarSessionSnapshot>,
}

/// Provides exclusive access to a single alignment session.
pub struct PolarService {
    bus: EventBus<Event>,
    motors: Arc<PolarAdjusterService>,
    sessions: Mutex<Sessions>,
}

impl PolarService {
    pub(crate) fn new(bus: EventBus<Event>, motors: Arc<PolarAdjusterService>) -> Self {
        Self {
            bus,
            motors,
            sessions: Mutex::default(),
        }
    }

    pub(crate) fn start(
        &self,
        method: PaMethod,
        spawn: impl FnOnce(Uuid, Arc<PaControl>) -> Result<JobSnapshot, JobError>,
    ) -> Result<PolarSessionSnapshot, PolarServiceError> {
        let mut sessions = self.sessions.lock();
        if sessions.active.is_some() {
            return Err(PolarServiceError::Conflict);
        }
        let id = Uuid::now_v7();
        let control = Arc::new(PaControl::new(CancellationToken::new()));
        let job = spawn(id, control.clone())?;
        let snapshot = PolarSessionSnapshot {
            id,
            job_id: job.id,
            method,
            phase: PolarSessionPhase::Running,
            step: None,
            progress: None,
            measurement: None,
            frame: None,
            adjuster: None,
            result: None,
        };
        sessions.active = Some(Active {
            snapshot: snapshot.clone(),
            control,
        });
        Ok(snapshot)
    }

    /// Retrieve the latest session snapshot.
    ///
    /// # Errors
    /// Returns an error if the session is unknown or has expired.
    pub fn get(&self, id: Uuid) -> Result<PolarSessionSnapshot, PolarServiceError> {
        let sessions = self.sessions.lock();
        sessions
            .active
            .iter()
            .map(|active| &active.snapshot)
            .chain(&sessions.ended)
            .find(|snapshot| snapshot.id == id)
            .cloned()
            .ok_or(PolarServiceError::NotFound)
    }

    /// The session that runs or is paused now.
    #[must_use]
    pub fn active(&self) -> Option<PolarSessionSnapshot> {
        let sessions = self.sessions.lock();
        sessions
            .active
            .as_ref()
            .map(|active| active.snapshot.clone())
    }

    /// Pause the session.
    ///
    /// # Errors
    /// Returns an error if the session cannot be controlled.
    pub fn pause(&self, id: Uuid) -> Result<PolarSessionSnapshot, PolarServiceError> {
        self.control(id, |active| {
            active.control.pause();
            // Not only when the session looks at the pause again.
            self.motors.request_session_stop();
            active.snapshot.phase = PolarSessionPhase::Paused;
            Ok(())
        })
    }

    /// Resume measurements and correction from a paused session.
    ///
    /// # Errors
    /// Returns an error if the session cannot be controlled.
    pub fn resume(&self, id: Uuid) -> Result<PolarSessionSnapshot, PolarServiceError> {
        self.control(id, |active| {
            active.control.resume();
            active.snapshot.phase = PolarSessionPhase::Running;
            Ok(())
        })
    }

    /// Select a reference point in image pixels.
    ///
    /// # Errors
    /// Returns an error for invalid coordinates or a session that cannot be controlled.
    pub fn select_reference(
        &self,
        id: Uuid,
        pixel: [f64; 2],
    ) -> Result<PolarSessionSnapshot, PolarServiceError> {
        self.control(id, |active| {
            active
                .control
                .select_reference(pixel)
                .map_err(|_| PolarServiceError::Invalid("invalid reference-star coordinates"))
        })
    }

    /// Request cancellation and let the workflow clean up its devices.
    ///
    /// # Errors
    /// Returns an error if the session cannot be controlled.
    pub fn stop(&self, id: Uuid) -> Result<PolarSessionSnapshot, PolarServiceError> {
        self.control(id, |active| {
            active.control.stop();
            self.motors.request_session_stop();
            Ok(())
        })
    }

    fn control(
        &self,
        id: Uuid,
        f: impl FnOnce(&mut Active) -> Result<(), PolarServiceError>,
    ) -> Result<PolarSessionSnapshot, PolarServiceError> {
        let mut sessions = self.sessions.lock();
        if let Some(active) = sessions
            .active
            .as_mut()
            .filter(|active| active.snapshot.id == id)
        {
            f(active)?;
            return Ok(active.snapshot.clone());
        }
        Err(if sessions.ended.iter().any(|session| session.id == id) {
            PolarServiceError::Conflict
        } else {
            PolarServiceError::NotFound
        })
    }

    pub(crate) fn publish(&self, session_id: Uuid, at: Timestamp, update: PaEvent) {
        let event = Arc::new(match update {
            PaEvent::Step { step, index } => PolarEvent::Step {
                session_id,
                step,
                index,
            },
            PaEvent::Progress { status, fraction } => PolarEvent::Progress {
                session_id,
                status,
                fraction,
            },
            PaEvent::Measurement(measurement) => PolarEvent::Measurement {
                session_id,
                at,
                measurement,
            },
            PaEvent::Adjuster {
                sample_index,
                step,
                automatic,
            } => PolarEvent::Adjuster {
                session_id,
                at,
                sample_index,
                step,
                automatic,
            },
            PaEvent::Frame {
                image,
                reference_star,
                correction,
                scale_arcsec_per_px,
            } => PolarEvent::Frame {
                session_id,
                image_id: image.id(),
                reference_star,
                correction,
                scale_arcsec_per_px,
            },
        });
        let mut sessions = self.sessions.lock();
        let Some(active) = sessions
            .active
            .as_mut()
            .filter(|active| active.snapshot.id == session_id)
        else {
            return;
        };
        let slot = match event.as_ref() {
            PolarEvent::Step { .. } => &mut active.snapshot.step,
            PolarEvent::Progress { .. } => &mut active.snapshot.progress,
            PolarEvent::Measurement { .. } => &mut active.snapshot.measurement,
            PolarEvent::Frame { .. } => &mut active.snapshot.frame,
            PolarEvent::Adjuster { .. } => &mut active.snapshot.adjuster,
            PolarEvent::Ended { .. } => return,
        };
        *slot = Some(event.clone());
        self.bus.emit(Event::Polar(event));
    }

    /// Tell the clients at once that the motors were stopped. The session itself notices it only
    /// with its next measurement.
    pub fn note_motors_stopped(&self) {
        let mut sessions = self.sessions.lock();
        let Some(active) = sessions.active.as_mut() else {
            return;
        };
        let Some(PolarEvent::Adjuster {
            session_id,
            sample_index,
            automatic: true,
            ..
        }) = active.snapshot.adjuster.as_deref()
        else {
            return;
        };
        let event = Arc::new(PolarEvent::Adjuster {
            session_id: *session_id,
            at: Timestamp::now(),
            sample_index: *sample_index,
            step: PaAdjusterStep::new(PaAdjusterOutcome::Stopped),
            automatic: false,
        });
        active.snapshot.adjuster = Some(event.clone());
        self.bus.emit(Event::Polar(event));
    }

    pub(crate) fn finish(
        &self,
        session_id: Uuid,
        reason: PolarEndReason,
        outcome: Option<PaOutcome>,
        error: Option<PolarFailure>,
    ) {
        let mut sessions = self.sessions.lock();
        let Some(active) = sessions
            .active
            .take_if(|active| active.snapshot.id == session_id)
        else {
            return;
        };
        let mut snapshot = active.snapshot;
        let (last, measured_at) = match snapshot.measurement.as_deref() {
            Some(PolarEvent::Measurement {
                measurement, at, ..
            }) => (Some(*measurement), Some(*at)),
            _ => (None, None),
        };
        let end = Arc::new(PolarEnd {
            reason,
            achieved: outcome.as_ref().is_some_and(|outcome| outcome.achieved),
            final_measurement: outcome
                .and_then(|outcome| outcome.final_measurement)
                .or(last),
            measured_at,
            error,
        });
        snapshot.phase = PolarSessionPhase::Ended;
        snapshot.result = Some(end.clone());
        sessions.ended.push_front(snapshot);
        sessions.ended.truncate(KEEP_ENDED);
        self.bus.emit(Event::Polar(Arc::new(PolarEvent::Ended {
            session_id,
            end,
        })));
    }
}
