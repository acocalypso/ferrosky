// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: https://github.com/isbeorn/nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Sequencer/Trigger/Platesolving/CenterAfterDriftTrigger.cs
// Ported-From: https://github.com/isbeorn/nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Sequencer/Trigger/Platesolving/PlatesolvingImageFollower.cs
// Copyright (c) 2016–2026 Stefan Berg and the N.I.N.A. contributors

//! Plate-solve science frames and recover target centering before a later light exposure.

use std::collections::HashMap;

use ferrosky_app::{core::PlateSolveError, jobs::JobOutcome};
use ferrosky_core::CancellationToken;
use ferrosky_guiding::GuiderState;
use ferrosky_proto::{
    CaptureCamera, CaptureRequest, CaptureResult, CenterRequest, Coordinates, EpochDto,
    FrameTypeDto, GuiderStartRequest, LiveViewRequest, platesolve::PlateSolveResult,
};
use ferrosky_sequencer::Node;
use parking_lot::Mutex;
use serde::Deserialize;
use serde_json::Value;
use uuid::Uuid;

use super::host::{AppHost, message};
use super::peer;
use crate::routes::{guider, platesolve};
use ferrosky_proto::{InstanceRole, coord::CoordKind};

/// Run-scoped capture results and cadence for each drift trigger.
#[derive(Default)]
pub(super) struct Tracker {
    state: Mutex<RunState>,
    operations: tokio::sync::Mutex<()>,
}

#[derive(Default)]
struct RunState {
    active: bool,
    images: HashMap<Uuid, ImageSample>,
    triggers: HashMap<Uuid, Progress>,
}

#[derive(Clone, Copy)]
struct ImageSample {
    id: Uuid,
    count: usize,
}

#[derive(Default)]
struct Progress {
    count: usize,
    last_sample: Option<Uuid>,
    measurement: Option<Measurement>,
}

struct Measurement {
    target: Coordinates,
    distance_arcmin: f64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Params {
    target: Coordinates,
    count: Option<u32>,
    distance_arcmin: Option<f64>,
    capture: Option<LiveViewRequest>,
}

impl Params {
    fn read(host: &AppHost, trigger: &Node) -> Result<Self, String> {
        let parameters: Self = host.params(trigger)?;
        let target = &parameters.target;
        if target.epoch != EpochDto::J2000
            || !(0.0..360.0).contains(&target.ra_deg)
            || !(-90.0..=90.0).contains(&target.dec_deg)
        {
            return Err("Center after drift requires a valid J2000 target".into());
        }
        if parameters.count == Some(0) {
            return Err("Center after drift requires a positive exposure count".into());
        }
        let distance = parameters.distance_arcmin();
        if !distance.is_finite() || distance <= 0.0 {
            return Err("Center after drift requires a positive distanceArcmin".into());
        }
        Ok(parameters)
    }

    fn distance_arcmin(&self) -> f64 {
        self.distance_arcmin.unwrap_or(10.0)
    }

    fn count(&self) -> usize {
        self.count.unwrap_or(1) as usize
    }
}

/// Validate the measured distance, exposure cadence, and target coordinates.
pub(super) fn validate(host: &AppHost, trigger: &Node) -> Result<(), String> {
    Params::read(host, trigger).map(|_| ())
}

impl Tracker {
    /// Reset capture tracking for the new sequence run.
    pub(super) fn prepare(&self, root: &Node) {
        *self.state.lock() = RunState {
            active: has_drift_trigger(root),
            ..RunState::default()
        };
    }

    /// Cache the exact science image returned by a successful capture job.
    pub(super) fn captured(&self, item_id: Uuid, result: &Value) {
        let mut state = self.state.lock();
        if state.active
            && let Ok(result) = CaptureResult::deserialize(result)
        {
            let (id, count) = result
                .image_ids
                .as_deref()
                .map_or((result.image_id, 1), |ids| (ids.last().copied(), ids.len()));
            if let Some(id) = id {
                state.images.insert(item_id, ImageSample { id, count });
            }
        }
    }

    /// Plate-solve the latest science image once the configured exposure cadence is reached.
    pub(super) async fn after(
        &self,
        host: &AppHost,
        trigger: &Node,
        item_id: Uuid,
        cancel: &CancellationToken,
    ) -> Result<(), String> {
        let _operation = tokio::select! {
            biased;
            () = cancel.cancelled() => return Ok(()),
            operation = self.operations.lock() => operation,
        };
        let parameters = Params::read(host, trigger)?;
        let Some(id) = self.next_sample(trigger.id, item_id, parameters.count()) else {
            return Ok(());
        };
        let job = match host.core.plate_solve_job(id) {
            Ok(job) => job,
            Err(error @ PlateSolveError::Disabled) => return Err(error.to_string()),
            Err(error) => {
                tracing::warn!(trigger = %trigger.id, image = %id, %error, "could not schedule a drift solve");
                return Ok(());
            }
        };
        let job_id = job.id;
        if let Err(error) = host.wait(job, cancel).await {
            if !cancel.is_cancelled() {
                tracing::warn!(trigger = %trigger.id, image = %id, %error, "could not solve a drift sample");
            }
            return Ok(());
        }
        let Some(JobOutcome::Succeeded(result)) =
            host.core.jobs().get(job_id).and_then(|job| job.outcome)
        else {
            return Err("the drift solve did not retain its result".into());
        };
        let solved: PlateSolveResult =
            serde_json::from_value(result).map_err(|error| error.to_string())?;
        if solved.image_id != Some(id) || solved.center.epoch != EpochDto::J2000 {
            return Err("the drift solve did not return this science image's J2000 center".into());
        }
        let measurement = Measurement {
            distance_arcmin: separation_arcmin(&solved.center, &parameters.target),
            target: parameters.target,
        };
        let mut state = self.state.lock();
        let progress = state.triggers.entry(trigger.id).or_default();
        progress.count = 0;
        progress.measurement = Some(measurement);
        Ok(())
    }

    /// Recover measured drift before another science exposure.
    pub(super) async fn before(
        &self,
        host: &AppHost,
        trigger: &Node,
        capture: &CaptureRequest,
        cancel: &CancellationToken,
    ) -> Result<(), String> {
        if capture.camera != CaptureCamera::Camera || capture.type_ != FrameTypeDto::Light {
            return Ok(());
        }
        let _operation = tokio::select! {
            biased;
            () = cancel.cancelled() => return Ok(()),
            operation = self.operations.lock() => operation,
        };
        // A live edit can enable the first drift trigger midway through the run.
        self.state.lock().active = true;
        if host.safety() == Ok(false) {
            return Ok(());
        }
        let parameters = Params::read(host, trigger)?;
        let due = self
            .state
            .lock()
            .triggers
            .get(&trigger.id)
            .is_some_and(|progress| {
                progress.measurement.as_ref().is_some_and(|measurement| {
                    measurement.target == parameters.target
                        && measurement.distance_arcmin >= parameters.distance_arcmin()
                })
            });
        if due
            && coordinated_center(host, parameters, capture, cancel).await?
            && let Some(progress) = self.state.lock().triggers.get_mut(&trigger.id)
        {
            progress.measurement = None;
        }
        Ok(())
    }

    fn next_sample(&self, trigger_id: Uuid, item_id: Uuid, count: usize) -> Option<Uuid> {
        let mut state = self.state.lock();
        let sample = *state.images.get(&item_id)?;
        let progress = state.triggers.entry(trigger_id).or_default();
        if progress.last_sample == Some(sample.id) {
            return None;
        }
        progress.last_sample = Some(sample.id);
        progress.count = progress.count.saturating_add(sample.count);
        (progress.count >= count).then_some(sample.id)
    }
}

fn has_drift_trigger(node: &Node) -> bool {
    node.triggers
        .iter()
        .any(|trigger| trigger.kind == "trigger.centerAfterDrift")
        || node.items.iter().any(has_drift_trigger)
}

/// Recenter through the group: the leader centers inside a `centering` barrier so every
/// follower pauses; a follower leaves the mount to the leader.
async fn coordinated_center(
    host: &AppHost,
    parameters: Params,
    capture: &CaptureRequest,
    cancel: &CancellationToken,
) -> Result<bool, String> {
    match peer::role(host) {
        InstanceRole::Standalone => center(host, parameters, capture, cancel).await,
        InstanceRole::Follower => Ok(false),
        InstanceRole::Leader => {
            let params = serde_json::json!({
                "raDeg": parameters.target.ra_deg,
                "decDeg": parameters.target.dec_deg,
            });
            peer::barrier(
                host,
                CoordKind::Centering,
                params,
                cancel,
                |ct| async move { center(host, parameters, capture, &ct).await },
            )
            .await
            .map(|centered| centered.unwrap_or(false))
        }
    }
}

async fn center(
    host: &AppHost,
    parameters: Params,
    capture: &CaptureRequest,
    cancel: &CancellationToken,
) -> Result<bool, String> {
    let restart = matches!(
        host.core.guider().status().state,
        GuiderState::Guiding | GuiderState::LostLock | GuiderState::Reacquiring
    );
    if restart {
        let job = host
            .core
            .guider_job("guider.stop", |guider, _| async move {
                guider.stop().await?;
                Ok(Value::Null)
            })
            .map_err(|error| error.to_string())?;
        host.wait(job, cancel).await?;
    }
    if cancel.is_cancelled() || host.safety() == Ok(false) {
        return Ok(false);
    }
    let request = CenterRequest {
        target: parameters.target,
        capture: parameters.capture.unwrap_or(LiveViewRequest {
            camera: capture.camera,
            exposure_s: 2.0,
            binning: capture.binning,
            subframe: None,
        }),
        tolerance_arcsec: None,
        position_angle_deg: None,
        rotation_tolerance_deg: None,
        max_attempts: None,
        sync: None,
        guard: None,
    };
    let centered = match platesolve::center_job(&host.core, request, false) {
        Ok(job) => host.wait(job, cancel).await,
        Err(error) => Err(message(error)),
    };
    // Guiding resumes whatever the centering result, so a failed solve does not leave the
    // following exposures unguided.
    let resumed = if restart && !cancel.is_cancelled() && host.safety() != Ok(false) {
        resume_guiding(host, cancel).await
    } else {
        Ok(())
    };
    match (centered, resumed) {
        (Ok(()), resumed) => resumed.map(|()| true),
        (Err(error), Ok(())) => Err(error),
        (Err(error), Err(guiding)) => {
            tracing::warn!(%guiding, "could not resume guiding after a failed drift correction");
            Err(error)
        }
    }
}

async fn resume_guiding(host: &AppHost, cancel: &CancellationToken) -> Result<(), String> {
    let job = guider::start_job(&host.core, &GuiderStartRequest::default()).map_err(message)?;
    host.wait(job, cancel).await
}

fn separation_arcmin(a: &Coordinates, b: &Coordinates) -> f64 {
    let half_delta_ra = (a.ra_deg - b.ra_deg).to_radians() / 2.0;
    let half_delta_dec = (a.dec_deg - b.dec_deg).to_radians() / 2.0;
    let haversine = half_delta_dec.sin().powi(2)
        + a.dec_deg.to_radians().cos() * b.dec_deg.to_radians().cos() * half_delta_ra.sin().powi(2);
    120.0 * haversine.clamp(0.0, 1.0).sqrt().asin().to_degrees()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn tracks_science_job_samples_once_at_the_configured_cadence() {
        let mut sequence = Node::new("container.sequential");
        let trigger = Node::new("trigger.centerAfterDrift");
        let trigger_id = trigger.id;
        sequence.triggers.push(trigger);
        let tracker = Tracker::default();
        tracker.prepare(&sequence);

        let item = Uuid::now_v7();
        let first = Uuid::now_v7();
        tracker.captured(item, &json!({"imageId": first}));
        assert_eq!(tracker.next_sample(trigger_id, item, 2), None);
        assert_eq!(tracker.next_sample(trigger_id, item, 2), None);

        let last = Uuid::now_v7();
        tracker.captured(item, &json!({"imageIds": [Uuid::now_v7(), last]}));
        assert_eq!(tracker.next_sample(trigger_id, item, 2), Some(last));
        tracker.prepare(&sequence);
        assert_eq!(tracker.next_sample(trigger_id, item, 2), None);
    }

    #[test]
    fn measured_distance_crosses_right_ascension_wrap() {
        let a = Coordinates {
            ra_deg: 359.5,
            dec_deg: 0.0,
            epoch: EpochDto::J2000,
        };
        let b = Coordinates {
            ra_deg: 0.5,
            ..a.clone()
        };
        assert!((separation_arcmin(&a, &b) - 60.0).abs() < 1e-8);
    }
}
