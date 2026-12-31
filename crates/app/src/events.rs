// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The aggregate application event and its journal entry type.
//!
//! Every subsystem emits into one [`EventBus<Event>`](ferrosky_core::bus::EventBus). A pump
//! task copies each stamped event into the [`Journal`](crate::journal::Journal) (keyed
//! coalescing for state events) so WebSocket clients can resume after a reconnect.
//! The mapping from [`Event`] to API topics and payloads lives in `ferrosky-api` (T12).

use crate::jobs::JobEvent;
use crate::logging::LogRecord;
use crate::prompt::PromptEvent;
use ferrosky_core::bus::Stamped;
use ferrosky_core::kind::DeviceKind;
use ferrosky_equipment::EquipmentEvent;
use ferrosky_imaging::{CameraSlot, ImagingEvent};
use std::sync::Arc;
use uuid::Uuid;

/// Change of the profile store (emitted by the code that performs the change).
#[derive(Clone, Debug, PartialEq)]
pub enum ProfileEvent {
    /// A profile was created.
    Created(Uuid),
    /// A profile was deleted.
    Deleted(Uuid),
    /// A profile became active.
    Activated(Uuid),
    /// Settings of a profile changed; `pointers` are JSON Pointers into the settings document.
    SettingsChanged {
        /// Profile id.
        id: Uuid,
        /// Changed nodes.
        pointers: Vec<String>,
    },
}

/// Everything that can be published on the bus.
///
/// The `*State` variants are coalescing triggers: the payload (the device or imaging status) is
/// read from the corresponding `watch` at encode time, so only the latest matters.
#[derive(Clone, Debug)]
pub enum Event {
    /// Device or mount/filter wheel/focuser event (not `StateChanged`, see [`Event::DeviceState`]).
    Equipment(EquipmentEvent),
    /// Image captured, saved, deleted.
    Imaging(ImagingEvent),
    /// Guide loop event. Frame events carry metadata identifiers only.
    Guider(Arc<crate::guider::GuiderEvent>),
    /// Polar alignment session updates. Frame events carry metadata identifiers only.
    Polar(Arc<crate::polar::PolarEvent>),
    /// The motorized polar adjuster changed state (only the latest matters).
    PolarAdjuster,
    /// The program that moves the polar axis has something else to do (only the latest matters).
    PolarController,
    /// Sequence run lifecycle transition.
    SequenceState(ferrosky_sequencer::runtime::RunStatus),
    /// Another definition was loaded or the loaded one was edited (only the latest matters).
    SequenceChanged {
        /// Revision of the definition.
        structure_revision: String,
    },
    /// Latest transition of a sequence item.
    SequenceNode {
        /// Definition identity.
        id: Uuid,
        /// Execution status and attempt.
        state: ferrosky_sequencer::runtime::NodeState,
    },
    /// A running sequence goes on, but needs attention.
    SequenceWarning(Arc<ferrosky_proto::SequenceWarningEvent>),
    /// Focus metric after a sample has been acquired.
    AutofocusPoint(ferrosky_autofocus::run::FocusPointEvent),
    /// Fitted optimum and fit quality.
    AutofocusFit(ferrosky_autofocus::run::FocusFitEvent),
    /// A flat exposure was measured.
    FlatFrame(Arc<ferrosky_proto::FlatFrameEvent>),
    /// Job lifecycle.
    Job(JobEvent),
    /// Prompt opened or closed.
    Prompt(PromptEvent),
    /// Profile store change.
    Profile(ProfileEvent),
    /// The status of a device changed (key = kind).
    DeviceState(DeviceKind),
    /// A USB attachment or its driver candidates changed.
    UsbInventoryChanged,
    /// A device on this computer got another name of its own.
    DeviceNamesChanged,
    /// What is known about a new version changed.
    UpdateChanged,
    /// The imaging state changed.
    ImagingState,
    /// A solve attempt started or finished.
    PlateSolve {
        /// Job that owns the solver.
        job_id: Uuid,
        /// Camera image when the solve came from a capture.
        image_id: Option<Uuid>,
        /// True at start, false when the attempt returns.
        started: bool,
        /// Solution or provider-labelled error when the attempt returned.
        result: Option<Arc<Result<ferrosky_proto::PlateSolveResult, String>>>,
    },
    /// Plate-solver availability or the Skyshot index installation state changed.
    PlateSolversChanged,
    /// A log record available to explicitly opted-in clients.
    Log(Arc<LogRecord>),
    /// Dual-rig coordination (`coord.*`). Phase changes are state events keyed by request id.
    Coord(Arc<crate::coord::CoordEvent>),
    /// Night scheduler (`scheduler.*`). Decisions and progress are state events.
    Scheduler(Arc<crate::scheduler::SchedulerEvent>),
    /// A delivery finished or a session report was stored (`notification.*`, `report.created`).
    Notification(Arc<crate::notifications::NotificationEvent>),
    /// The GNSS service changed state (`gnss.state`; only the latest matters).
    Gnss(Arc<ferrosky_proto::GnssStateDto>),
    /// A live-stack frame outcome (`livestack.frame`) or session change (`livestack.stack`).
    Livestack(Arc<crate::livestack::LivestackEvent>),
    /// Plugin host (`plugin.state`, `plugin.log`, `plugin.<id>.<name>`).
    Plugin(Arc<crate::plugins::PluginEvent>),
}

impl Event {
    /// Coalescing key for state events (`None` = discrete, lossless).
    ///
    /// Keys: `device.state:<kind api path>`, `imaging.state`, `job.progress:<job id>`.
    #[must_use]
    pub fn state_key(&self) -> Option<String> {
        match self {
            Self::DeviceState(k) => Some(format!("device.state:{}", k.api_path())),
            Self::Equipment(EquipmentEvent::AuxiliaryStateChanged { kind }) => {
                Some(format!("auxiliary.state:{}", kind.api_path()))
            }
            Self::ImagingState => Some("imaging.state".to_owned()),
            Self::SequenceChanged { .. } => Some("sequence.changed".to_owned()),
            Self::UsbInventoryChanged => Some("device.usbChanged".to_owned()),
            Self::DeviceNamesChanged => Some("device.namesChanged".to_owned()),
            Self::UpdateChanged => Some("update.changed".to_owned()),
            Self::Gnss(_) => Some("gnss.state".to_owned()),
            Self::Livestack(event) => match event.as_ref() {
                crate::livestack::LivestackEvent::Stack(stack) => {
                    Some(format!("livestack.stack:{}", stack.session_id))
                }
                crate::livestack::LivestackEvent::Frame(_) => None,
            },
            Self::PolarAdjuster => Some("polar.adjuster".to_owned()),
            Self::PolarController => Some("polar.controllerRequest".to_owned()),
            Self::PlateSolversChanged => Some("platesolve.solversChanged".to_owned()),
            Self::Plugin(event) => match event.as_ref() {
                crate::plugins::PluginEvent::State(state) => {
                    Some(format!("plugin.state:{}", state.id))
                }
                _ => None,
            },
            Self::Polar(event) => match event.as_ref() {
                crate::polar::PolarEvent::Progress { session_id, .. } => {
                    Some(format!("polar.progress:{session_id}"))
                }
                crate::polar::PolarEvent::Frame { session_id, .. } => {
                    Some(format!("polar.frame:{session_id}"))
                }
                _ => None,
            },
            Self::Guider(event) => match event.as_ref() {
                crate::guider::GuiderEvent::Frame { .. } => Some("guider.frame".into()),
                crate::guider::GuiderEvent::Notification(
                    ferrosky_guiding::GuiderNotification::StateChanged { .. },
                ) => Some("guider.state".into()),
                crate::guider::GuiderEvent::Notification(
                    ferrosky_guiding::GuiderNotification::Coach(_),
                ) => Some("guider.coach".into()),
                crate::guider::GuiderEvent::Notification(_) => None,
            },
            Self::Imaging(ImagingEvent::LiveViewFrame(frame)) => Some(
                match frame.camera {
                    CameraSlot::Camera => "liveView.frame:camera",
                    CameraSlot::GuideCamera => "liveView.frame:guideCamera",
                }
                .to_owned(),
            ),
            Self::Job(JobEvent::Progress { id, .. }) => Some(format!("job.progress:{id}")),
            Self::Coord(event) => match event.as_ref() {
                crate::coord::CoordEvent::Phase(phase) => Some(format!("coord.phase:{}", phase.id)),
                _ => None,
            },
            Self::Scheduler(event) => match event.as_ref() {
                crate::scheduler::SchedulerEvent::Decision(_) => {
                    Some("scheduler.decision".to_owned())
                }
                crate::scheduler::SchedulerEvent::Progress(progress) => {
                    Some(format!("scheduler.progress:{}", progress.project_id))
                }
                _ => None,
            },
            _ => None,
        }
    }
}

/// An event with its sequence number and time, as stored in the journal.
pub type JournalEntry = Stamped<Event>;

/// Map an equipment event onto the aggregate: `StateChanged` becomes the coalescing
/// [`Event::DeviceState`] trigger.
#[must_use]
pub fn from_equipment(e: EquipmentEvent) -> Event {
    match e {
        EquipmentEvent::StateChanged { kind } => Event::DeviceState(kind),
        other => Event::Equipment(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_keys() {
        let id = Uuid::now_v7();
        assert_eq!(
            Event::DeviceState(DeviceKind::GuideCamera)
                .state_key()
                .as_deref(),
            Some("device.state:guide-camera")
        );
        assert_eq!(
            Event::ImagingState.state_key().as_deref(),
            Some("imaging.state")
        );
        assert_eq!(
            Event::Job(JobEvent::Progress {
                id,
                kind: "x",
                progress: crate::jobs::JobProgressData::default()
            })
            .state_key(),
            Some(format!("job.progress:{id}"))
        );
        assert_eq!(Event::Equipment(EquipmentEvent::Parked).state_key(), None);
        assert!(matches!(
            from_equipment(EquipmentEvent::StateChanged {
                kind: DeviceKind::Mount
            }),
            Event::DeviceState(DeviceKind::Mount)
        ));
    }
}
