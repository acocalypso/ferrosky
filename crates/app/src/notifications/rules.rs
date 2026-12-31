// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The notification rules and the mapping from bus events to messages.

use super::store::DEFAULT_RULES;
use crate::events::Event;
use crate::jobs::{JobEvent, JobOutcome, JobStateKind};
use crate::prompt::PromptEvent;
use ferrosky_core::bus::Stamped;
use ferrosky_core::kind::DeviceKind;
use ferrosky_equipment::{DisconnectReason, EquipmentEvent};
use ferrosky_guiding::GuiderNotification;
use ferrosky_imaging::ImagingEvent;
use ferrosky_notify::Severity;
use ferrosky_proto::{NotificationRule, NotificationRuleInfo};
use ferrosky_sequencer::runtime::{NodeStatus, RunStatus};
use jiff::Timestamp;
use uuid::Uuid;

/// A message waiting for delivery.
#[derive(Clone, Debug)]
pub(super) struct Candidate {
    /// Rule that raised it.
    pub rule: NotificationRule,
    /// Repeats with the same rule and key coalesce.
    pub key: String,
    /// Headline.
    pub title: String,
    /// Text.
    pub body: String,
    /// Urgency.
    pub severity: Severity,
    /// When it happened.
    pub at: Timestamp,
    /// Image to render as the JPEG, if any.
    pub image: Option<Uuid>,
    /// Night report whose page goes along.
    pub report: Option<Uuid>,
}

/// Urgency of a rule.
pub(super) fn severity(rule: NotificationRule) -> Severity {
    match rule {
        NotificationRule::SequenceFinished | NotificationRule::SessionReport => Severity::Info,
        NotificationRule::GuidingLost
        | NotificationRule::PromptOpened
        | NotificationRule::SequenceWarning => Severity::Warning,
        NotificationRule::SequenceFailed
        | NotificationRule::JobFailed
        | NotificationRule::DeviceLost
        | NotificationRule::SafetyUnsafe
        | NotificationRule::MeridianFlipFailed
        | NotificationRule::ImageSaveFailed => Severity::Error,
    }
}

fn summary(rule: NotificationRule) -> &'static str {
    match rule {
        NotificationRule::SequenceFinished => "The sequence ran to the end",
        NotificationRule::SequenceFailed => "The sequence stopped with an error",
        NotificationRule::SequenceWarning => {
            "The sequence goes on but needs attention: repeated autofocus failures, a target not \
             centered after a flip, little disk space, or a dome that opened again"
        }
        NotificationRule::JobFailed => "A job failed (not sequence runs or meridian flips)",
        NotificationRule::DeviceLost => "A device disconnected without being asked to",
        NotificationRule::SafetyUnsafe => "The safety monitor reported unsafe conditions",
        NotificationRule::GuidingLost => "The guide star was lost",
        NotificationRule::MeridianFlipFailed => "A meridian flip failed",
        NotificationRule::PromptOpened => "An operator prompt is waiting for an answer",
        NotificationRule::ImageSaveFailed => "A captured frame could not be written to disk",
        NotificationRule::SessionReport => {
            "A session report was created, with a picture of the last frame"
        }
    }
}

/// The catalogue returned by `GET /notifications/rules`.
pub(super) fn catalogue(coalesce_seconds: u32) -> Vec<NotificationRuleInfo> {
    NotificationRule::ALL
        .into_iter()
        .map(|rule| NotificationRuleInfo {
            id: rule,
            summary: summary(rule).to_owned(),
            severity: severity(rule).as_str().to_owned(),
            default_enabled: DEFAULT_RULES.contains(&rule),
            coalesce_seconds,
        })
        .collect()
}

/// Turns bus events into candidates. It remembers the little state a rule needs.
pub(super) struct Mapper {
    safety: super::SafetyFn,
    last_safe: Option<bool>,
    last_node_error: Option<String>,
}

impl Mapper {
    pub(super) fn new(safety: super::SafetyFn) -> Self {
        Self {
            safety,
            last_safe: None,
            last_node_error: None,
        }
    }

    fn candidate(
        rule: NotificationRule,
        key: impl Into<String>,
        title: impl Into<String>,
        body: impl Into<String>,
        at: Timestamp,
    ) -> Candidate {
        Candidate {
            rule,
            key: key.into(),
            title: title.into(),
            body: body.into(),
            severity: severity(rule),
            at,
            image: None,
            report: None,
        }
    }

    /// The candidates an event raises (usually none).
    #[allow(clippy::too_many_lines)] // one flat match over the event kinds reads better than pieces
    pub(super) fn map(&mut self, stamped: &Stamped<Event>) -> Option<Candidate> {
        let at = stamped.at;
        match &stamped.event {
            Event::SequenceState(RunStatus::Running) => {
                self.last_node_error = None;
                None
            }
            Event::SequenceState(RunStatus::Finished) => Some(Self::candidate(
                NotificationRule::SequenceFinished,
                "",
                "Sequence finished",
                "The sequence ran to the end.",
                at,
            )),
            Event::SequenceState(RunStatus::Failed) => Some(Self::candidate(
                NotificationRule::SequenceFailed,
                "",
                "Sequence failed",
                self.last_node_error
                    .take()
                    .unwrap_or_else(|| "The sequence stopped with an error.".to_owned()),
                at,
            )),
            Event::SequenceWarning(warning) => Some(Self::candidate(
                NotificationRule::SequenceWarning,
                warning.kind.as_str(),
                "The sequence needs attention",
                warning.message.clone(),
                at,
            )),
            Event::SequenceNode { state, .. } if state.status == NodeStatus::Failed => {
                if let Some(error) = &state.error {
                    self.last_node_error = Some(error.clone());
                }
                None
            }
            Event::Job(JobEvent::Finished(job)) if job.state == JobStateKind::Failed => {
                let message = match &job.outcome {
                    Some(JobOutcome::Failed { message, .. }) => message.clone(),
                    _ => "The job failed.".to_owned(),
                };
                match job.kind {
                    kind if kind.starts_with("notifications.") || kind.starts_with("sequence.") => {
                        None
                    }
                    "mount.flip" | "mount.meridianFlip" => Some(Self::candidate(
                        NotificationRule::MeridianFlipFailed,
                        "",
                        "Meridian flip failed",
                        message,
                        at,
                    )),
                    kind => Some(Self::candidate(
                        NotificationRule::JobFailed,
                        kind,
                        format!("Job {kind} failed"),
                        message,
                        at,
                    )),
                }
            }
            Event::Equipment(EquipmentEvent::Disconnected {
                kind,
                device_id,
                reason: DisconnectReason::Lost,
            }) => Some(Self::candidate(
                NotificationRule::DeviceLost,
                kind.api_path(),
                format!("{} lost", kind.api_path()),
                format!(
                    "The {} {device_id} disconnected unexpectedly.",
                    kind.api_path()
                ),
                at,
            )),
            Event::Equipment(EquipmentEvent::Faulted {
                kind,
                device_id,
                problem,
            }) => Some(Self::candidate(
                NotificationRule::DeviceLost,
                kind.api_path(),
                format!("{} faulted", kind.api_path()),
                format!("The {} {device_id} failed: {problem}", kind.api_path()),
                at,
            )),
            Event::DeviceState(DeviceKind::SafetyMonitor)
            | Event::Equipment(EquipmentEvent::AuxiliaryStateChanged {
                kind: DeviceKind::SafetyMonitor,
            }) => self.on_safety(at),
            Event::Guider(event) => match event.as_ref() {
                crate::guider::GuiderEvent::Notification(GuiderNotification::StarLost(info)) => {
                    Some(Self::candidate(
                        NotificationRule::GuidingLost,
                        "",
                        "Guide star lost",
                        if info.status.is_empty() {
                            "Guiding lost its star.".to_owned()
                        } else {
                            info.status.clone()
                        },
                        at,
                    ))
                }
                _ => None,
            },
            Event::Prompt(PromptEvent::Opened(prompt)) => Some(Self::candidate(
                NotificationRule::PromptOpened,
                prompt.id.to_string(),
                format!("Prompt: {}", prompt.title),
                prompt.message.clone(),
                at,
            )),
            Event::Imaging(ImagingEvent::SaveFailed { error, .. }) => Some(Self::candidate(
                NotificationRule::ImageSaveFailed,
                "",
                "Image could not be saved",
                error.clone(),
                at,
            )),
            _ => None,
        }
    }

    fn on_safety(&mut self, at: Timestamp) -> Option<Candidate> {
        let safe = (self.safety)()?;
        let was = self.last_safe.replace(safe);
        (!safe && was != Some(false)).then(|| {
            Self::candidate(
                NotificationRule::SafetyUnsafe,
                "",
                "Conditions are unsafe",
                "The safety monitor reports unsafe conditions.",
                at,
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs::{JobProgressData, JobSnapshot};
    use ferrosky_core::error::ErrorKind;
    use ferrosky_sequencer::runtime::NodeState;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU8, Ordering};

    fn stamped(event: Event) -> Stamped<Event> {
        Stamped {
            seq: 1,
            at: Timestamp::UNIX_EPOCH,
            event,
        }
    }

    fn job(kind: &'static str, state: JobStateKind) -> Event {
        Event::Job(JobEvent::Finished(JobSnapshot {
            id: Uuid::now_v7(),
            kind,
            state,
            progress: JobProgressData::default(),
            resources: vec![],
            created_at: Timestamp::UNIX_EPOCH,
            started_at: None,
            finished_at: None,
            outcome: Some(JobOutcome::Failed {
                kind: ErrorKind::Io,
                message: "boom".into(),
                extra: serde_json::Map::new(),
            }),
        }))
    }

    fn mapper() -> Mapper {
        Mapper::new(Arc::new(|| None))
    }

    #[test]
    fn sequence_failure_carries_the_node_error() {
        let mut mapper = mapper();
        let mut state = NodeState::new(NodeStatus::Failed, 1);
        state.error = Some("camera lost".into());
        assert!(
            mapper
                .map(&stamped(Event::SequenceNode {
                    id: Uuid::now_v7(),
                    state
                }))
                .is_none()
        );
        let c = mapper
            .map(&stamped(Event::SequenceState(RunStatus::Failed)))
            .unwrap();
        assert_eq!(c.rule, NotificationRule::SequenceFailed);
        assert_eq!(c.body, "camera lost");
        assert!(
            mapper
                .map(&stamped(Event::SequenceState(RunStatus::Stopped)))
                .is_none()
        );
    }

    #[test]
    fn job_failures_are_classified() {
        let mut mapper = mapper();
        let mut rule = |kind, state| {
            mapper
                .map(&stamped(job(kind, state)))
                .map(|candidate| candidate.rule)
        };
        assert_eq!(
            rule("camera.capture", JobStateKind::Failed),
            Some(NotificationRule::JobFailed)
        );
        assert_eq!(
            rule("mount.meridianFlip", JobStateKind::Failed),
            Some(NotificationRule::MeridianFlipFailed)
        );
        assert_eq!(rule("sequence.run", JobStateKind::Failed), None);
        assert_eq!(rule("notifications.test", JobStateKind::Failed), None);
        assert_eq!(rule("camera.capture", JobStateKind::Cancelled), None);
    }

    #[test]
    fn unsafe_fires_once_per_transition() {
        let state = Arc::new(AtomicU8::new(1));
        let probe = state.clone();
        let mut mapper = Mapper::new(Arc::new(move || match probe.load(Ordering::SeqCst) {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }));
        let poke = |mapper: &mut Mapper| {
            mapper.map(&stamped(Event::DeviceState(DeviceKind::SafetyMonitor)))
        };
        assert!(poke(&mut mapper).is_none());
        state.store(0, Ordering::SeqCst);
        assert!(poke(&mut mapper).is_some());
        assert!(poke(&mut mapper).is_none());
        state.store(1, Ordering::SeqCst);
        assert!(poke(&mut mapper).is_none());
        state.store(0, Ordering::SeqCst);
        assert!(poke(&mut mapper).is_some());
    }

    #[test]
    fn catalogue_marks_defaults() {
        let list = catalogue(60);
        assert_eq!(list.len(), NotificationRule::ALL.len());
        let job = list
            .iter()
            .find(|r| r.id == NotificationRule::JobFailed)
            .unwrap();
        assert!(!job.default_enabled);
        assert!(
            list.iter()
                .any(|r| r.id == NotificationRule::SessionReport && r.default_enabled)
        );
    }
}
