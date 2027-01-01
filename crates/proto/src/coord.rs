// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Dual-rig coordination contracts (M11): requests, peers, holds, policies and event payloads.
//!
//! The wire surface is described in API.md section 12 and ARCHITECTURE.md section 15.3.

use crate::{InstanceRole, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;
use uuid::Uuid;

/// Class of a coordination request.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
pub enum CoordClass {
    /// Every participant must reach a safe point before the initiator proceeds.
    Barrier,
    /// A time-limited claim that keeps the group waiting.
    Lease,
    /// A fire-and-forget message; nobody waits.
    Notification,
}

/// What a coordination request is about.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
pub enum CoordKind {
    /// Guider dither.
    Dither,
    /// Meridian flip.
    MeridianFlip,
    /// Centering after a plate solve.
    Centering,
    /// Slew to another target.
    TargetChange,
    /// Park the mount.
    Park,
    /// The safety monitor reported unsafe.
    SafetyUnsafe,
    /// A follower asks the group to wait.
    Hold,
    /// Leader guiding started.
    GuidingStarted,
    /// Leader guiding stopped.
    GuidingStopped,
    /// Leader lost its guide star.
    GuidingLost,
    /// Leader guiding recovered.
    GuidingRecovered,
    /// A sequence started.
    SequenceStart,
    /// A sequence stopped.
    SequenceStop,
    /// A sequence aborted.
    SequenceAbort,
    /// The shared target changed.
    TargetChanged,
    /// Free-form notification.
    Custom,
}

impl CoordKind {
    /// Class of this kind.
    #[must_use]
    pub fn class(self) -> CoordClass {
        match self {
            Self::Dither
            | Self::MeridianFlip
            | Self::Centering
            | Self::TargetChange
            | Self::Park
            | Self::SafetyUnsafe => CoordClass::Barrier,
            Self::Hold => CoordClass::Lease,
            Self::GuidingStarted
            | Self::GuidingStopped
            | Self::GuidingLost
            | Self::GuidingRecovered
            | Self::SequenceStart
            | Self::SequenceStop
            | Self::SequenceAbort
            | Self::TargetChanged
            | Self::Custom => CoordClass::Notification,
        }
    }

    /// Priority kinds jump the queue and preempt the active barrier.
    #[must_use]
    pub fn priority(self) -> bool {
        matches!(self, Self::Park | Self::SafetyUnsafe)
    }

    /// True when executing this kind moves the mount (a dither moves it by guide pulses).
    #[must_use]
    pub fn moves_mount(self) -> bool {
        matches!(
            self,
            Self::Dither
                | Self::MeridianFlip
                | Self::Centering
                | Self::TargetChange
                | Self::Park
                | Self::SafetyUnsafe
        )
    }
}

/// Lifecycle phase of a coordination request.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
pub enum CoordPhase {
    /// Created, not yet announced.
    Requested,
    /// Peers are getting to a safe point.
    Preparing,
    /// Every peer is ready.
    Ready,
    /// The initiator performs the action.
    Executing,
    /// The action is done; peers wait for the mount to settle.
    Settling,
    /// Finished successfully.
    Released,
    /// Finished with an error.
    Failed,
    /// Cancelled before completion.
    Cancelled,
}

/// Acknowledgement state of one peer for one request.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
pub enum PeerAckState {
    /// No answer yet.
    Pending,
    /// At a safe point.
    Ready,
    /// Refused.
    Declined,
    /// Answered after the deadline.
    Late,
    /// Left the group while the request was open.
    Dropped,
}

/// State of the link to a peer.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
pub enum PeerLink {
    /// Heartbeats succeed.
    Up,
    /// No successful round trip within the lost timeout.
    Lost,
}

/// Who a request applies to.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
pub enum CoordScope {
    /// Only the requesting instance.
    #[default]
    Instance,
    /// The whole group.
    Group,
}

/// Decision of a peer on a barrier.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
pub enum AckDecision {
    /// At a safe point.
    Ready,
    /// Refuses.
    Declined,
}

/// State change of a hold.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
pub enum HoldState {
    /// A hold was placed.
    Created,
    /// A hold was released by its owner.
    Released,
    /// A hold ran out.
    Expired,
}

/// Policy for a follower whose leader link is lost.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
pub enum OnLeaderLostDto {
    /// Keep imaging.
    Continue,
    /// Pause at the next boundary.
    Pause,
    /// Abort the sequence.
    Abort,
}

/// Why a stretch of mount motion was recorded.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
pub enum MotionCause {
    /// A coordination barrier was executing.
    Barrier,
    /// The mount was slewing.
    Slew,
    /// The mount was pulse guiding.
    PulseGuide,
}

/// Run state of a sequence as reported in heartbeats (mirrors the sequencer's `RunStatus`).
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
pub enum SequenceRunStateDto {
    /// Loaded and ready.
    Ready,
    /// Running.
    Running,
    /// Finished.
    Finished,
    /// Failed.
    Failed,
    /// Stopped by the caller.
    Stopped,
    /// A state this version does not know. Ferrosky never sends it.
    #[serde(other)]
    Unknown,
}

/// Instance name and instance id.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CoordInstanceRef {
    /// Instance name.
    pub instance: String,
    /// Persistent instance id.
    pub id: Uuid,
}

/// One peer's state on a request.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CoordPeerDto {
    /// Instance name.
    pub instance: String,
    /// Role of the peer.
    pub role: InstanceRole,
    /// Acknowledgement state.
    pub state: PeerAckState,
    /// Optional detail (decline reason).
    pub detail: Option<String>,
}

/// Body of `POST coordination/requests`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CoordRequestBody {
    /// Caller-supplied request id (idempotent retries).
    pub id: Option<Uuid>,
    /// Kind.
    pub kind: CoordKind,
    /// Kind-specific parameters.
    #[serde(default)]
    #[schema(value_type = Object)]
    pub params: Value,
    /// Scope.
    #[serde(default)]
    pub scope: CoordScope,
    /// Free-text reason for the log.
    pub reason: Option<String>,
}

/// A coordination request.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CoordRequestDto {
    /// Request id.
    pub id: Uuid,
    /// Kind.
    pub kind: CoordKind,
    /// Instance that started it.
    pub initiator: CoordInstanceRef,
    /// Phase.
    pub phase: CoordPhase,
    /// Parameters.
    #[schema(value_type = Object)]
    pub params: Value,
    /// Creation time.
    pub created_at: Timestamp,
    /// Time by which peers must be ready.
    pub deadline_at: Option<Timestamp>,
    /// Time the action started.
    pub executing_at: Option<Timestamp>,
    /// Time the request ended.
    pub released_at: Option<Timestamp>,
    /// Peer states.
    pub peers: Vec<CoordPeerDto>,
    /// Ids of requests merged into this one.
    pub merged_with: Vec<Uuid>,
    /// Result of the action.
    #[schema(value_type = Option<Object>)]
    pub result: Option<Value>,
    /// Error text when failed.
    pub error: Option<String>,
}

/// Body of `POST coordination/requests/{id}/ack`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CoordAckBody {
    /// Decision.
    pub state: AckDecision,
    /// Optional detail.
    pub detail: Option<String>,
}

/// Body of `POST coordination/holds`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct HoldBody {
    /// Why the group should wait.
    pub reason: String,
    /// Time to live in seconds, 1..=600.
    pub ttl_s: u32,
}

/// A hold.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct HoldDto {
    /// Hold id.
    pub id: Uuid,
    /// Owning instance.
    pub instance: String,
    /// Reason.
    pub reason: String,
    /// Creation time.
    pub created_at: Timestamp,
    /// Expiry time.
    pub expires_at: Timestamp,
}

/// Resolved coordination policies of a group.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "wire contract fixed by API.md"
)]
#[serde(rename_all = "camelCase")]
pub struct CoordPolicies {
    /// Longest wait for peers, seconds.
    pub max_wait_s: u32,
    /// Time peers get to prepare, seconds.
    pub prepare_timeout_s: u32,
    /// Settling time after a mount move, seconds.
    pub settle_timeout_s: u32,
    /// Window in which equal requests merge, seconds.
    pub coalesce_s: u32,
    /// Reaction to a lost leader.
    pub on_leader_lost: OnLeaderLostDto,
    /// Pause followers when leader guiding is lost.
    pub pause_on_guiding_lost: bool,
    /// Followers adopt the leader's target.
    pub follow_target: bool,
    /// Followers follow the leader's sequence.
    pub follow_group_sequence: bool,
    /// A follower may move the mount itself.
    pub follower_may_move_mount: bool,
}

/// Link state of one peer.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CoordPeerLinkDto {
    /// Instance name.
    pub instance: String,
    /// Persistent instance id.
    pub id: Uuid,
    /// Role.
    pub role: InstanceRole,
    /// Link state.
    pub link: PeerLink,
    /// Last successful round trip.
    pub last_seen_at: Option<Timestamp>,
}

/// Target shared by the group.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SharedTargetDto {
    /// Target name.
    pub name: Option<String>,
    /// J2000 right ascension, degrees.
    pub ra_deg: f64,
    /// J2000 declination, degrees.
    pub dec_deg: f64,
    /// Position angle, degrees.
    pub position_angle_deg: Option<f64>,
    /// Request that set the target.
    pub request_id: Uuid,
}

/// Body of `GET coordination`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CoordinationDto {
    /// Group name (absent for standalone).
    pub group: Option<String>,
    /// Role of this instance.
    pub role: InstanceRole,
    /// Known peers (leader only).
    pub peers: Vec<CoordPeerLinkDto>,
    /// Link to the leader (follower only).
    pub leader_link: Option<PeerLink>,
    /// Active request.
    pub active: Option<CoordRequestDto>,
    /// Queued requests.
    pub queued: Vec<CoordRequestDto>,
    /// Open holds.
    pub holds: Vec<HoldDto>,
    /// Policies.
    pub policies: Option<CoordPolicies>,
    /// Shared target.
    pub shared_target: Option<SharedTargetDto>,
}

/// One stretch of recorded mount motion.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MotionWindowDto {
    /// Start.
    pub from: Timestamp,
    /// End.
    pub to: Timestamp,
    /// Cause.
    pub cause: MotionCause,
    /// Barrier that caused it, when known.
    pub request_id: Option<Uuid>,
}

/// Body of `GET coordination/history`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CoordHistoryDto {
    /// Finished requests.
    pub requests: Vec<CoordRequestDto>,
    /// Mount motion windows.
    pub motion: Vec<MotionWindowDto>,
}

/// Follower-to-leader heartbeat.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PeerHeartbeat {
    /// Follower instance name.
    pub instance: String,
    /// Follower instance id.
    pub id: Uuid,
    /// Leader session the follower last saw.
    pub session_id: Uuid,
    /// Follower sequence state.
    pub sequence: Option<SequenceRunStateDto>,
    /// End of the exposure in progress.
    pub exposing_until: Option<Timestamp>,
}

/// Leader reply to a heartbeat.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PeerHeartbeatReply {
    /// Group name.
    pub group: String,
    /// Leader identity.
    pub leader: CoordInstanceRef,
    /// Leader session id (changes on restart).
    pub session_id: Uuid,
    /// Policies.
    pub policies: CoordPolicies,
}

/// Body of `POST coordination/peers/tokens`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PeerTokenBody {
    /// Follower instance name.
    pub instance: String,
}

/// A freshly issued peer token.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PeerTokenDto {
    /// Token name (`peer-<instance>`).
    pub name: String,
    /// Secret, shown once.
    pub token: String,
}

/// Event: a request changed phase.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CoordPhaseEvent {
    /// Request id.
    pub id: Uuid,
    /// Kind.
    pub kind: CoordKind,
    /// New phase.
    pub phase: CoordPhase,
    /// Peer states.
    pub peers: Vec<CoordPeerDto>,
}

/// Event: a notification arrived.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CoordNotificationEvent {
    /// Kind.
    pub kind: CoordKind,
    /// Sender.
    pub from: CoordInstanceRef,
    /// Payload.
    #[schema(value_type = Object)]
    pub payload: Value,
}

/// Event: a hold changed.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CoordHoldEvent {
    /// The hold.
    pub hold: HoldDto,
    /// What happened.
    pub state: HoldState,
}

/// Event: a peer link changed.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CoordPeerEvent {
    /// Instance name.
    pub instance: String,
    /// Instance id.
    pub id: Uuid,
    /// New link state.
    pub link: PeerLink,
    /// Role.
    pub role: InstanceRole,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn round_trip<T>(value: &T)
    where
        T: Serialize + for<'de> Deserialize<'de> + PartialEq + std::fmt::Debug,
    {
        let text = serde_json::to_string(value).expect("serialize");
        let back: T = serde_json::from_str(&text).expect("deserialize");
        assert_eq!(&back, value);
    }

    fn fixed_time() -> Timestamp {
        Timestamp(jiff::Timestamp::from_second(1_800_000_000).expect("timestamp"))
    }

    #[test]
    fn wire_names() {
        assert_eq!(
            serde_json::to_value(CoordKind::MeridianFlip).expect("json"),
            json!("meridianFlip")
        );
        assert_eq!(
            serde_json::to_value(CoordKind::SafetyUnsafe).expect("json"),
            json!("safetyUnsafe")
        );
        assert_eq!(
            serde_json::to_value(PeerAckState::Pending).expect("json"),
            json!("pending")
        );
        assert_eq!(
            serde_json::to_value(PeerAckState::Late).expect("json"),
            json!("late")
        );
        assert_eq!(
            serde_json::to_value(CoordPhase::Settling).expect("json"),
            json!("settling")
        );
        assert_eq!(
            serde_json::to_value(MotionCause::PulseGuide).expect("json"),
            json!("pulseGuide")
        );
    }

    #[test]
    fn kind_table() {
        use CoordClass::{Barrier, Lease, Notification};
        // (kind, class, priority, moves_mount)
        let table = [
            (CoordKind::Dither, Barrier, false, true),
            (CoordKind::MeridianFlip, Barrier, false, true),
            (CoordKind::Centering, Barrier, false, true),
            (CoordKind::TargetChange, Barrier, false, true),
            (CoordKind::Park, Barrier, true, true),
            (CoordKind::SafetyUnsafe, Barrier, true, true),
            (CoordKind::Hold, Lease, false, false),
            (CoordKind::GuidingStarted, Notification, false, false),
            (CoordKind::GuidingStopped, Notification, false, false),
            (CoordKind::GuidingLost, Notification, false, false),
            (CoordKind::GuidingRecovered, Notification, false, false),
            (CoordKind::SequenceStart, Notification, false, false),
            (CoordKind::SequenceStop, Notification, false, false),
            (CoordKind::SequenceAbort, Notification, false, false),
            (CoordKind::TargetChanged, Notification, false, false),
            (CoordKind::Custom, Notification, false, false),
        ];
        for (kind, class, priority, moves) in table {
            assert_eq!(kind.class(), class, "{kind:?}");
            assert_eq!(kind.priority(), priority, "{kind:?}");
            assert_eq!(kind.moves_mount(), moves, "{kind:?}");
        }
    }

    #[test]
    fn request_body_defaults() {
        let body: CoordRequestBody =
            serde_json::from_value(json!({"kind": "dither"})).expect("body");
        assert_eq!(body.kind, CoordKind::Dither);
        assert_eq!(body.scope, CoordScope::Instance);
        assert!(body.params.is_null());
        assert!(body.id.is_none());
    }

    #[test]
    fn dtos_round_trip() {
        let id = Uuid::from_u128(7);
        let peer = CoordPeerDto {
            instance: "rig-b".into(),
            role: InstanceRole::Follower,
            state: PeerAckState::Late,
            detail: None,
        };
        let request = CoordRequestDto {
            id,
            kind: CoordKind::Dither,
            initiator: CoordInstanceRef {
                instance: "rig-a".into(),
                id: Uuid::from_u128(1),
            },
            phase: CoordPhase::Preparing,
            params: json!({"amount": 2}),
            created_at: fixed_time(),
            deadline_at: None,
            executing_at: None,
            released_at: None,
            peers: vec![peer.clone()],
            merged_with: vec![Uuid::from_u128(9)],
            result: None,
            error: None,
        };
        round_trip(&request);
        let wire = serde_json::to_value(&request).expect("json");
        assert_eq!(wire["peers"][0]["state"], "late");
        assert_eq!(wire["mergedWith"][0], Uuid::from_u128(9).to_string());
        round_trip(&CoordPhaseEvent {
            id,
            kind: CoordKind::Park,
            phase: CoordPhase::Released,
            peers: vec![peer],
        });
        round_trip(&CoordAckBody {
            state: AckDecision::Ready,
            detail: None,
        });
        round_trip(&HoldBody {
            reason: "clouds".into(),
            ttl_s: 30,
        });
        round_trip(&PeerHeartbeat {
            instance: "rig-b".into(),
            id,
            session_id: id,
            sequence: Some(SequenceRunStateDto::Running),
            exposing_until: Some(fixed_time()),
        });
        round_trip(&CoordPolicies {
            max_wait_s: 60,
            prepare_timeout_s: 90,
            settle_timeout_s: 60,
            coalesce_s: 5,
            on_leader_lost: OnLeaderLostDto::Continue,
            pause_on_guiding_lost: true,
            follow_target: false,
            follow_group_sequence: false,
            follower_may_move_mount: false,
        });
        round_trip(&CoordNotificationEvent {
            kind: CoordKind::Custom,
            from: CoordInstanceRef {
                instance: "rig-a".into(),
                id,
            },
            payload: json!({"a": 1}),
        });
    }
}
