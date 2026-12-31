// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Sequence instructions backed by the daemon's existing equipment and job services.

use ferrosky_app::{
    CoreHandle,
    core::SHUTTER_CLOSE_KIND,
    jobs::{JobError, JobManager, JobOutcome, JobSnapshot, JobSpec, JobStateKind, ResourceId},
};
use ferrosky_autofocus::run::RunRequest;
use ferrosky_core::{
    CancellationToken,
    coords::{Epoch, Equatorial},
    error::ErrorKind,
    units::Angle,
};
use ferrosky_expr::{Context, Expression, Value as ExprValue};
use ferrosky_guiding::GuiderState;
use ferrosky_proto::{
    CaptureRequest, DitherRequest, FrameTypeDto, GuiderStartRequest, PolarStartRequest,
    SequenceWarningKind, SlewRequest, coord::SequenceRunStateDto,
};
use ferrosky_sequencer::{
    Node, SequenceDoc,
    registry::{Registry, plugin_kind},
    runtime::{Host, NodeState, NodeStatus, Phase, RunStatus},
};
use futures::future::BoxFuture;
use parking_lot::Mutex;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Map, Number, Value, json};
use std::{
    collections::HashMap,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use uuid::Uuid;

use super::super::{autofocus, guider, imaging, mount};
use super::{
    dome, drift, flats, flip, focus, observatory, peer, plugin, profile, recovery, script, symbols,
    timing, twilight::SolarDeadlines, variables,
};
use crate::problem::ApiProblem;

const JOB_POLL_INTERVAL: Duration = Duration::from_secs(30);
/// How long Trigger on Unsafe waits for safe conditions unless `maxWaitS` says otherwise.
pub(super) const DEFAULT_UNSAFE_WAIT: Duration = Duration::from_hours(2);
const MAX_UNSAFE_WAIT_S: f64 = 86_400.0;
pub(super) const SAFETY_POLL: Duration = Duration::from_secs(1);

pub(super) struct AppHost {
    pub(super) core: CoreHandle,
    exposure_counts: Mutex<ExposureCounts>,
    pub(super) variables: variables::Variables,
    pub(super) solar_deadlines: SolarDeadlines,
    focus_triggers: focus::FocusTriggers,
    /// Autofocus failed and waits before it tries again.
    focus_failure: Mutex<Option<FocusFailure>>,
    drift: drift::Tracker,
    gate: super::gate::Gate,
    pub(super) profile_authorization: profile::RunAuthorization,
    recovery: recovery::Recovery,
    pub(super) dome: dome::RunFollower,
    /// A meridian flip has stopped guiding, and perhaps tracking, for a while.
    pub(super) flipping: AtomicBool,
    scheduler: super::scheduler::Session,
    safety_seen: AtomicBool,
    handlers: Handlers,
    pub(super) plugins: plugin::Session,
}

/// Light frames after a failed autofocus run before a trigger tries again.
const FOCUS_RETRY_LIGHTS: u64 = 5;
/// The same as a time, for long exposures.
const FOCUS_RETRY_AFTER: Duration = Duration::from_mins(30);

/// The last autofocus run failed.
#[derive(Clone, Copy)]
struct FocusFailure {
    slot: Option<u16>,
    at: tokio::time::Instant,
    /// `since_focus` at that time.
    lights: u64,
    in_a_row: u32,
}

#[derive(Default)]
struct ExposureCounts {
    completed: HashMap<Uuid, u32>,
    triggers: HashMap<Uuid, u64>,
    since_focus: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SolveRotation {
    capture: ferrosky_proto::LiveViewRequest,
    position_angle_deg: f64,
    rotation_tolerance_deg: Option<f64>,
    max_attempts: Option<u8>,
}

struct Participant<'a> {
    jobs: &'a JobManager,
    pending: Option<Uuid>,
}

impl Drop for Participant<'_> {
    fn drop(&mut self) {
        if let Some(id) = self.pending {
            let _ = self.jobs.cancel(id);
        }
    }
}

impl AppHost {
    #[cfg(test)]
    pub(super) fn new(core: CoreHandle) -> Self {
        Self::with_registry(core, &Registry::builtin())
    }

    /// Build the host with handlers for every kind of the catalogue the runner uses.
    pub(super) fn with_registry(core: CoreHandle, registry: &Registry) -> Self {
        Self {
            core,
            exposure_counts: Mutex::default(),
            variables: variables::Variables::default(),
            solar_deadlines: SolarDeadlines::default(),
            focus_triggers: focus::FocusTriggers::default(),
            focus_failure: Mutex::default(),
            drift: drift::Tracker::default(),
            gate: super::gate::Gate::default(),
            profile_authorization: profile::RunAuthorization::default(),
            recovery: recovery::Recovery::default(),
            dome: dome::RunFollower::default(),
            flipping: AtomicBool::new(false),
            scheduler: super::scheduler::Session::default(),
            safety_seen: AtomicBool::new(false),
            handlers: Handlers::builtin(registry),
            plugins: plugin::Session::default(),
        }
    }

    async fn execute(&self, node: &Node, cancel: &CancellationToken) -> Result<(), String> {
        if cancel.is_cancelled() {
            return Ok(());
        }
        let execute = self
            .handlers
            .get(&node.kind)
            .and_then(|handler| handler.execute)
            .ok_or_else(|| unsupported(&node.kind))?;
        // In a group every instruction starts at the group's gate.
        peer::boundary(self, node, cancel).await?;
        if cancel.is_cancelled() {
            return Ok(());
        }
        execute(self, node, cancel).await
    }

    pub(super) async fn slew(&self, node: &Node, cancel: &CancellationToken) -> Result<(), String> {
        let request = self.params::<SlewRequest>(node)?;
        let kind = request
            .target
            .is_none()
            .then_some(ferrosky_proto::coord::CoordKind::Centering);
        peer::mount_move(self, node, kind, cancel, |ct| async move {
            let handle = mount::mount(&self.core).map_err(message)?;
            mount::reject_parked(&handle).map_err(message)?;
            let target = mount::build_slew_target(&request).map_err(message)?;
            let job = self
                .core
                .sequence_slew_job(target)
                .map_err(|error| error.to_string())?;
            self.wait(job, &ct).await
        })
        .await
    }

    async fn plate_solve(&self, node: &Node, cancel: &CancellationToken) -> Result<(), String> {
        match node.kind.as_str() {
            "plateSolve.center" | "plateSolve.centerAndRotate" => {
                peer::mount_move(self, node, None, cancel, |ct| async move {
                    self.wait(self.plate_solve_job(node)?, &ct).await
                })
                .await
            }
            // A sync writes to the mount, which only the leader owns.
            "plateSolve.solveAndSync"
                if peer::role(self) == ferrosky_proto::InstanceRole::Follower =>
            {
                peer::mount_move(self, node, None, cancel, |_| async { Ok(()) }).await
            }
            _ => self.wait(self.plate_solve_job(node)?, cancel).await,
        }
    }

    async fn park_or_home(&self, node: &Node, cancel: &CancellationToken) -> Result<(), String> {
        let park = node.kind == "mount.park";
        let kind = if park {
            ferrosky_proto::coord::CoordKind::Park
        } else {
            ferrosky_proto::coord::CoordKind::Centering
        };
        peer::mount_move(self, node, Some(kind), cancel, |ct| async move {
            self.park_or_home_local(park, &ct).await
        })
        .await
    }

    async fn park_or_home_local(
        &self,
        park: bool,
        cancel: &CancellationToken,
    ) -> Result<(), String> {
        let state = mount::mount(&self.core).map_err(message)?.state();
        if state
            .status
            .is_some_and(|status| if park { status.at_park } else { status.at_home })
        {
            return Ok(());
        }
        let job = if park {
            match self.core.park_job() {
                // The dome is closing on unsafe conditions and parks the mount itself.
                Err(JobError::ResourceBusy {
                    blocking_job,
                    blocking_kind: SHUTTER_CLOSE_KIND,
                    ..
                }) => {
                    if let Some(job) = self.core.jobs().get(blocking_job) {
                        return self.wait(job, cancel).await;
                    }
                    self.core.park_job()
                }
                other => other,
            }
        } else {
            self.core.home_job()
        }
        .map_err(|error| error.to_string())?;
        self.wait(job, cancel).await
    }

    pub(super) async fn unpark(
        &self,
        node: &Node,
        cancel: &CancellationToken,
    ) -> Result<(), String> {
        if peer::role(self) == ferrosky_proto::InstanceRole::Follower {
            return peer::mount_move(self, node, None, cancel, |_| async { Ok(()) }).await;
        }
        let handle = mount::mount(&self.core).map_err(message)?;
        self.core
            .check_unpark()
            .map_err(|error| error.to_string())?;
        let job = self
            .core
            .jobs()
            .spawn(
                JobSpec {
                    kind: "mount.unpark",
                    resources: vec![ResourceId("mount")],
                    preempt: false,
                },
                move |_| async move {
                    match handle.unpark().await {
                        Ok(()) => JobOutcome::Succeeded(json!({})),
                        Err(error) => failed(error.kind, error.message),
                    }
                },
            )
            .map_err(|error| error.to_string())?;
        self.wait(job, cancel).await
    }

    async fn stop_guiding(&self, cancel: &CancellationToken) -> Result<(), String> {
        if !self.core.guider().status().connected {
            // Nothing is guiding, for example after an early failure. The park must still run.
            return Ok(());
        }
        let job = self
            .core
            .guider_job("guider.stop", |service, _| async move {
                service.stop().await?;
                Ok(json!({}))
            })
            .map_err(|error| error.to_string())?;
        self.wait(job, cancel).await
    }

    async fn polar_alignment(&self, node: &Node, cancel: &CancellationToken) -> Result<(), String> {
        let session = self
            .core
            .start_polar(self.params::<PolarStartRequest>(node)?)
            .map_err(|error| error.to_string())?;
        let job = self
            .core
            .jobs()
            .get(session.job_id)
            .ok_or("polar alignment job was not found")?;
        self.wait(job, cancel).await
    }

    async fn capture(&self, node: &Node, cancel: &CancellationToken) -> Result<(), String> {
        let request = self.params::<CaptureRequest>(node)?;
        if request.type_ == FrameTypeDto::Light {
            self.dome.before_capture(&self.core, cancel).await?;
        }
        let mut capture = imaging::build_request(&self.core, &request).map_err(message)?;
        if request.type_ == FrameTypeDto::Light {
            capture.target_coordinates = peer::target(node).map(|target| Equatorial {
                ra: Angle::from_deg(target.ra_deg),
                dec: Angle::from_deg(target.dec_deg),
                epoch: Epoch::J2000,
            });
        }
        let job = self
            .core
            .sequence_capture_job(capture, request.count)
            .map_err(|error| error.to_string())?;
        let job_id = job.id;
        if let Err(error) = self.wait(job, cancel).await {
            let outcome = self.core.jobs().get(job_id).and_then(|job| job.outcome);
            self.recovery
                .record_capture_failure(node.id, request.camera, outcome.as_ref());
            return Err(error);
        }
        if request.type_ == FrameTypeDto::Light
            && request.camera == ferrosky_proto::CaptureCamera::Camera
            && let Some(JobOutcome::Succeeded(result)) =
                self.core.jobs().get(job_id).and_then(|job| job.outcome)
        {
            self.focus_triggers.captured(&self.core, &result);
            self.drift.captured(node.id, &result);
            self.scheduler
                .booked(&self.core, node.id, &result, cancel)
                .await?;
        }
        let mut counts = self.exposure_counts.lock();
        if request.type_ == FrameTypeDto::Light {
            counts.completed.insert(node.id, request.count);
            if request.camera == ferrosky_proto::CaptureCamera::Camera {
                counts.since_focus = counts.since_focus.saturating_add(u64::from(request.count));
            }
        } else {
            counts.completed.remove(&node.id);
        }
        Ok(())
    }

    fn validate_capture(&self, node: &Node) -> Result<(), String> {
        let request = self.params::<CaptureRequest>(node)?;
        if !(0.0..=imaging::MAX_EXPOSURE_S).contains(&request.exposure_s)
            || !(1..=imaging::MAX_COUNT).contains(&request.count)
        {
            return Err("capture exposure or frame count is outside its supported range".into());
        }
        Ok(())
    }

    pub(super) async fn run_autofocus(
        &self,
        request: RunRequest,
        cancel: &CancellationToken,
    ) -> Result<(), String> {
        // In a group the run holds back dithers and other non-priority barriers.
        let hold = peer::hold(self, "autofocus", peer::MAX_HOLD).await;
        let job = autofocus::start(&self.core, request).map_err(message);
        let mut stopped = false;
        let result = match job {
            Ok(job) => {
                let id = job.id;
                let result = self.wait(job, cancel).await;
                stopped = self
                    .core
                    .jobs()
                    .get(id)
                    .is_some_and(|job| job.state == JobStateKind::Cancelled);
                result
            }
            Err(error) => Err(error),
        };
        if let Some(hold) = hold {
            hold.release().await;
        }
        if let Err(error) = result {
            // A run that was stopped says nothing about the focus.
            if !stopped && !cancel.is_cancelled() && self.safety() != Ok(false) {
                self.focus_failed(&error);
            }
            return Err(error);
        }
        *self.focus_failure.lock() = None;
        self.exposure_counts.lock().since_focus = 0;
        self.focus_triggers.focused(&self.core);
        self.recovery.focused(&self.core);
        Ok(())
    }

    /// Remember a failed run apart from a good one: the last good focus, its temperature and the
    /// star sizes since then stay the reference.
    fn focus_failed(&self, error: &str) {
        let lights = self.exposure_counts.lock().since_focus;
        let in_a_row = {
            let mut failure = self.focus_failure.lock();
            let in_a_row = failure.map_or(1, |failure| failure.in_a_row + 1);
            *failure = Some(FocusFailure {
                slot: focus::selected_slot(&self.core, None),
                at: tokio::time::Instant::now(),
                lights,
                in_a_row,
            });
            in_a_row
        };
        if in_a_row == 2 || in_a_row.is_multiple_of(5) {
            self.core.warn_sequence(
                SequenceWarningKind::AutofocusRepeated,
                format!("Autofocus failed {in_a_row} times in a row: {error}"),
            );
        }
    }

    /// Whether the autofocus triggers wait after a failed run. Another filter may still be
    /// focused at once when a trigger asks for it.
    fn autofocus_waits(&self, trigger: &Node, item: &Node) -> Result<bool, String> {
        let Some(failure) = *self.focus_failure.lock() else {
            return Ok(false);
        };
        if trigger.kind == "trigger.autofocusAfterFilterChange" {
            let capture: CaptureRequest = self.params(item)?;
            if focus::selected_slot(&self.core, capture.filter.as_deref()) != failure.slot {
                return Ok(false);
            }
        }
        let lights = self.exposure_counts.lock().since_focus;
        Ok(lights.saturating_sub(failure.lights) < FOCUS_RETRY_LIGHTS
            && failure.at.elapsed() < FOCUS_RETRY_AFTER)
    }

    fn is_light_capture(&self, item: &Node) -> Result<bool, String> {
        if matches!(
            item.kind.as_str(),
            "imaging.takeExposure" | "imaging.takeManyExposures" | "imaging.takeSubframeExposure"
        ) {
            return self
                .params::<CaptureRequest>(item)
                .map(|request| request.type_ == FrameTypeDto::Light);
        }
        Ok(false)
    }

    pub(super) async fn restore_guiding(&self, cancel: &CancellationToken) -> Result<(), String> {
        if self.safety() == Ok(false) {
            return Ok(());
        }
        match self.core.guider().status().state {
            GuiderState::Guiding => Ok(()),
            GuiderState::Paused => self
                .core
                .guider()
                .resume()
                .await
                .map_err(|error| error.to_string()),
            _ => {
                recovery::connect_guider(self, cancel).await?;
                self.wait(
                    guider::start_job(&self.core, &GuiderStartRequest::default())
                        .map_err(message)?,
                    cancel,
                )
                .await
            }
        }
    }

    /// Dither through the group (see [`peer::dither`]).
    async fn dither(
        &self,
        request: &DitherRequest,
        cancel: &CancellationToken,
    ) -> Result<(), String> {
        peer::dither(self, request, cancel).await
    }

    /// Dither through the local guider job.
    pub(super) async fn guider_dither(
        &self,
        request: &DitherRequest,
        cancel: &CancellationToken,
    ) -> Result<(), String> {
        let job = guider::dither_job(&self.core, request).map_err(message)?;
        self.wait(job, cancel).await
    }

    pub(super) async fn wait(
        &self,
        job: JobSnapshot,
        cancel: &CancellationToken,
    ) -> Result<(), String> {
        let manager = self.core.jobs();
        let mut participant = Participant {
            jobs: manager,
            pending: Some(job.id),
        };
        let mut current = job;
        while !current.state.is_finished() {
            let next = if cancel.is_cancelled() {
                let _ = manager.cancel(current.id);
                manager.wait(current.id, JOB_POLL_INTERVAL).await
            } else {
                tokio::select! {
                    () = cancel.cancelled() => continue,
                    next = manager.wait(current.id, JOB_POLL_INTERVAL) => next,
                }
            };
            current = next.ok_or("sequence participant job was not found")?;
        }
        participant.pending = None;
        match current.outcome {
            Some(JobOutcome::Succeeded(_)) => Ok(()),
            Some(JobOutcome::Failed { message, .. }) => Err(message),
            Some(JobOutcome::Cancelled) => Err("sequence participant job was cancelled".to_owned()),
            None => Err("sequence participant job did not report an outcome".to_owned()),
        }
    }

    pub(super) fn safety(&self) -> Result<bool, String> {
        self.core
            .equipment()
            .safety_monitor()
            .filter(|monitor| monitor.is_connected())
            .and_then(|monitor| monitor.state().status)
            .and_then(|status| status.safe)
            .ok_or_else(|| "the safety monitor has no current safe/unsafe reading".to_owned())
    }

    async fn wait_for_safety(&self, cancel: &CancellationToken) -> Result<(), String> {
        while !self.safety()? {
            tokio::select! {
                () = cancel.cancelled() => return Ok(()),
                () = tokio::time::sleep(SAFETY_POLL) => {},
            }
        }
        Ok(())
    }

    pub(super) fn safety_reading(&self) -> SafetyReading {
        match self.safety() {
            Ok(safe) => {
                self.safety_seen.store(true, Ordering::Relaxed);
                if safe {
                    SafetyReading::Safe
                } else {
                    SafetyReading::Unsafe
                }
            }
            Err(_) if self.safety_seen.load(Ordering::Relaxed) => SafetyReading::Lost,
            Err(_) => SafetyReading::Absent,
        }
    }

    /// Unsafe, or a monitor that reported during this run and has since stopped reporting.
    fn unsafe_now(&self) -> bool {
        matches!(
            self.safety_reading(),
            SafetyReading::Unsafe | SafetyReading::Lost
        )
    }

    fn unsafe_wait(&self, trigger: &Node) -> Result<Duration, String> {
        if !trigger.params.contains_key("maxWaitS") {
            return Ok(DEFAULT_UNSAFE_WAIT);
        }
        let seconds = self.numeric(trigger, "maxWaitS")?;
        if seconds <= 0.0 || seconds > MAX_UNSAFE_WAIT_S {
            return Err("Trigger on Unsafe maxWaitS must be above 0 and at most 86400".into());
        }
        Ok(Duration::from_secs_f64(seconds))
    }

    /// Wait for safe conditions within the trigger's limit and report what it waits for.
    async fn wait_for_safety_recovery(
        &self,
        trigger: &Node,
        cancel: &CancellationToken,
    ) -> Result<(), String> {
        let limit = self.unsafe_wait(trigger)?;
        wait_until_safe(
            || self.safety_reading(),
            limit,
            SAFETY_POLL,
            cancel,
            |note| {
                self.core.emit_sequence_node(
                    trigger.id,
                    NodeState {
                        detail: Some(note.to_owned()),
                        ..NodeState::new(NodeStatus::Running, 1)
                    },
                );
            },
        )
        .await
    }

    pub(super) fn params<T: DeserializeOwned>(&self, node: &Node) -> Result<T, String> {
        let params = node
            .params
            .iter()
            .map(|(key, value)| {
                self.resolve(node.id, value)
                    .map(|value| (key.clone(), value))
                    .map_err(|error| format!("{key}: {error}"))
            })
            .collect::<Result<Map<_, _>, _>>()?;
        serde_json::from_value(Value::Object(params))
            .map_err(|error| format!("invalid parameters for {}: {error}", node.kind))
    }

    pub(super) fn resolve(&self, id: Uuid, value: &Value) -> Result<Value, String> {
        match value {
            Value::Object(object) if object.len() == 1 && object.contains_key("expr") => {
                let source = object
                    .get("expr")
                    .and_then(Value::as_str)
                    .ok_or("expr must contain a string")?;
                let result = self.evaluate(id, source)?;
                match result {
                    ExprValue::Int(value) => Ok(json!(value)),
                    ExprValue::Long(value) => Ok(json!(value)),
                    ExprValue::Unsigned(value) => Ok(json!(value)),
                    _ => expression_number(result.to_number().map_err(|error| error.to_string())?),
                }
            }
            Value::Object(values) => values
                .iter()
                .map(|(key, value)| Ok((key.clone(), self.resolve(id, value)?)))
                .collect::<Result<Map<_, _>, _>>()
                .map(Value::Object),
            Value::Array(values) => values
                .iter()
                .map(|value| self.resolve(id, value))
                .collect::<Result<Vec<_>, _>>()
                .map(Value::Array),
            _ => Ok(value.clone()),
        }
    }

    pub(super) fn evaluate(&self, id: Uuid, source: &str) -> Result<ExprValue, String> {
        self.variables.evaluate(id, source, &self.scene())
    }

    pub(super) fn evaluate_compiled(
        &self,
        id: Uuid,
        expression: &Expression,
    ) -> Result<ExprValue, String> {
        self.variables
            .evaluate_compiled(id, expression, &self.scene())
    }

    fn scene(&self) -> symbols::Scene<'_> {
        symbols::Scene::new(&self.core, self)
    }

    fn plate_solve_params(node: &Node) -> Node {
        let mut options = node.clone();
        options
            .params
            .entry("capture")
            .or_insert_with(|| json!({"exposureS": 2.0}));
        if let Some(angle) = options.params.remove("rotationDeg") {
            options.params.entry("positionAngleDeg").or_insert(angle);
        }
        options
    }

    fn plate_solve_job(&self, node: &Node) -> Result<JobSnapshot, String> {
        let options = Self::plate_solve_params(node);
        if node.kind == "plateSolve.solveAndRotate" {
            let request = self.params::<SolveRotation>(&options)?;
            let desired = request.position_angle_deg;
            let tolerance = request.rotation_tolerance_deg.unwrap_or(1.0);
            let attempts = request.max_attempts.unwrap_or(5);
            if !(0.0..360.0).contains(&desired)
                || !(0.01..=45.0).contains(&tolerance)
                || !(1..=10).contains(&attempts)
            {
                return Err("invalid position angle, rotation tolerance or attempt count".into());
            }
            let capture =
                imaging::build_preview_request(&self.core, request.capture).map_err(message)?;
            return self
                .core
                .solve_and_rotate_job(
                    capture,
                    Angle::from_deg(desired),
                    Angle::from_deg(tolerance),
                    attempts,
                )
                .map_err(|error| error.to_string());
        }
        match node.kind.as_str() {
            "plateSolve.solveAndSync" => {
                crate::routes::platesolve::solve_and_sync_job(&self.core, self.params(&options)?)
            }
            _ => crate::routes::platesolve::center_job(
                &self.core,
                self.params(&options)?,
                node.kind == "plateSolve.centerAndRotate",
            ),
        }
        .map_err(message)
    }

    fn loop_expression(node: &Node) -> Result<&str, String> {
        node.params
            .get("expression")
            .and_then(Value::as_str)
            .ok_or_else(|| "loopWhile requires an expression".to_owned())
    }

    fn exposure_threshold(&self, trigger: &Node, id: Uuid) -> Result<bool, String> {
        let limit = self.dither_count(trigger)?;
        if limit == 0 {
            return Ok(false);
        }
        let mut counts = self.exposure_counts.lock();
        let completed = counts.completed.get(&id).copied().unwrap_or_default();
        if completed == 0 {
            return Ok(false);
        }
        let count = counts.triggers.entry(trigger.id).or_default();
        *count += u64::from(completed);
        let reached = *count >= limit;
        *count %= limit;
        Ok(reached)
    }

    /// The engine checks the stage layout and the source kind against the registry.
    fn validate_custom_trigger(node: &Node) -> Result<(), String> {
        if !node.triggers.is_empty() {
            return Ok(());
        }
        let expression = Self::loop_expression(node)?;
        Expression::parse(expression).map_err(|error| error.to_string())?;
        if !matches!(
            node.params.get("phase").and_then(Value::as_str),
            None | Some("before" | "after" | "failed")
        ) {
            return Err("custom trigger phase must be before, after or failed".into());
        }
        Ok(())
    }

    async fn workflow_source_due(
        &self,
        source: &Node,
        item: &Node,
        phase: Phase,
        cancel: &CancellationToken,
    ) -> Result<bool, String> {
        if !source.enabled {
            return Ok(false);
        }
        let due = self
            .handlers
            .get(&source.kind)
            .and_then(|handler| handler.source_due)
            .ok_or_else(|| format!("{} cannot be used as a custom trigger source", source.kind))?;
        due(
            self,
            TriggerCall {
                trigger: source,
                item,
                phase,
                flip: None,
                cancel,
            },
        )
        .await
    }

    async fn autofocus_due(&self, call: TriggerCall<'_>) -> Result<bool, String> {
        if call.phase != Phase::Before {
            return Ok(false);
        }
        if call.trigger.kind == "trigger.autofocusAfterTime" {
            self.focus_triggers.arm_time(&self.core, call.trigger);
        }
        if !self.is_light_capture(call.item)? || self.autofocus_waits(call.trigger, call.item)? {
            return Ok(false);
        }
        if call.trigger.kind == "trigger.autofocusAfterExposures" {
            return Ok(self.exposure_counts.lock().since_focus >= self.focus_count(call.trigger)?);
        }
        self.focus_triggers
            .due(self, call.trigger, &self.params(call.item)?, call.cancel)
            .await
    }

    async fn autofocus_trigger(&self, call: TriggerCall<'_>) -> Result<(), String> {
        if call.phase == Phase::Before && call.trigger.kind == "trigger.autofocusAfterTime" {
            self.focus_triggers.arm_time(&self.core, call.trigger);
        }
        if call.phase == Phase::Before && self.is_light_capture(call.item)? {
            self.autofocus_before_capture(call.trigger, call.item, call.flip, call.cancel)
                .await
        } else {
            Ok(())
        }
    }

    async fn drift_trigger(&self, call: TriggerCall<'_>) -> Result<(), String> {
        if !self.is_light_capture(call.item)? {
            return Ok(());
        }
        match call.phase {
            Phase::Before => {
                if let Some(flip) = call.flip
                    && flip::capture_window_near(self, flip, call.item, Duration::from_secs(60))?
                {
                    return Ok(());
                }
                self.drift
                    .before(self, call.trigger, &self.params(call.item)?, call.cancel)
                    .await
            }
            Phase::After => {
                self.drift
                    .after(self, call.trigger, call.item.id, call.cancel)
                    .await
            }
            Phase::Failed => Ok(()),
        }
    }

    fn focus_count(&self, node: &Node) -> Result<u64, String> {
        if node.params.contains_key("count") {
            self.numeric(node, "count").and_then(positive_count)
        } else {
            Ok(5)
        }
    }

    fn dither_count(&self, node: &Node) -> Result<u64, String> {
        let count = self.numeric(node, "count")?;
        if count == 0.0 {
            Ok(0)
        } else {
            positive_count(count)
        }
    }

    async fn autofocus_before_capture(
        &self,
        trigger: &Node,
        item: &Node,
        meridian_flip: Option<&Node>,
        cancel: &CancellationToken,
    ) -> Result<(), String> {
        if self.safety() == Ok(false) || self.autofocus_waits(trigger, item)? {
            return Ok(());
        }
        if let Some(flip) = meridian_flip
            && flip::capture_window_near(self, flip, item, Duration::from_secs(60))?
        {
            return Ok(());
        }
        let capture: CaptureRequest = self.params(item)?;
        if trigger.kind == "trigger.autofocusAfterExposures" {
            let limit = self.focus_count(trigger)?;
            let count = self.exposure_counts.lock().since_focus;
            if capture.camera == ferrosky_proto::CaptureCamera::Camera && count >= limit {
                self.run_autofocus(
                    RunRequest {
                        filter: capture.filter,
                        ..RunRequest::default()
                    },
                    cancel,
                )
                .await?;
            }
            return Ok(());
        }
        self.focus_triggers
            .before(self, trigger, &capture, cancel)
            .await
    }
}

impl Host for AppHost {
    fn next_child<'a>(
        &'a self,
        container: &'a Node,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Option<Node>, String>> {
        Box::pin(async move {
            let next = self.scheduler.next(&self.core, container).await?;
            if let Some(child) = &next {
                self.plugins.add(&self.core, child);
            }
            Ok(next)
        })
    }

    fn retain_children(&self, container: &Node) -> usize {
        super::scheduler::Session::retention(&self.core, container)
    }

    fn prepare(&self, root: &Node) -> Result<(), String> {
        self.scheduler.prepare(&self.core, root)?;
        self.drift.prepare(root);
        self.focus_triggers.prepare(root);
        self.variables.prepare(root)
    }

    fn gate<'a>(
        &'a self,
        item: &'a Node,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(self.gate.check(self, item, cancel))
    }

    fn instruction<'a>(
        &'a self,
        node: &'a Node,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(self.execute(node, cancel))
    }

    fn condition<'a>(&'a self, node: &'a Node) -> BoxFuture<'a, Result<bool, String>> {
        self.scoped_condition(node, Duration::ZERO)
    }

    fn scoped_condition<'a>(
        &'a self,
        node: &'a Node,
        elapsed: Duration,
    ) -> BoxFuture<'a, Result<bool, String>> {
        Box::pin(async move {
            let condition = self
                .handlers
                .get(&node.kind)
                .and_then(|handler| handler.condition)
                .ok_or_else(|| unsupported(&node.kind))?;
            condition(self, node, elapsed).await
        })
    }

    fn trigger<'a>(
        &'a self,
        trigger: &'a Node,
        item: &'a Node,
        phase: Phase,
        meridian_flip: Option<&'a Node>,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            let run = self
                .handlers
                .get(&trigger.kind)
                .and_then(|handler| handler.trigger)
                .ok_or_else(|| unsupported(&trigger.kind))?;
            run(
                self,
                TriggerCall {
                    trigger,
                    item,
                    phase,
                    flip: meridian_flip,
                    cancel,
                },
            )
            .await
        })
    }

    fn staged_action<'a>(
        &'a self,
        trigger: &'a Node,
        item: &'a Node,
        phase: Phase,
        meridian_flip: Option<&'a Node>,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<bool, String>> {
        Box::pin(async move {
            let call = TriggerCall {
                trigger,
                item,
                phase,
                flip: meridian_flip,
                cancel,
            };
            let handler = self
                .handlers
                .get(&trigger.kind)
                .ok_or_else(|| unsupported(&trigger.kind))?;
            if let Some(staged) = handler.staged {
                return staged(self, call).await;
            }
            let run = handler.trigger.ok_or_else(|| unsupported(&trigger.kind))?;
            run(self, call).await.map(|()| true)
        })
    }

    fn workflow_due<'a>(
        &'a self,
        trigger: &'a Node,
        item: &'a Node,
        phase: Phase,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<bool, String>> {
        Box::pin(async move {
            // `expression` is an ordinary setting name for a plugin.
            if plugin_kind(&trigger.kind).is_some() {
                return self.workflow_source_due(trigger, item, phase, cancel).await;
            }
            // Only custom triggers carry a source or an expression; other staged triggers
            // decide for themselves.
            if let Some(source) = trigger.triggers.first() {
                return self.workflow_source_due(source, item, phase, cancel).await;
            }
            if !trigger.params.contains_key("expression") {
                return self.workflow_source_due(trigger, item, phase, cancel).await;
            }
            let configured = trigger
                .params
                .get("phase")
                .and_then(Value::as_str)
                .unwrap_or("before");
            let active = match phase {
                Phase::Before => "before",
                Phase::After => "after",
                Phase::Failed => "failed",
            };
            if active != configured {
                return Ok(false);
            }
            self.evaluate(trigger.id, Self::loop_expression(trigger)?)?
                .to_bool()
                .map_err(|error| error.to_string())
        })
    }

    fn validate(&self, node: &Node) -> Result<(), String> {
        let has_expression = expressions(node.params.values())?;
        let validate = self
            .handlers
            .get(&node.kind)
            .and_then(|handler| handler.validate)
            .ok_or_else(|| unsupported(&node.kind))?;
        validate(self, node, has_expression)
    }

    fn save_definition<'a>(
        &'a self,
        node: &'a Node,
        definition: SequenceDoc,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            use ferrosky_sequencer::store::{Collection, SequenceStore};
            if cancel.is_cancelled() {
                return Ok(());
            }
            let name = library_name(node)?.to_owned();
            let definition = serde_json::to_value(definition).map_err(|error| error.to_string())?;
            SequenceStore::new(self.core.paths().sequences.clone())
                .create(Collection::Sequences, name, definition)
                .await
                .map(|_| ())
                .map_err(|error| error.to_string())
        })
    }

    fn confirm_continue<'a>(
        &'a self,
        node: &'a Node,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<bool, String>> {
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(false);
            }
            let answer = self
                .core
                .prompts()
                .ask(
                    ferrosky_app::prompt::PromptKind::Confirm,
                    "Sequence confirmation",
                    prompt_text(node)?,
                    vec!["Continue sequence".into(), "Stop sequence".into()],
                    // Like N.I.N.A., an unanswered message box never stops an unattended
                    // run. The prompt stays open for a night and then continues.
                    0,
                    Duration::from_hours(24),
                    cancel,
                )
                .await;
            Ok(answer == 0)
        })
    }

    fn numeric(&self, node: &Node, key: &str) -> Result<f64, String> {
        let value = node
            .params
            .get(key)
            .ok_or_else(|| format!("{} requires {key}", node.kind))?;
        self.resolve(node.id, value)?
            .as_f64()
            .filter(|value| value.is_finite())
            .ok_or_else(|| format!("{} requires a finite numeric {key}", node.kind))
    }

    fn unclean_cancel(&self, id: Uuid) -> Option<String> {
        self.plugins.take_unanswered(id)
    }

    fn node_changed(&self, id: Uuid, state: &NodeState) {
        self.core.emit_sequence_node(id, state.clone());
    }

    fn run_changed(&self, status: RunStatus) {
        self.core.coord().set_sequence_state(Some(match status {
            RunStatus::Ready => SequenceRunStateDto::Ready,
            RunStatus::Running => SequenceRunStateDto::Running,
            RunStatus::Finished => SequenceRunStateDto::Finished,
            RunStatus::Failed => SequenceRunStateDto::Failed,
            RunStatus::Stopped => SequenceRunStateDto::Stopped,
        }));
        if status == RunStatus::Running {
            self.safety_seen.store(false, Ordering::Relaxed);
            self.recovery.reset();
            *self.exposure_counts.lock() = ExposureCounts::default();
            *self.focus_failure.lock() = None;
            self.gate.reset(self);
            self.focus_triggers.reset(&self.core);
            self.variables.apply_restored();
        } else {
            self.scheduler.finish(&self.core, status);
            self.dome.run_ended(&self.core);
        }
        self.core.emit_sequence_state(status);
    }
}

fn expressions<'a>(values: impl IntoIterator<Item = &'a Value>) -> Result<bool, String> {
    let mut found = false;
    for value in values {
        found |= match value {
            Value::Object(object) if object.len() == 1 && object.contains_key("expr") => {
                let source = object
                    .get("expr")
                    .and_then(Value::as_str)
                    .ok_or("expr must contain a string")?;
                Expression::parse(source).map_err(|error| error.to_string())?;
                true
            }
            Value::Object(object) => expressions(object.values())?,
            Value::Array(array) => expressions(array)?,
            _ => false,
        };
    }
    Ok(found)
}

impl Context for AppHost {
    fn symbol(&self, name: &str) -> Option<ExprValue> {
        match name {
            "camera.temperatureC" => self
                .core
                .equipment()
                .camera()?
                .state()
                .status?
                .temperature_c
                .map(ExprValue::Float),
            "mount.raDeg" => Some(ExprValue::Float(
                self.core
                    .equipment()
                    .mount()?
                    .state()
                    .status?
                    .pointing()?
                    .ra
                    .deg(),
            )),
            "mount.decDeg" => Some(ExprValue::Float(
                self.core
                    .equipment()
                    .mount()?
                    .state()
                    .status?
                    .pointing()?
                    .dec
                    .deg(),
            )),
            "guider.rmsArcsec" => Some(ExprValue::Float(
                self.core.guider().status().rms?.total_arcsec,
            )),
            "safety.safe" => self.safety().ok().map(ExprValue::Bool),
            "group.role" => Some(ExprValue::Text(
                match self.core.coord().role() {
                    ferrosky_proto::InstanceRole::Leader => "leader",
                    ferrosky_proto::InstanceRole::Follower => "follower",
                    ferrosky_proto::InstanceRole::Standalone => "standalone",
                }
                .to_owned(),
            )),
            "group.targetName" => self
                .core
                .coord()
                .shared_target()
                .and_then(|target| target.name)
                .map(ExprValue::Text),
            "group.targetRaDeg" => self
                .core
                .coord()
                .shared_target()
                .map(|target| ExprValue::Float(target.ra_deg)),
            "group.targetDecDeg" => self
                .core
                .coord()
                .shared_target()
                .map(|target| ExprValue::Float(target.dec_deg)),
            _ => None,
        }
    }

    fn now(&self) -> jiff::Timestamp {
        self.core.clock().now()
    }

    fn time_zone(&self) -> jiff::tz::TimeZone {
        self.core.clock().zone()
    }
}

pub(super) fn message(problem: ApiProblem) -> String {
    let problem = problem.0;
    let detail = problem.detail.unwrap_or(problem.title);
    if let Some(errors) = problem.extensions.get("errors") {
        format!("{}: {detail}: {errors}", problem.code.as_str())
    } else {
        format!("{}: {detail}", problem.code.as_str())
    }
}

fn failed(kind: ErrorKind, message: String) -> JobOutcome {
    JobOutcome::Failed {
        kind,
        message,
        extra: Map::new(),
    }
}

fn prompt_text(node: &Node) -> Result<&str, String> {
    node.params
        .get("text")
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty())
        .ok_or_else(|| "sequence confirmation requires text".into())
}

fn library_name(node: &Node) -> Result<&str, String> {
    node.params
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty() && name.len() <= 256 && !name.chars().any(char::is_control))
        .ok_or_else(|| "save sequence requires a library name with 1–256 UTF-8 bytes".into())
}

fn unsupported(kind: &str) -> String {
    format!("sequence type {kind} is not executable in this build")
}

fn expression_number(value: f64) -> Result<Value, String> {
    // Keep an integral expression usable in typed integer fields such as capture count.
    const I64_EXCLUSIVE_MAX: f64 = 9_223_372_036_854_775_808.0;
    if value.fract() == 0.0 && (-I64_EXCLUSIVE_MAX..I64_EXCLUSIVE_MAX).contains(&value) {
        #[expect(
            clippy::cast_possible_truncation,
            reason = "integer range and fraction checked above"
        )]
        let integer = value as i64;
        return Ok(Value::Number(Number::from(integer)));
    }
    Number::from_f64(value)
        .map(Value::Number)
        .ok_or_else(|| "expression result must be finite".to_owned())
}

fn positive_count(value: f64) -> Result<u64, String> {
    if !(1.0..=f64::from(u32::MAX)).contains(&value) || value.fract() != 0.0 {
        return Err("count must be a positive whole number".to_owned());
    }
    #[expect(
        clippy::cast_sign_loss,
        clippy::cast_possible_truncation,
        reason = "integer range checked above"
    )]
    Ok(value as u64)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SafetyReading {
    Safe,
    Unsafe,
    /// The monitor reported during this run and has stopped reporting.
    Lost,
    /// No monitor has reported during this run.
    Absent,
}

/// Poll until conditions are safe, the limit passes or the run is cancelled.
///
/// A lost monitor counts as unsafe: the run waits for it to report again within the same
/// limit. `notify` receives each change of what is being waited for.
pub(super) async fn wait_until_safe(
    mut read: impl FnMut() -> SafetyReading,
    limit: Duration,
    poll: Duration,
    cancel: &CancellationToken,
    mut notify: impl FnMut(&str),
) -> Result<(), String> {
    let deadline = tokio::time::Instant::now() + limit;
    let mut last = None;
    loop {
        let reading = read();
        if matches!(reading, SafetyReading::Safe | SafetyReading::Absent) {
            return Ok(());
        }
        if last != Some(reading) {
            notify(if reading == SafetyReading::Lost {
                "the safety monitor stopped reporting; waiting for it to return"
            } else {
                "waiting for safe conditions"
            });
            last = Some(reading);
        }
        let now = tokio::time::Instant::now();
        if now >= deadline {
            let seconds = limit.as_secs_f64();
            return Err(if reading == SafetyReading::Lost {
                format!("the safety monitor did not report again within {seconds} s")
            } else {
                format!("conditions stayed unsafe for {seconds} s")
            });
        }
        tokio::select! {
            () = cancel.cancelled() => return Ok(()),
            () = tokio::time::sleep((deadline - now).min(poll)) => {}
        }
    }
}

/// Arguments of a trigger call, shared by the handler function types.
#[derive(Clone, Copy)]
pub(super) struct TriggerCall<'a> {
    pub(super) trigger: &'a Node,
    pub(super) item: &'a Node,
    pub(super) phase: Phase,
    pub(super) flip: Option<&'a Node>,
    pub(super) cancel: &'a CancellationToken,
}

type ExecuteFn =
    for<'a> fn(&'a AppHost, &'a Node, &'a CancellationToken) -> BoxFuture<'a, Result<(), String>>;
/// Validation receives whether the parameters contain expressions, which are checked at use.
type ValidateFn = fn(&AppHost, &Node, bool) -> Result<(), String>;
type ConditionFn =
    for<'a> fn(&'a AppHost, &'a Node, Duration) -> BoxFuture<'a, Result<bool, String>>;
type TriggerFn = for<'a> fn(&'a AppHost, TriggerCall<'a>) -> BoxFuture<'a, Result<(), String>>;
type DecisionFn = for<'a> fn(&'a AppHost, TriggerCall<'a>) -> BoxFuture<'a, Result<bool, String>>;

/// Application implementation of one sequence kind.
///
/// The engine's registry describes a kind; this table executes it. A plugin that registers
/// a kind contributes one handler with [`Handlers::register`] instead of editing a `match`.
#[derive(Clone, Copy, Default)]
pub(super) struct Handler {
    /// Run an instruction.
    pub(super) execute: Option<ExecuteFn>,
    /// Check an enabled node before a run and on live edits.
    pub(super) validate: Option<ValidateFn>,
    /// Evaluate a condition with the time since its block started.
    pub(super) condition: Option<ConditionFn>,
    /// Act around an item in each phase.
    pub(super) trigger: Option<TriggerFn>,
    /// Whether the trigger is due as the source of a staged or custom trigger.
    pub(super) source_due: Option<DecisionFn>,
    /// Own action between the stages of a staged trigger; returns whether it happened.
    pub(super) staged: Option<DecisionFn>,
}

/// Lookup table from sequence kind to application handler.
pub(super) struct Handlers(HashMap<String, Handler>);

impl Handlers {
    /// Add a handler for a kind.
    ///
    /// # Errors
    /// The kind already has a handler.
    pub(super) fn register(&mut self, kind: &str, handler: Handler) -> Result<(), String> {
        match self.0.entry(kind.to_owned()) {
            std::collections::hash_map::Entry::Occupied(_) => {
                Err(format!("sequence kind {kind} already has a handler"))
            }
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(handler);
                Ok(())
            }
        }
    }

    /// Kinds of plugins come and go, so all of them share one handler.
    fn get(&self, kind: &str) -> Option<&Handler> {
        self.0
            .get(kind)
            .or_else(|| plugin_kind(kind).map(|_| &plugin::HANDLER))
    }

    fn add(&mut self, kinds: &[&str], handler: Handler) {
        for kind in kinds {
            // Specific registrations come before the module families that also claim them,
            // so the first registration wins.
            let _ = self.register(kind, handler);
        }
    }

    fn builtin(registry: &Registry) -> Self {
        let mut table = Self(HashMap::new());
        table.instructions();
        table.utility_instructions();
        table.acquisition_instructions();
        table.guider_instructions();
        table.conditions();
        table.triggers();
        table.observing_triggers();
        table.capture_triggers();
        table.focus_triggers();
        for item in registry.list() {
            table.families(&item.kind);
        }
        table
    }

    fn instructions(&mut self) {
        self.add(
            &["equipment.switchProfile"],
            Handler {
                execute: Some(|host, node, cancel| Box::pin(profile::execute(host, node, cancel))),
                validate: Some(|host, node, _| profile::validate(host, node)),
                ..Handler::default()
            },
        );
        self.add(
            &["focuser.moveFocuserByTemperature"],
            Handler {
                execute: Some(|host, node, cancel| {
                    Box::pin(host.recovery.move_focuser(host, node, cancel))
                }),
                validate: Some(|host, node, expression| {
                    if expression {
                        Ok(())
                    } else {
                        recovery::validate(host, node)
                    }
                }),
                ..Handler::default()
            },
        );
        self.add(
            &["focuser.moveFocuserAbsolute", "focuser.moveFocuserRelative"],
            Handler {
                execute: Some(|host, node, cancel| {
                    Box::pin(async move {
                        observatory::execute(host, node, cancel).await?;
                        host.recovery.focused(&host.core);
                        Ok(())
                    })
                }),
                validate: Some(validate_observatory),
                ..Handler::default()
            },
        );
        self.add(
            &["autofocus.runAutofocus"],
            Handler {
                execute: Some(|host, node, cancel| {
                    Box::pin(async move { host.run_autofocus(host.params(node)?, cancel).await })
                }),
                validate: Some(|host, node, expression| {
                    if expression {
                        Ok(())
                    } else {
                        host.params::<RunRequest>(node).map(|_| ())
                    }
                }),
                ..Handler::default()
            },
        );
        self.add(
            &["utility.externalScript"],
            Handler {
                execute: Some(|host, node, cancel| {
                    Box::pin(async move {
                        script::execute(&host.core.config().sequence_commands, node, cancel).await
                    })
                }),
                validate: Some(|host, node, _| {
                    script::validate(&host.core.config().sequence_commands, node)
                }),
                ..Handler::default()
            },
        );
    }

    fn acquisition_instructions(&mut self) {
        self.add(
            &[
                "plateSolve.center",
                "plateSolve.centerAndRotate",
                "plateSolve.solveAndSync",
                "plateSolve.solveAndRotate",
            ],
            Handler {
                execute: Some(|host, node, cancel| Box::pin(host.plate_solve(node, cancel))),
                validate: Some(validate_plate_solve),
                ..Handler::default()
            },
        );
        self.add(
            &[
                "imaging.takeExposure",
                "imaging.takeManyExposures",
                "imaging.takeSubframeExposure",
            ],
            Handler {
                execute: Some(|host, node, cancel| Box::pin(host.capture(node, cancel))),
                validate: Some(|host, node, expression| {
                    if expression {
                        Ok(())
                    } else {
                        host.validate_capture(node)
                    }
                }),
                ..Handler::default()
            },
        );
        self.add(
            &["mount.slew", "mount.slewAltAz"],
            Handler {
                execute: Some(|host, node, cancel| Box::pin(host.slew(node, cancel))),
                validate: Some(|host, node, expression| {
                    if !expression {
                        mount::build_slew_target(&host.params(node)?).map_err(message)?;
                    }
                    Ok(())
                }),
                ..Handler::default()
            },
        );
    }

    fn utility_instructions(&mut self) {
        self.add(
            &["mount.park", "mount.home"],
            Handler {
                execute: Some(|host, node, cancel| Box::pin(host.park_or_home(node, cancel))),
                validate: Some(|_, _, _| Ok(())),
                ..Handler::default()
            },
        );
        self.add(
            &["mount.unpark"],
            Handler {
                execute: Some(|host, node, cancel| Box::pin(host.unpark(node, cancel))),
                validate: Some(|_, _, _| Ok(())),
                ..Handler::default()
            },
        );
        self.add(
            &["utility.annotation"],
            Handler {
                execute: Some(|_, _, _| Box::pin(async { Ok(()) })),
                validate: Some(|_, _, _| Ok(())),
                ..Handler::default()
            },
        );
        self.add(
            &["safety.waitUntilSafe"],
            Handler {
                execute: Some(|host, _, cancel| Box::pin(host.wait_for_safety(cancel))),
                validate: Some(|_, _, _| Ok(())),
                ..Handler::default()
            },
        );
        // The engine executes these; the application checks their parameters.
        self.add(
            &["utility.saveSequence"],
            Handler {
                validate: Some(|_, node, _| library_name(node).map(|_| ())),
                ..Handler::default()
            },
        );
        self.add(
            &["utility.messageBox"],
            Handler {
                validate: Some(|_, node, _| prompt_text(node).map(|_| ())),
                ..Handler::default()
            },
        );
    }

    fn guider_instructions(&mut self) {
        self.add(
            &["guider.start"],
            Handler {
                execute: Some(|host, node, cancel| {
                    Box::pin(async move {
                        recovery::connect_guider(host, cancel).await?;
                        let job =
                            guider::start_job(&host.core, &host.params(node)?).map_err(message)?;
                        host.wait(job, cancel).await
                    })
                }),
                validate: Some(|host, node, expression| {
                    if expression {
                        Ok(())
                    } else {
                        host.params::<GuiderStartRequest>(node).map(|_| ())
                    }
                }),
                ..Handler::default()
            },
        );
        self.add(
            &["guider.stop"],
            Handler {
                execute: Some(|host, _, cancel| Box::pin(host.stop_guiding(cancel))),
                validate: Some(|_, _, _| Ok(())),
                ..Handler::default()
            },
        );
        self.add(
            &["guider.dither"],
            Handler {
                execute: Some(|host, node, cancel| {
                    Box::pin(async move { host.dither(&host.params(node)?, cancel).await })
                }),
                validate: Some(|host, node, expression| {
                    if expression {
                        Ok(())
                    } else {
                        host.params::<DitherRequest>(node).map(|_| ())
                    }
                }),
                ..Handler::default()
            },
        );
        self.add(
            &["peer.waitForGroup", "peer.signal", "peer.waitForSignal"],
            Handler {
                execute: Some(|host, node, cancel| Box::pin(peer::execute(host, node, cancel))),
                validate: Some(peer::validate),
                ..Handler::default()
            },
        );
        self.add(
            &["polar.alignment"],
            Handler {
                execute: Some(|host, node, cancel| Box::pin(host.polar_alignment(node, cancel))),
                validate: Some(|host, node, expression| {
                    if expression {
                        Ok(())
                    } else {
                        host.params::<PolarStartRequest>(node).map(|_| ())
                    }
                }),
                ..Handler::default()
            },
        );
    }

    fn conditions(&mut self) {
        self.add(
            &["condition.schedulerVisit"],
            Handler {
                validate: Some(|_, node, _| {
                    if node.params.is_empty() {
                        Ok(())
                    } else {
                        Err("scheduler visit condition takes no parameters".into())
                    }
                }),
                condition: Some(|host, _, _| {
                    Box::pin(async move { Ok(host.core.scheduler().visit_valid()) })
                }),
                ..Handler::default()
            },
        );
        self.add(
            &["condition.loopWhile"],
            Handler {
                validate: Some(|_, node, _| {
                    Expression::parse(AppHost::loop_expression(node)?)
                        .map(|_| ())
                        .map_err(|error| error.to_string())
                }),
                condition: Some(|host, node, _| {
                    Box::pin(async move {
                        host.evaluate(node.id, AppHost::loop_expression(node)?)?
                            .to_bool()
                            .map_err(|error| error.to_string())
                    })
                }),
                ..Handler::default()
            },
        );
        self.add(
            &["condition.whileSafe"],
            Handler {
                validate: Some(|_, _, _| Ok(())),
                condition: Some(|host, _, _| Box::pin(async move { host.safety() })),
                ..Handler::default()
            },
        );
        self.add(
            &["condition.whileUnsafe"],
            Handler {
                validate: Some(|_, _, _| Ok(())),
                condition: Some(|host, _, _| {
                    Box::pin(async move { host.safety().map(|safe| !safe) })
                }),
                ..Handler::default()
            },
        );
    }

    fn triggers(&mut self) {
        self.add(
            &["trigger.triggerOnUnsafe"],
            Handler {
                trigger: Some(|host, call| {
                    Box::pin(host.wait_for_safety_recovery(call.trigger, call.cancel))
                }),
                validate: Some(|host, node, expression| {
                    if node.params.keys().any(|key| key != "maxWaitS") {
                        return Err("Trigger on Unsafe only accepts maxWaitS".into());
                    }
                    if expression {
                        Ok(())
                    } else {
                        host.unsafe_wait(node).map(|_| ())
                    }
                }),
                source_due: Some(|host, _| Box::pin(async move { Ok(host.unsafe_now()) })),
                ..Handler::default()
            },
        );
        self.add(
            &["trigger.customTrigger"],
            Handler {
                validate: Some(|_, node, _| AppHost::validate_custom_trigger(node)),
                ..Handler::default()
            },
        );
        self.add(
            &["trigger.synchronizeDome"],
            Handler {
                trigger: Some(|host, call| {
                    Box::pin(async move {
                        if call.phase == Phase::Before {
                            host.core
                                .dome_follower()
                                .trigger(&host.core, call.cancel)
                                .await
                        } else {
                            Ok(())
                        }
                    })
                }),
                validate: Some(|_, node, _| dome::validate(node)),
                ..Handler::default()
            },
        );
        self.add(
            &["trigger.reconnect"],
            Handler {
                trigger: Some(|host, call| {
                    Box::pin(async move {
                        if recovery::watches_all(call.trigger) {
                            // Before an item, and before a failed item's next attempt.
                            if call.phase != Phase::After {
                                host.recovery
                                    .reconnect_lost(host, call.item, call.cancel)
                                    .await;
                            }
                            Ok(())
                        } else if call.phase == Phase::Before {
                            recovery::before(host, call.trigger, call.cancel).await
                        } else {
                            Ok(())
                        }
                    })
                }),
                validate: Some(|host, node, _| recovery::validate(host, node)),
                ..Handler::default()
            },
        );
        self.add(
            &["trigger.reconnectOnDownloadFailure"],
            Handler {
                trigger: Some(|host, call| {
                    Box::pin(async move {
                        if call.phase == Phase::Failed {
                            host.recovery
                                .on_failure(host, call.item, call.cancel)
                                .await
                                .map(|_| ())
                        } else {
                            Ok(())
                        }
                    })
                }),
                validate: Some(|host, node, _| recovery::validate(host, node)),
                ..Handler::default()
            },
        );
    }

    fn capture_triggers(&mut self) {
        self.add(
            &["trigger.ditherAfterExposures"],
            Handler {
                trigger: Some(|host, call| {
                    Box::pin(async move {
                        if call.phase == Phase::After
                            && host.exposure_threshold(call.trigger, call.item.id)?
                        {
                            host.dither(&DitherRequest::default(), call.cancel).await
                        } else {
                            Ok(())
                        }
                    })
                }),
                validate: Some(|host, node, expression| {
                    if expression {
                        Ok(())
                    } else {
                        host.dither_count(node).map(|_| ())
                    }
                }),
                ..Handler::default()
            },
        );
    }

    fn observing_triggers(&mut self) {
        self.add(
            &["trigger.meridianFlip", "trigger.programmableMeridianFlip"],
            Handler {
                trigger: Some(|host, call| {
                    Box::pin(async move {
                        if call.phase == Phase::Before {
                            flip::before(host, call.trigger, call.item, call.cancel).await
                        } else {
                            Ok(())
                        }
                    })
                }),
                staged: Some(|host, call| {
                    Box::pin(async move {
                        if call.phase == Phase::Before {
                            flip::run(host, call.trigger, call.item, call.cancel).await
                        } else {
                            Ok(false)
                        }
                    })
                }),
                validate: Some(|host, node, _| flip::validate(host, node)),
                source_due: Some(|host, call| {
                    Box::pin(async move {
                        if call.phase == Phase::Before {
                            flip::capture_window_near(host, call.trigger, call.item, Duration::ZERO)
                        } else {
                            Ok(false)
                        }
                    })
                }),
                ..Handler::default()
            },
        );
        self.add(
            &["trigger.centerAfterDrift"],
            Handler {
                trigger: Some(|host, call| Box::pin(host.drift_trigger(call))),
                validate: Some(|host, node, expression| {
                    if expression {
                        Ok(())
                    } else {
                        drift::validate(host, node)
                    }
                }),
                ..Handler::default()
            },
        );
        self.add(
            &["trigger.restoreGuiding"],
            Handler {
                trigger: Some(|host, call| {
                    Box::pin(async move {
                        if call.phase == Phase::Before && host.is_light_capture(call.item)? {
                            host.restore_guiding(call.cancel).await
                        } else {
                            Ok(())
                        }
                    })
                }),
                // The trigger connects the profile's guider itself, like `guider.start`.
                validate: Some(|_, _, _| Ok(())),
                source_due: Some(|host, call| {
                    Box::pin(async move {
                        Ok(call.phase == Phase::Before && host.is_light_capture(call.item)?)
                    })
                }),
                ..Handler::default()
            },
        );
    }

    fn focus_triggers(&mut self) {
        let trigger: TriggerFn = |host, call| Box::pin(host.autofocus_trigger(call));
        let source_due: DecisionFn = |host, call| Box::pin(host.autofocus_due(call));
        self.add(
            &["trigger.autofocusAfterFilterChange"],
            Handler {
                trigger: Some(trigger),
                source_due: Some(source_due),
                validate: Some(|host, node, _| focus::validate(host, node)),
                ..Handler::default()
            },
        );
        self.add(
            &[
                "trigger.autofocusAfterHfrIncrease",
                "trigger.autofocusAfterTime",
                "trigger.autofocusAfterTemperatureChange",
            ],
            Handler {
                trigger: Some(trigger),
                source_due: Some(source_due),
                validate: Some(|host, node, expression| {
                    if expression {
                        Ok(())
                    } else {
                        focus::validate(host, node)
                    }
                }),
                ..Handler::default()
            },
        );
        self.add(
            &["trigger.autofocusAfterExposures"],
            Handler {
                trigger: Some(trigger),
                source_due: Some(source_due),
                validate: Some(|host, node, expression| {
                    if expression {
                        Ok(())
                    } else {
                        host.focus_count(node).map(|_| ())
                    }
                }),
                ..Handler::default()
            },
        );
    }

    /// Kinds implemented by a module that recognizes its own family of kinds.
    fn families(&mut self, kind: &str) {
        let handler = if timing::is_wait(kind) {
            Handler {
                execute: Some(|host, node, cancel| Box::pin(timing::execute(host, node, cancel))),
                validate: Some(validate_timing),
                ..Handler::default()
            }
        } else if timing::is_condition(kind) {
            Handler {
                condition: Some(|host, node, elapsed| {
                    Box::pin(timing::condition(host, node, elapsed))
                }),
                validate: Some(validate_timing),
                ..Handler::default()
            }
        } else if variables::supports(kind) {
            Handler {
                execute: Some(|host, node, _| {
                    Box::pin(async move { host.variables.execute(node, &host.scene()) })
                }),
                validate: Some(|_, node, _| variables::validate(node)),
                ..Handler::default()
            }
        } else if dome::supports(kind) {
            Handler {
                execute: Some(|host, node, cancel| {
                    Box::pin(host.dome.execute(&host.core, node, cancel))
                }),
                validate: Some(|_, node, _| dome::validate(node)),
                ..Handler::default()
            }
        } else if flats::supports(kind) {
            Handler {
                execute: Some(|host, node, cancel| Box::pin(flats::execute(host, node, cancel))),
                validate: Some(|host, node, expression| {
                    if expression {
                        Ok(())
                    } else {
                        flats::validate(host, node)
                    }
                }),
                ..Handler::default()
            }
        } else if observatory::supports(kind) {
            Handler {
                execute: Some(|host, node, cancel| {
                    Box::pin(observatory::execute(host, node, cancel))
                }),
                validate: Some(validate_observatory),
                ..Handler::default()
            }
        } else {
            return;
        };
        self.add(&[kind], handler);
    }
}

fn validate_observatory(host: &AppHost, node: &Node, expression: bool) -> Result<(), String> {
    if expression {
        Ok(())
    } else {
        observatory::validate(host, node)
    }
}

fn validate_timing(host: &AppHost, node: &Node, expression: bool) -> Result<(), String> {
    if expression {
        Ok(())
    } else {
        timing::validate(host, node)
    }
}

fn validate_plate_solve(host: &AppHost, node: &Node, expression: bool) -> Result<(), String> {
    if expression {
        return Ok(());
    }
    let options = AppHost::plate_solve_params(node);
    match node.kind.as_str() {
        "plateSolve.solveAndSync" => host
            .params::<ferrosky_proto::CaptureSolveRequest>(&options)
            .map(|_| ()),
        "plateSolve.solveAndRotate" => host.params::<SolveRotation>(&options).map(|_| ()),
        _ => host
            .params::<ferrosky_proto::CenterRequest>(&options)
            .map(|_| ()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrosky_sequencer::registry::{Availability, ItemCategory};

    #[test]
    fn every_available_kind_has_the_handler_its_category_needs() {
        let registry = Registry::default();
        let handlers = Handlers::builtin(&registry);
        let engine = ["utility.wait", "condition.loopCount"];
        for item in registry.list() {
            let kind = item.kind.as_str();
            if item.traits.container || engine.contains(&kind) {
                continue;
            }
            let handler = handlers.get(kind);
            let available = item.availability == Availability::Available;
            assert_eq!(handler.is_some(), available, "{kind}");
            let Some(handler) = handler else { continue };
            assert!(handler.validate.is_some(), "{kind} has no validation");
            match item.category {
                ItemCategory::Instruction
                    if !matches!(kind, "utility.saveSequence" | "utility.messageBox") =>
                {
                    assert!(handler.execute.is_some(), "{kind} cannot execute");
                }
                ItemCategory::Condition => {
                    assert!(handler.condition.is_some(), "{kind} cannot evaluate");
                }
                ItemCategory::Trigger if kind != "trigger.customTrigger" => {
                    assert!(handler.trigger.is_some(), "{kind} cannot trigger");
                }
                _ => {}
            }
            if item.traits.custom_source {
                assert!(handler.source_due.is_some(), "{kind} cannot be a source");
            }
        }
    }

    #[test]
    fn registration_rejects_a_second_handler_for_a_kind() {
        let mut handlers = Handlers::builtin(&Registry::default());
        assert!(handlers.register("mount.park", Handler::default()).is_err());
        assert!(
            handlers
                .register("example.pluginAction", Handler::default())
                .is_ok()
        );
    }

    fn readings(sequence: Vec<SafetyReading>) -> impl FnMut() -> SafetyReading {
        let mut sequence = sequence.into_iter();
        let mut last = SafetyReading::Unsafe;
        move || {
            if let Some(next) = sequence.next() {
                last = next;
            }
            last
        }
    }

    #[tokio::test]
    async fn unsafe_wait_gives_up_after_its_limit() {
        let mut notes = Vec::new();
        let result = wait_until_safe(
            readings(vec![SafetyReading::Unsafe]),
            Duration::from_millis(40),
            Duration::from_millis(5),
            &CancellationToken::new(),
            |note| notes.push(note.to_owned()),
        )
        .await;
        assert!(result.unwrap_err().contains("stayed unsafe"));
        assert_eq!(notes, ["waiting for safe conditions"]);
    }

    #[tokio::test]
    async fn a_lost_monitor_is_awaited_and_reported() {
        let mut notes = Vec::new();
        wait_until_safe(
            readings(vec![
                SafetyReading::Unsafe,
                SafetyReading::Lost,
                SafetyReading::Lost,
                SafetyReading::Safe,
            ]),
            Duration::from_secs(5),
            Duration::from_millis(5),
            &CancellationToken::new(),
            |note| notes.push(note.to_owned()),
        )
        .await
        .unwrap();
        assert_eq!(notes.len(), 2);
        assert!(notes[1].contains("stopped reporting"));
        let error = wait_until_safe(
            readings(vec![SafetyReading::Lost]),
            Duration::from_millis(20),
            Duration::from_millis(5),
            &CancellationToken::new(),
            |_| {},
        )
        .await
        .unwrap_err();
        assert!(error.contains("did not report again"), "{error}");
    }

    #[tokio::test]
    async fn cancellation_ends_the_unsafe_wait() {
        let cancel = CancellationToken::new();
        cancel.cancel();
        wait_until_safe(
            readings(vec![SafetyReading::Unsafe]),
            Duration::from_secs(60),
            Duration::from_secs(1),
            &cancel,
            |_| {},
        )
        .await
        .unwrap();
    }
}
