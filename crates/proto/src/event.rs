// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Event topic registry and payload DTOs (API.md section 10.10).

use crate::{
    AltAzDto, AnyJson, Coordinates, DeviceDescriptorDto, DeviceKindDto, FilterPositionDto,
    JobProgress, Problem, Timestamp, TrackingModeDto,
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

/// Delivery class of a topic.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum TopicClass {
    /// Coalesced, latest-wins per key.
    State,
    /// Lossless in order.
    Discrete,
    /// Only delivered when named exactly.
    OptIn,
}

/// One registered topic.
#[derive(Clone, Copy, Debug)]
pub struct TopicDef {
    /// Topic name.
    pub name: &'static str,
    /// Class.
    pub class: TopicClass,
    /// Component name of the payload schema.
    pub payload_schema: &'static str,
    /// One-line summary.
    pub summary: &'static str,
}

const fn t(
    name: &'static str,
    class: TopicClass,
    payload_schema: &'static str,
    summary: &'static str,
) -> TopicDef {
    TopicDef {
        name,
        class,
        payload_schema,
        summary,
    }
}

use TopicClass::{Discrete as D, OptIn as O, State as S};

/// Event topics published by the daemon.
pub const TOPICS: &[TopicDef] = &[
    t(
        "device.connected",
        D,
        "DeviceConnectedEvent",
        "A device connected",
    ),
    t(
        "device.disconnected",
        D,
        "DeviceDisconnectedEvent",
        "A device disconnected",
    ),
    t(
        "device.faulted",
        D,
        "DeviceFaultedEvent",
        "A device faulted",
    ),
    t(
        "device.state",
        S,
        "DeviceStateEvent",
        "Device status snapshot (key = kind)",
    ),
    t(
        "device.availableChanged",
        D,
        "DeviceAvailableChangedEvent",
        "Discovery result changed",
    ),
    t("job.created", D, "Job", "A job was created"),
    t(
        "device.usbChanged",
        S,
        "EmptyEvent",
        "Attached USB hardware or its driver candidates changed",
    ),
    t(
        "device.namesChanged",
        S,
        "EmptyEvent",
        "A device got another name of its own (GET /devices/names)",
    ),
    t(
        "job.progress",
        S,
        "JobProgressEvent",
        "Job progress (key = job id)",
    ),
    t("job.finished", D, "Job", "A job finished"),
    t("image.captured", D, "ImageSummary", "An image was captured"),
    t("image.saved", D, "ImageSummary", "An image was saved"),
    t(
        "image.saveFailed",
        D,
        "ImageSaveFailedEvent",
        "Saving an image failed",
    ),
    t(
        "image.deleted",
        D,
        "ImageDeletedEvent",
        "An image was deleted",
    ),
    t("imaging.state", S, "ImagingStateDto", "Imaging state"),
    t(
        "platesolve.started",
        D,
        "PlateSolveEvent",
        "A solve attempt started",
    ),
    t(
        "platesolve.finished",
        D,
        "PlateSolveEvent",
        "A solve attempt finished",
    ),
    t(
        "platesolve.solversChanged",
        S,
        "PlateSolverStatus",
        "Solver availability or index installation state changed",
    ),
    t(
        "liveView.frame",
        O,
        "LiveViewFrameEvent",
        "A new live preview is available",
    ),
    t(
        "mount.slewStarted",
        D,
        "MountSlewStartedEvent",
        "Slew started",
    ),
    t(
        "mount.slewFinished",
        D,
        "MountSlewFinishedEvent",
        "Slew finished",
    ),
    t("mount.parked", D, "EmptyEvent", "Mount parked"),
    t("mount.unparked", D, "EmptyEvent", "Mount unparked"),
    t("mount.homed", D, "EmptyEvent", "Mount homed"),
    t(
        "mount.trackingChanged",
        D,
        "MountTrackingChangedEvent",
        "Tracking changed",
    ),
    t(
        "mount.flipStarted",
        D,
        "EmptyEvent",
        "Meridian flip started",
    ),
    t(
        "mount.flipFinished",
        D,
        "EmptyEvent",
        "Meridian flip finished",
    ),
    t(
        "filterWheel.changed",
        D,
        "FilterWheelChangedEvent",
        "Filter changed",
    ),
    t("focuser.moved", D, "FocuserMovedEvent", "Focuser moved"),
    t(
        "rotator.state",
        S,
        "DeviceStateDto_RotatorCapabilitiesDto_RotatorStatusDto",
        "Rotator snapshot changed",
    ),
    t(
        "dome.state",
        S,
        "DeviceStateDto_DomeCapabilitiesDto_DomeStatusDto",
        "Dome snapshot changed",
    ),
    t(
        "flatDevice.state",
        S,
        "DeviceStateDto_FlatDeviceCapabilitiesDto_FlatDeviceStatusDto",
        "Flat device snapshot changed",
    ),
    t(
        "switch.changed",
        S,
        "DeviceStateDto_SwitchCapabilitiesDto_SwitchStatusDto",
        "Switch channel snapshot changed",
    ),
    t(
        "weather.state",
        S,
        "DeviceStateDto_WeatherCapabilitiesDto_WeatherStatusDto",
        "Weather readings changed",
    ),
    t(
        "safety.changed",
        S,
        "DeviceStateDto_SafetyMonitorCapabilitiesDto_SafetyMonitorStatusDto",
        "Safety reading changed",
    ),
    t("profile.created", D, "IdEvent", "Profile created"),
    t("profile.deleted", D, "IdEvent", "Profile deleted"),
    t("profile.activated", D, "IdEvent", "Profile activated"),
    t(
        "settings.changed",
        D,
        "SettingsChangedEvent",
        "Settings changed",
    ),
    t("prompt.opened", D, "PromptDto", "A prompt opened"),
    t("prompt.closed", D, "PromptDto", "A prompt closed"),
    t(
        "guider.state",
        S,
        "GuiderStateDto",
        "Guider status snapshot",
    ),
    t(
        "guider.step",
        D,
        "GuideStepDto",
        "A guide step was processed",
    ),
    t(
        "guider.settle",
        D,
        "GuiderSettleEvent",
        "Settle began, progressed or finished",
    ),
    t("guider.alert", D, "GuiderAlertDto", "Guider alert"),
    t(
        "guider.starLost",
        D,
        "GuideStarLostDto",
        "The guide star was lost",
    ),
    t(
        "guider.coach",
        S,
        "CoachStatusDto",
        "Guiding Coach session status",
    ),
    t(
        "guider.hint",
        D,
        "CoachFindingDto",
        "A live coaching hint while guiding",
    ),
    t(
        "guider.incident",
        D,
        "GuideIncidentEventDto",
        "An incident started recording, was saved or deleted",
    ),
    t(
        "guider.note",
        D,
        "GuiderNoteDto",
        "Note of a learning part of the native guider",
    ),
    t(
        "guider.frame",
        O,
        "GuideFrameDto",
        "A new guide frame is available (opt-in)",
    ),
    t("log", O, "LogEntryDto", "Log record (opt-in)"),
    t(
        "polar.step",
        D,
        "PolarStepEvent",
        "Polar alignment step changed",
    ),
    t(
        "polar.progress",
        S,
        "PolarProgressEvent",
        "Current polar alignment operation",
    ),
    t(
        "polar.measurement",
        D,
        "PolarMeasurementEvent",
        "A polar alignment measurement was taken",
    ),
    t(
        "polar.frame",
        S,
        "PolarFrameEvent",
        "New polar alignment image and correction overlay",
    ),
    t(
        "polar.adjuster",
        S,
        "PolarAdjusterDto",
        "The motorized polar alignment adjuster changed state",
    ),
    t(
        "polar.adjusterStep",
        D,
        "PolarAdjusterStepEvent",
        "What the motorized adjuster did with a measurement",
    ),
    t(
        "polar.controllerRequest",
        S,
        "PolarControllerOrders",
        "A program that moves the polar axis has something to do",
    ),
    t(
        "polar.ended",
        D,
        "PolarEndedEvent",
        "The polar alignment session ended",
    ),
    t(
        "sequence.state",
        D,
        "SequenceRunEvent",
        "Sequence run status changed",
    ),
    t(
        "sequence.changed",
        S,
        "SequenceChangedEvent",
        "Another sequence was loaded or the loaded one was edited",
    ),
    t(
        "sequence.node",
        D,
        "SequenceNodeEvent",
        "Sequence node execution status changed",
    ),
    t(
        "sequence.warning",
        D,
        "SequenceWarningEvent",
        "A running sequence goes on, but needs attention",
    ),
    t(
        "autofocus.point",
        D,
        "FocusPointEvent",
        "Autofocus measurement acquired",
    ),
    t(
        "autofocus.fit",
        D,
        "FocusFitEvent",
        "Autofocus optimum calculated",
    ),
    t(
        "flats.frame",
        D,
        "FlatFrameEvent",
        "A flat exposure was measured (live ADU)",
    ),
    t(
        "coord.request",
        D,
        "CoordRequestDto",
        "A coordination request was created, merged into another or finished",
    ),
    t(
        "coord.phase",
        S,
        "CoordPhaseEvent",
        "A coordination request changed phase (state key: request id)",
    ),
    t(
        "coord.notification",
        D,
        "CoordNotificationEvent",
        "A coordination notification fanned out to the group",
    ),
    t(
        "coord.hold",
        D,
        "CoordHoldEvent",
        "A coordination hold was created, released or expired",
    ),
    t(
        "coord.peer",
        D,
        "CoordPeerEvent",
        "The link to a group peer came up or was lost",
    ),
    t(
        "scheduler.decision",
        S,
        "SchedulerDecisionEvent",
        "The night scheduler's last decision with its top rejections and scores",
    ),
    t(
        "scheduler.visit",
        D,
        "SchedulerVisitEvent",
        "A scheduler visit to a target started or ended",
    ),
    t(
        "scheduler.progress",
        S,
        "SchedulerProgressEvent",
        "Progress of a scheduler project changed (state key: project id)",
    ),
    t(
        "scheduler.frame",
        D,
        "SchedulerFrameEvent",
        "A frame was booked to a scheduler project or its grade changed",
    ),
    t(
        "scheduler.project",
        D,
        "SchedulerProjectEvent",
        "A scheduler project was created, changed, reordered or deleted",
    ),
    t(
        "notification.delivered",
        D,
        "NotificationDelivery",
        "A notification reached its channel",
    ),
    t(
        "notification.failed",
        D,
        "NotificationDelivery",
        "A notification could not be delivered after the last retry",
    ),
    t(
        "report.created",
        D,
        "ReportSummary",
        "A session report was closed and stored",
    ),
    t(
        "gnss.state",
        S,
        "GnssStateDto",
        "The GNSS service changed state (off, searching, fix or error)",
    ),
    t(
        "livestack.frame",
        D,
        "LivestackFrameEvent",
        "A saved frame was stacked, rejected or dropped by a live-stack session",
    ),
    t(
        "livestack.stack",
        S,
        "LivestackStackEvent",
        "A live-stack session changed (state key: session id)",
    ),
    t(
        "plugin.state",
        S,
        "PluginStateEvent",
        "A plugin process changed state (state key: plugin id)",
    ),
    t(
        "plugin.log",
        O,
        "PluginLogEvent",
        "A line of plugin output (rate-limited)",
    ),
    t(
        "update.changed",
        S,
        "EmptyEvent",
        "What is known about a new version changed (reload it from `GET /system/update`)",
    ),
];

/// Look a topic up by exact name.
#[must_use]
pub fn topic_def(name: &str) -> Option<&'static TopicDef> {
    TOPICS.iter().find(|t| t.name == name)
}

/// True for opt-in topics (`log`, `guider.frame`).
#[must_use]
pub fn is_opt_in(name: &str) -> bool {
    topic_def(name).is_some_and(|t| t.class == TopicClass::OptIn)
}

/// Event envelope on the WebSocket and in `/events`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct EventFrame {
    /// Global sequence, strictly increasing per daemon run.
    pub seq: u64,
    /// Event time.
    pub at: Timestamp,
    /// Topic.
    pub topic: String,
    /// Payload (shape per topic).
    #[schema(value_type = Object)]
    pub data: serde_json::Value,
}

/// Body of `GET /events`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct EventsResponse {
    /// Events.
    pub events: Vec<EventFrame>,
    /// Continuation cursor for the next poll. On a full page this is the last returned event's
    /// sequence, otherwise it is the current event journal position.
    pub last_seq: u64,
    /// The cursor was older than the journal.
    pub gap: bool,
}

/// `{}` payload.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct EmptyEvent {}

/// `{id}` payload.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct IdEvent {
    /// Id.
    pub id: Uuid,
}

/// `device.connected`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DeviceConnectedEvent {
    /// Kind.
    pub kind: DeviceKindDto,
    /// Device id.
    pub device_id: String,
    /// Name.
    pub name: String,
}

/// Why a device disconnected.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum DisconnectReason {
    /// Requested.
    User,
    /// Connection lost.
    Lost,
    /// Daemon shutdown.
    Shutdown,
}

/// `device.disconnected`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DeviceDisconnectedEvent {
    /// Kind.
    pub kind: DeviceKindDto,
    /// Device id.
    pub device_id: String,
    /// Reason.
    pub reason: DisconnectReason,
}

/// `device.faulted`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DeviceFaultedEvent {
    /// Kind.
    pub kind: DeviceKindDto,
    /// Device id.
    pub device_id: String,
    /// Problem.
    pub problem: Problem,
}

/// `device.state`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DeviceStateEvent {
    /// Kind.
    pub kind: DeviceKindDto,
    /// Connected.
    pub connected: bool,
    /// Same object as `status` of `GET /devices/{kind}`.
    pub status: Option<AnyJson>,
}

/// `device.availableChanged`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DeviceAvailableChangedEvent {
    /// Kind.
    pub kind: DeviceKindDto,
    /// Descriptors.
    pub items: Vec<DeviceDescriptorDto>,
}

/// `job.progress`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct JobProgressEvent {
    /// Job id.
    pub id: Uuid,
    /// Kind.
    pub kind: String,
    /// Progress.
    pub progress: JobProgress,
}

/// `image.saveFailed`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ImageSaveFailedEvent {
    /// Image id.
    pub image_id: Uuid,
    /// Problem.
    pub problem: Problem,
}

/// What needs attention while a sequence goes on.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum SequenceWarningKind {
    /// Autofocus failed several times in a row.
    AutofocusRepeated,
    /// The target could not be centered after a meridian flip.
    RecenterFailed,
    /// The disk of the pictures is getting full.
    DiskLow,
    /// The dome opened again after unsafe conditions.
    DomeReopened,
}

impl SequenceWarningKind {
    /// Wire name (camelCase).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AutofocusRepeated => "autofocusRepeated",
            Self::RecenterFailed => "recenterFailed",
            Self::DiskLow => "diskLow",
            Self::DomeReopened => "domeReopened",
        }
    }
}

/// `sequence.warning`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SequenceWarningEvent {
    /// What needs attention.
    pub kind: SequenceWarningKind,
    /// Explanation with the cause.
    pub message: String,
}

/// `image.deleted`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ImageDeletedEvent {
    /// Image id.
    pub image_id: Uuid,
}

/// `mount.slewStarted`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct MountSlewStartedEvent {
    /// Equatorial target.
    pub target: Option<Coordinates>,
    /// Horizontal target.
    pub alt_az: Option<AltAzDto>,
}

/// `mount.slewFinished`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct MountSlewFinishedEvent {
    /// Start position.
    pub from: Option<Coordinates>,
    /// End position.
    pub to: Option<Coordinates>,
}

/// `mount.trackingChanged`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct MountTrackingChangedEvent {
    /// Tracking.
    pub tracking: bool,
    /// Mode.
    pub mode: TrackingModeDto,
}

/// `filterWheel.changed`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct FilterWheelChangedEvent {
    /// Previous.
    pub from: Option<FilterPositionDto>,
    /// New.
    pub to: Option<FilterPositionDto>,
}

/// `focuser.moved`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct FocuserMovedEvent {
    /// From, steps.
    pub from: i64,
    /// To, steps.
    pub to: i64,
}

/// `settings.changed`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SettingsChangedEvent {
    /// Profile.
    pub profile_id: Uuid,
    /// JSON Pointers of changed values.
    pub pointers: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_sane() {
        // 45 through M5, plus device.usbChanged (G1), five polar.* topics (M6) and four
        // guider topics of the native guider (M7), flats.frame (M10) and
        // platesolve.solversChanged, five coord.* topics (M11), five scheduler.* topics (S1) and
        // the notification and report topics, gnss.state and two livestack topics (M14),
        // plugin.state and plugin.log (P1), sequence.changed, update.changed and three topics of the
        // motorized polar adjuster (M15), sequence.warning and device.namesChanged.
        assert_eq!(TOPICS.len(), 86);
        for name in [
            "platesolve.solversChanged",
            "flats.frame",
            "device.usbChanged",
            "device.namesChanged",
            "guider.coach",
            "guider.hint",
            "guider.incident",
            "guider.note",
            "polar.step",
            "polar.progress",
            "polar.measurement",
            "polar.frame",
            "polar.ended",
            "polar.adjuster",
            "polar.adjusterStep",
            "polar.controllerRequest",
            "coord.request",
            "coord.phase",
            "coord.notification",
            "coord.hold",
            "coord.peer",
            "scheduler.decision",
            "scheduler.visit",
            "scheduler.progress",
            "scheduler.frame",
            "scheduler.project",
            "notification.delivered",
            "notification.failed",
            "report.created",
            "gnss.state",
            "livestack.frame",
            "livestack.stack",
            "plugin.state",
            "plugin.log",
            "update.changed",
        ] {
            assert!(topic_def(name).is_some(), "{name} is registered");
        }
        let mut names: Vec<_> = TOPICS.iter().map(|t| t.name).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), TOPICS.len());
        assert!(is_opt_in("log") && is_opt_in("guider.frame") && !is_opt_in("job.created"));
        assert!(is_opt_in("plugin.log") && !is_opt_in("plugin.state"));
        assert_eq!(topic_def("device.state").unwrap().class, TopicClass::State);
        assert_eq!(topic_def("guider.state").unwrap().class, TopicClass::State);
        assert_eq!(
            topic_def("guider.step").unwrap().class,
            TopicClass::Discrete
        );
        assert_eq!(topic_def("guider.frame").unwrap().class, TopicClass::OptIn);
        assert_eq!(topic_def("guider.coach").unwrap().class, TopicClass::State);
        assert_eq!(topic_def("coord.phase").unwrap().class, TopicClass::State);
        assert_eq!(
            topic_def("coord.request").unwrap().class,
            TopicClass::Discrete
        );
        assert_eq!(
            topic_def("scheduler.decision").unwrap().class,
            TopicClass::State
        );
        assert_eq!(
            topic_def("scheduler.progress").unwrap().class,
            TopicClass::State
        );
        assert_eq!(
            topic_def("scheduler.frame").unwrap().class,
            TopicClass::Discrete
        );
    }
}
