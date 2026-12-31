// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Application-backed WebSocket events and mount commands.

use crate::auth::{Principal, scoped};
use crate::map::{
    devices::{alt_az, coordinates, descriptor, kind, pulse_direction, state_event, tracking_mode},
    images::{imaging_state, summary},
    instance_dto, job_dto, log_entry_dto, prompt_dto,
};
use crate::problem::{ApiProblem, ApiResult};
use crate::routes::guider::{
    alert_dto, frame_dto, measured_step_dto, settle_progress_dto, settle_result_dto, star_lost_dto,
    state_dto,
};
use crate::routes::polar::{
    ended_event_dto, frame_event_dto, measurement_event_dto, progress_event_dto, step_event_dto,
};
use crate::routes::polar_adjuster::step_dto;
use crate::ws::{EventSource, ReplayGap, TopicFilter, WsCommandHandler, ws_route};
use axum::routing::MethodRouter;
use ferrosky_app::CoreHandle;
use ferrosky_app::events::{Event, JournalEntry, ProfileEvent};
use ferrosky_app::guider::{self as app_guider, GuiderEvent};
use ferrosky_app::jobs::JobEvent;
use ferrosky_app::polar::PolarEvent;
use ferrosky_app::prompt::PromptEvent;
use ferrosky_equipment::{
    DisconnectReason as DomainReason, EquipmentEvent, FilterSlot, SlewTarget,
};
use ferrosky_guiding::GuiderNotification;
use ferrosky_imaging::{CameraSlot, ImagingEvent};
use ferrosky_proto::{
    CaptureCamera, ClientCommand, DeviceAvailableChangedEvent, DeviceConnectedEvent,
    DeviceDisconnectedEvent, DeviceFaultedEvent, DisconnectReason, EmptyEvent, EventFrame,
    FilterPositionDto, FilterWheelChangedEvent, FocuserMovedEvent, GuiderSettleEvent, IdEvent,
    ImageDeletedEvent, ImageSaveFailedEvent, InstanceInfo, JobProgress, JobProgressEvent,
    LiveViewFrameEvent, MountSlewFinishedEvent, MountSlewStartedEvent, MountTrackingChangedEvent,
    Problem, ProblemCode, PromptState, Scope, SettingsChangedEvent, SettlePhase, Timestamp,
};
use ferrosky_sequencer::runtime::{SequenceChangedEvent, SequenceNodeEvent, SequenceRunEvent};
use futures::future::BoxFuture;
use serde::Serialize;
use serde_json::Value;
use std::sync::Arc;
use tokio::sync::broadcast;
use uuid::Uuid;

struct CoreSource {
    core: CoreHandle,
    frames: broadcast::Sender<EventFrame>,
    forward: tokio::task::JoinHandle<()>,
}

impl CoreSource {
    fn new(core: &CoreHandle) -> Self {
        let core = core.clone();
        let (frames, _) = broadcast::channel(1024);
        let mut entries = core.journal().subscribe();
        let stop = core.shutdown_token();
        let tx = frames.clone();
        let source_core = core.clone();
        let forward = tokio::spawn(async move {
            loop {
                tokio::select! {
                    () = stop.cancelled() => break,
                    entry = entries.recv() => match entry {
                        Ok(entry) => {
                            if tx.receiver_count() > 0
                                && let Some(frame) = encode(&source_core, &entry, None)
                            {
                                let _ = tx.send(frame);
                            }
                        }
                        // The next frame's sequence exposes the missing range to the session.
                        Err(broadcast::error::RecvError::Lagged(_)) => {}
                        Err(broadcast::error::RecvError::Closed) => break,
                    },
                }
            }
        });
        Self {
            core,
            frames,
            forward,
        }
    }
}

impl Drop for CoreSource {
    fn drop(&mut self) {
        self.forward.abort();
    }
}

impl EventSource for CoreSource {
    fn last_seq(&self) -> u64 {
        self.core.journal().last_seq()
    }

    fn session_id(&self) -> Uuid {
        self.core.session_id()
    }

    fn instance(&self) -> InstanceInfo {
        instance_dto(&self.core)
    }

    fn replay(&self, after: u64, filter: &TopicFilter) -> Result<Vec<EventFrame>, ReplayGap> {
        replay(&self.core, after, filter, usize::MAX)
    }

    fn subscribe(&self) -> broadcast::Receiver<EventFrame> {
        self.frames.subscribe()
    }

    fn state_key(&self, frame: &EventFrame) -> Option<String> {
        match frame.topic.as_str() {
            "device.state" => Some(format!(
                "device.state:{}",
                frame.data.get("kind")?.as_str()?
            )),
            "job.progress" => Some(format!("job.progress:{}", frame.data.get("id")?.as_str()?)),
            "sequence.state" => Some("sequence.state".to_owned()),
            "liveView.frame" => Some(format!(
                "liveView.frame:{}",
                frame.data.get("camera")?.as_str()?
            )),
            "guider.frame" => Some(frame.topic.clone()),
            "polar.progress" | "polar.frame" => Some(format!(
                "{}:{}",
                frame.topic,
                frame.data.get("sessionId")?.as_str()?
            )),
            "coord.phase" => Some(format!("coord.phase:{}", frame.data.get("id")?.as_str()?)),
            "plugin.state" => Some(format!("plugin.state:{}", frame.data.get("id")?.as_str()?)),
            topic
                if ferrosky_proto::topic_def(topic)
                    .is_some_and(|topic| topic.class == ferrosky_proto::TopicClass::State) =>
            {
                Some(frame.topic.clone())
            }
            _ => None,
        }
    }

    fn shutdown(&self) -> BoxFuture<'_, ()> {
        Box::pin(self.core.shutdown_token().cancelled_owned())
    }
}

struct Commands(CoreHandle);

impl WsCommandHandler for Commands {
    fn handle(&self, _: &Principal, msg: ClientCommand) -> BoxFuture<'_, ApiResult<Value>> {
        Box::pin(async move {
            let ClientCommand::MountJog {
                direction,
                rate_deg_s,
            } = msg;
            self.0
                .mount_jog(pulse_direction(direction), rate_deg_s)
                .map_err(ApiProblem::from)?;
            Ok(serde_json::json!({}))
        })
    }
}

/// Authenticated WebSocket upgrade for the Ferrosky event stream and control commands.
#[utoipa::path(
    get,
    path = "/ws",
    operation_id = "eventStream",
    tag = "Events",
    security(("bearer" = ["read"])),
    responses(
        (status = 101, description = "Switching protocols to ferrosky.v1"),
        (status = 400, description = "Invalid WebSocket upgrade", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Authentication required", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Client address or scope forbidden", body = Problem, content_type = "application/problem+json")
    )
)]
pub fn route(core: &CoreHandle) -> MethodRouter {
    let source = event_source(core);
    scoped(
        ws_route(source, Arc::new(Commands(core.clone()))),
        Scope::Read,
    )
}

/// The journal-backed event source (also used by the MCP backend).
pub(crate) fn event_source(core: &CoreHandle) -> Arc<dyn EventSource> {
    Arc::new(CoreSource::new(core))
}

pub(crate) fn replay(
    core: &CoreHandle,
    after: u64,
    filter: &TopicFilter,
    limit: usize,
) -> Result<Vec<EventFrame>, ReplayGap> {
    let entries = core
        .journal()
        .after(after)
        .map_err(|(from, to)| ReplayGap { from, to })?;
    Ok(entries
        .iter()
        .filter_map(|(_, entry)| encode(core, entry, Some(filter)))
        .take(limit)
        .collect())
}

struct Encoder<'a> {
    entry: &'a JournalEntry,
    filter: Option<&'a TopicFilter>,
}

impl Encoder<'_> {
    fn frame<T: Serialize>(&self, topic: &str, payload: impl FnOnce() -> T) -> Option<EventFrame> {
        if self.filter.is_some_and(|filter| !filter.matches(topic)) {
            return None;
        }
        Some(EventFrame {
            seq: self.entry.seq,
            at: Timestamp(self.entry.at),
            topic: topic.to_owned(),
            data: serde_json::to_value(payload()).ok()?,
        })
    }

    /// Like [`Self::frame`] for payloads that may fail to map (no frame then).
    fn frame_opt<T: Serialize>(
        &self,
        topic: &str,
        payload: impl FnOnce() -> Option<T>,
    ) -> Option<EventFrame> {
        if self.filter.is_some_and(|filter| !filter.matches(topic)) {
            return None;
        }
        let payload = payload()?;
        self.frame(topic, || payload)
    }

    fn empty(&self, topic: &str) -> Option<EventFrame> {
        self.frame(topic, EmptyEvent::default)
    }
}

fn encode(
    core: &CoreHandle,
    entry: &JournalEntry,
    filter: Option<&TopicFilter>,
) -> Option<EventFrame> {
    let out = Encoder { entry, filter };
    match &entry.event {
        Event::Equipment(event) => equipment(core, &out, event),
        Event::UsbInventoryChanged => out.empty("device.usbChanged"),
        Event::DeviceNamesChanged => out.empty("device.namesChanged"),
        Event::UpdateChanged => out.empty("update.changed"),
        Event::PlateSolversChanged => {
            out.frame("platesolve.solversChanged", || core.plate_solver_status())
        }
        Event::Imaging(event) => imaging(&out, event),
        Event::Guider(event) => guider(core, &out, event),
        Event::Polar(event) => polar(core, &out, event),
        Event::PolarAdjuster => out.frame("polar.adjuster", || core.polar_adjuster().snapshot()),
        Event::PolarController => out.frame("polar.controllerRequest", || {
            core.polar_adjuster().controller_orders()
        }),
        Event::SequenceState(status) => {
            out.frame("sequence.state", || SequenceRunEvent { status: *status })
        }
        Event::SequenceChanged { structure_revision } => {
            out.frame("sequence.changed", || SequenceChangedEvent {
                structure_revision: structure_revision.clone(),
            })
        }
        Event::AutofocusPoint(point) => out.frame("autofocus.point", || point.clone()),
        Event::AutofocusFit(fit) => out.frame("autofocus.fit", || fit.clone()),
        Event::FlatFrame(frame) => out.frame("flats.frame", || frame.as_ref().clone()),
        Event::SequenceWarning(warning) => {
            out.frame("sequence.warning", || warning.as_ref().clone())
        }
        Event::SequenceNode { id, state } => out.frame("sequence.node", || SequenceNodeEvent {
            id: *id,
            state: state.clone(),
        }),
        Event::Job(event) => job(&out, event),
        Event::Profile(event) => profile(&out, event),
        Event::Prompt(PromptEvent::Opened(prompt)) => out.frame("prompt.opened", || {
            prompt_dto(prompt, PromptState::Open, None)
        }),
        Event::Prompt(PromptEvent::Closed {
            prompt,
            answer,
            by_timeout,
            cancelled,
        }) => out.frame("prompt.closed", || {
            let state = if *cancelled {
                PromptState::Cancelled
            } else if *by_timeout {
                PromptState::Expired
            } else {
                PromptState::Answered
            };
            prompt_dto(prompt, state, (!cancelled).then_some(*answer))
        }),
        Event::DeviceState(slot) => out.frame("device.state", || state_event(core, *slot)),
        Event::PlateSolve {
            job_id,
            image_id,
            started,
            result,
        } => out.frame(
            if *started {
                "platesolve.started"
            } else {
                "platesolve.finished"
            },
            || ferrosky_proto::PlateSolveEvent {
                job_id: *job_id,
                image_id: *image_id,
                result: result
                    .as_deref()
                    .and_then(|result| result.as_ref().ok().cloned()),
                error: result
                    .as_deref()
                    .and_then(|result| result.as_ref().err().cloned()),
            },
        ),
        Event::ImagingState => out.frame("imaging.state", || {
            imaging_state(&core.imaging().state().borrow())
        }),
        Event::Log(record) => out.frame("log", || log_entry_dto(record)),
        Event::Coord(event) => coord(&out, event),
        Event::Scheduler(event) => scheduler(&out, event),
        Event::Notification(event) => notification(&out, event),
        Event::Gnss(state) => out.frame("gnss.state", || state.as_ref().clone()),
        Event::Livestack(event) => match event.as_ref() {
            ferrosky_app::livestack::LivestackEvent::Frame(frame) => {
                out.frame("livestack.frame", || frame.clone())
            }
            ferrosky_app::livestack::LivestackEvent::Stack(stack) => {
                out.frame("livestack.stack", || stack.clone())
            }
        },
        Event::Plugin(event) => plugin(&out, event),
    }
}

fn job(out: &Encoder<'_>, event: &JobEvent) -> Option<EventFrame> {
    match event {
        JobEvent::Created(job) => out.frame("job.created", || job_dto(job)),
        JobEvent::Finished(job) => out.frame("job.finished", || job_dto(job)),
        JobEvent::Progress { id, kind, progress } => {
            out.frame("job.progress", || JobProgressEvent {
                id: *id,
                kind: (*kind).to_owned(),
                progress: JobProgress {
                    fraction: progress.fraction,
                    message: progress.message.clone(),
                    detail: progress.detail.clone(),
                },
            })
        }
    }
}

fn plugin(out: &Encoder<'_>, event: &ferrosky_app::plugins::PluginEvent) -> Option<EventFrame> {
    use ferrosky_app::plugins::PluginEvent;
    match event {
        PluginEvent::State(state) => out.frame("plugin.state", || state.clone()),
        PluginEvent::Log(line) => out.frame("plugin.log", || line.clone()),
        PluginEvent::Custom { plugin, name, data } => {
            out.frame(&format!("plugin.{plugin}.{name}"), || data.clone())
        }
    }
}

fn notification(
    out: &Encoder<'_>,
    event: &ferrosky_app::notifications::NotificationEvent,
) -> Option<EventFrame> {
    use ferrosky_app::notifications::NotificationEvent;
    match event {
        NotificationEvent::Delivered(delivery) => {
            out.frame("notification.delivered", || delivery.clone())
        }
        NotificationEvent::Failed(delivery) => {
            out.frame("notification.failed", || delivery.clone())
        }
        NotificationEvent::ReportCreated(summary) => {
            out.frame("report.created", || summary.clone())
        }
    }
}

fn scheduler(
    out: &Encoder<'_>,
    event: &ferrosky_app::scheduler::SchedulerEvent,
) -> Option<EventFrame> {
    use ferrosky_app::scheduler::SchedulerEvent;
    match event {
        SchedulerEvent::Decision(decision) => out.frame("scheduler.decision", || decision.clone()),
        SchedulerEvent::Visit(visit) => out.frame("scheduler.visit", || *visit),
        SchedulerEvent::Progress(progress) => out.frame("scheduler.progress", || progress.clone()),
        SchedulerEvent::Frame(frame) => out.frame("scheduler.frame", || frame.clone()),
        SchedulerEvent::Project(project) => out.frame("scheduler.project", || project.clone()),
    }
}

fn coord(out: &Encoder<'_>, event: &ferrosky_app::coord::CoordEvent) -> Option<EventFrame> {
    use ferrosky_app::coord::CoordEvent;
    match event {
        CoordEvent::Request(request) => out.frame("coord.request", || request.clone()),
        CoordEvent::Phase(phase) => out.frame("coord.phase", || phase.clone()),
        CoordEvent::Notification(note) => out.frame("coord.notification", || note.clone()),
        CoordEvent::Hold(hold) => out.frame("coord.hold", || hold.clone()),
        CoordEvent::Peer(peer) => out.frame("coord.peer", || peer.clone()),
    }
}

fn polar(core: &CoreHandle, out: &Encoder<'_>, event: &PolarEvent) -> Option<EventFrame> {
    match event {
        PolarEvent::Step {
            session_id,
            step,
            index,
        } => out.frame("polar.step", || step_event_dto(*session_id, *step, *index)),
        PolarEvent::Progress {
            session_id,
            status,
            fraction,
        } => out.frame("polar.progress", || {
            progress_event_dto(*session_id, status, *fraction)
        }),
        PolarEvent::Measurement {
            session_id,
            at,
            measurement,
        } => out.frame("polar.measurement", || {
            measurement_event_dto(core, *session_id, Some(*at), measurement)
        }),
        PolarEvent::Frame {
            session_id,
            image_id,
            reference_star,
            correction,
            scale_arcsec_per_px,
        } => out.frame("polar.frame", || {
            frame_event_dto(
                *session_id,
                *image_id,
                *reference_star,
                *correction,
                *scale_arcsec_per_px,
            )
        }),
        PolarEvent::Adjuster {
            session_id,
            at,
            sample_index,
            step,
            automatic,
        } => out.frame("polar.adjusterStep", || {
            step_dto(*session_id, *at, *sample_index, step, *automatic)
        }),
        PolarEvent::Ended { session_id, end } => {
            out.frame("polar.ended", || ended_event_dto(core, *session_id, end))
        }
    }
}

fn guider(core: &CoreHandle, out: &Encoder<'_>, event: &GuiderEvent) -> Option<EventFrame> {
    let notification = match event {
        GuiderEvent::Notification(notification) => notification,
        GuiderEvent::Frame { image_id, .. } => {
            let (current_id, frame) = core.guider().latest_frame_resource()?;
            return (current_id == *image_id)
                .then(|| out.frame("guider.frame", || frame_dto(&frame, Some(current_id))))
                .flatten();
        }
    };
    match notification {
        GuiderNotification::StateChanged { .. } => out.frame("guider.state", || state_dto(core)),
        GuiderNotification::Step(step) => {
            out.frame("guider.step", || measured_step_dto(core, step))
        }
        GuiderNotification::SettleBegin { .. } => {
            out.frame("guider.settle", || GuiderSettleEvent {
                phase: SettlePhase::Begin,
                progress: None,
                result: None,
            })
        }
        GuiderNotification::SettleProgress(progress) => {
            out.frame("guider.settle", || GuiderSettleEvent {
                phase: SettlePhase::Progress,
                progress: Some(settle_progress_dto(progress)),
                result: None,
            })
        }
        GuiderNotification::SettleDone(report) => {
            out.frame("guider.settle", || GuiderSettleEvent {
                phase: SettlePhase::Done,
                progress: None,
                result: Some(settle_result_dto(report)),
            })
        }
        GuiderNotification::Alert(alert) => out.frame("guider.alert", || alert_dto(alert)),
        GuiderNotification::StarLost(info) => out.frame("guider.starLost", || star_lost_dto(info)),
        GuiderNotification::Coach(status) => {
            out.frame_opt("guider.coach", || app_guider::coach_status_dto(status))
        }
        GuiderNotification::Hint(hint) => {
            out.frame_opt("guider.hint", || app_guider::coach_hint_dto(hint))
        }
        GuiderNotification::Incident(incident) => out.frame_opt("guider.incident", || {
            app_guider::incident_event_dto(incident)
        }),
        GuiderNotification::Note(note) => out.frame("guider.note", || app_guider::note_dto(note)),
        _ => None,
    }
}

fn profile(out: &Encoder<'_>, event: &ProfileEvent) -> Option<EventFrame> {
    match event {
        ProfileEvent::Created(id) => out.frame("profile.created", || IdEvent { id: *id }),
        ProfileEvent::Deleted(id) => out.frame("profile.deleted", || IdEvent { id: *id }),
        ProfileEvent::Activated(id) => out.frame("profile.activated", || IdEvent { id: *id }),
        ProfileEvent::SettingsChanged { id, pointers } => {
            out.frame("settings.changed", || SettingsChangedEvent {
                profile_id: *id,
                pointers: pointers.clone(),
            })
        }
    }
}

fn imaging(out: &Encoder<'_>, event: &ImagingEvent) -> Option<EventFrame> {
    match event {
        ImagingEvent::LiveViewFrame(frame) => out.frame("liveView.frame", || LiveViewFrameEvent {
            job_id: frame.job_id,
            frame_id: frame.frame_id,
            camera: match frame.camera {
                CameraSlot::Camera => CaptureCamera::Camera,
                CameraSlot::GuideCamera => CaptureCamera::GuideCamera,
            },
            captured_at: Timestamp(frame.captured_at),
        }),
        ImagingEvent::Captured(record) => out.frame("image.captured", || summary(record)),
        ImagingEvent::Saved(record) => out.frame("image.saved", || summary(record)),
        ImagingEvent::SaveFailed { id, .. } => {
            out.frame("image.saveFailed", || ImageSaveFailedEvent {
                image_id: *id,
                problem: Problem::new(ProblemCode::Internal, "could not save the image"),
            })
        }
        ImagingEvent::Deleted { id } => {
            out.frame("image.deleted", || ImageDeletedEvent { image_id: *id })
        }
    }
}

fn equipment(core: &CoreHandle, out: &Encoder<'_>, event: &EquipmentEvent) -> Option<EventFrame> {
    match event {
        EquipmentEvent::Connected {
            kind: slot,
            device_id,
            name,
        } => out.frame("device.connected", || DeviceConnectedEvent {
            kind: kind(*slot),
            device_id: device_id.clone(),
            name: name.clone(),
        }),
        EquipmentEvent::Disconnected {
            kind: slot,
            device_id,
            reason,
        } => out.frame("device.disconnected", || DeviceDisconnectedEvent {
            kind: kind(*slot),
            device_id: device_id.clone(),
            reason: match reason {
                DomainReason::User => DisconnectReason::User,
                DomainReason::Lost => DisconnectReason::Lost,
                DomainReason::Shutdown => DisconnectReason::Shutdown,
            },
        }),
        EquipmentEvent::Faulted {
            kind: slot,
            device_id,
            problem,
        } => out.frame("device.faulted", || DeviceFaultedEvent {
            kind: kind(*slot),
            device_id: device_id.clone(),
            problem: Problem::new(ProblemCode::DriverError, problem.clone()),
        }),
        EquipmentEvent::AvailableChanged { kind: slot, items } => {
            out.frame("device.availableChanged", || DeviceAvailableChangedEvent {
                kind: kind(*slot),
                items: items.iter().map(|item| descriptor(core, item)).collect(),
            })
        }
        EquipmentEvent::StateChanged { kind: slot } => {
            out.frame("device.state", || state_event(core, *slot))
        }
        EquipmentEvent::AuxiliaryStateChanged { kind } => auxiliary_state(core, out, *kind),
        EquipmentEvent::FilterWheelChanged { from, to } => {
            out.frame("filterWheel.changed", || FilterWheelChangedEvent {
                from: from.as_ref().map(filter_position),
                to: Some(filter_position(to)),
            })
        }
        EquipmentEvent::FocuserMoved { from, to } => {
            out.frame("focuser.moved", || FocuserMovedEvent {
                from: i64::from(*from),
                to: i64::from(*to),
            })
        }
        EquipmentEvent::SlewStarted { target } => out.frame("mount.slewStarted", || match target {
            SlewTarget::Equatorial(p) => MountSlewStartedEvent {
                target: Some(coordinates(p)),
                alt_az: None,
            },
            SlewTarget::AltAz(p) => MountSlewStartedEvent {
                target: None,
                alt_az: Some(alt_az(p)),
            },
        }),
        EquipmentEvent::SlewFinished { from, to } => {
            out.frame("mount.slewFinished", || MountSlewFinishedEvent {
                from: Some(coordinates(from)),
                to: Some(coordinates(to)),
            })
        }
        EquipmentEvent::TrackingChanged { tracking, mode } => {
            out.frame("mount.trackingChanged", || MountTrackingChangedEvent {
                tracking: *tracking,
                mode: tracking_mode(*mode),
            })
        }
        EquipmentEvent::Parked => out.empty("mount.parked"),
        EquipmentEvent::Unparked => out.empty("mount.unparked"),
        EquipmentEvent::Homed => out.empty("mount.homed"),
        EquipmentEvent::FlipStarted => out.empty("mount.flipStarted"),
        EquipmentEvent::FlipFinished => out.empty("mount.flipFinished"),
    }
}

fn auxiliary_state(
    core: &CoreHandle,
    out: &Encoder<'_>,
    kind: ferrosky_core::kind::DeviceKind,
) -> Option<EventFrame> {
    use crate::map::aux_devices;
    use ferrosky_core::kind::DeviceKind;

    match kind {
        DeviceKind::Rotator => out.frame("rotator.state", || aux_devices::rotator_state(core)),
        DeviceKind::Dome => out.frame("dome.state", || aux_devices::dome_state(core)),
        DeviceKind::FlatDevice => {
            out.frame("flatDevice.state", || aux_devices::flat_device_state(core))
        }
        DeviceKind::Switch => out.frame("switch.changed", || aux_devices::switch_state(core)),
        DeviceKind::Weather => out.frame("weather.state", || aux_devices::weather_state(core)),
        DeviceKind::SafetyMonitor => {
            out.frame("safety.changed", || aux_devices::safety_monitor_state(core))
        }
        _ => None,
    }
}

fn filter_position(slot: &FilterSlot) -> FilterPositionDto {
    FilterPositionDto {
        slot: i32::from(slot.slot),
        filter_name: Some(slot.name.clone()),
    }
}
