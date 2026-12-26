// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The follower's link to the leader (ARCHITECTURE 15.3): heartbeat, event subscription,
//! request forwarding and resync.
//!
//! One heartbeat round trip every `heartbeat` measures both directions. `link_lost` without a
//! successful one yields [`LinkEvent::Lost`]; the next success yields [`LinkEvent::Up`] with a
//! fresh `GET coordination` snapshot and whether the leader's session id changed (it restarted).
//! The event subscription (`coord.*`, mount state, `guider.*`) reconnects on its own; a `Gap` or
//! a reconnect makes the next heartbeat re-read the snapshot so the service can resolve
//! in-flight requests from it.

use crate::config::Policies;
use crate::engine::{CoordError, PeerRef};
use ferrosky_client::{Client, ClientConfig, ClientError, StreamItem, Url};
use ferrosky_proto::coord::{
    CoordAckBody, CoordHoldEvent, CoordKind, CoordNotificationEvent, CoordPeerEvent,
    CoordPhaseEvent, CoordRequestBody, CoordRequestDto, CoordinationDto, HoldBody, HoldDto,
    PeerHeartbeat, PeerLink, SequenceRunStateDto,
};
use ferrosky_proto::{EventFrame, ProblemCode, Timestamp};
use futures::StreamExt;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Notify, mpsc, watch};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

/// Attempts of a forwarded call before it reports the leader as unreachable.
const FORWARD_ATTEMPTS: u32 = 4;
/// Pause between attempts of a forwarded call.
const FORWARD_PAUSE: Duration = Duration::from_millis(250);
/// Capacity of the event queue towards the service.
pub const EVENT_QUEUE: usize = 512;
/// Topics the link subscribes to on the leader.
const TOPICS: &[&str] = &["coord.*", "device.state", "guider.*"];

/// What a heartbeat reports about this instance besides its identity.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HeartbeatInfo {
    /// State of the local sequence run, if any.
    pub sequence: Option<SequenceRunStateDto>,
    /// End of the exposure the capture gate is waiting for, if any.
    pub exposing_until: Option<Timestamp>,
}

/// Source of [`HeartbeatInfo`], called before every heartbeat.
pub type HeartbeatSource = Arc<dyn Fn() -> HeartbeatInfo + Send + Sync>;

/// How a follower reaches its leader.
#[derive(Clone)]
pub struct LinkConfig {
    /// Base URL of the leader (`http://host:port`).
    pub leader: String,
    /// Control token issued by the leader (`peer-<instance>`).
    pub token: String,
    /// Heartbeat period.
    pub heartbeat: Duration,
    /// Time without a successful round trip after which the link is lost.
    pub link_lost: Duration,
    /// Session id of this daemon run (reported in every heartbeat).
    pub session_id: Uuid,
    /// Source of the sequence state and the exposure end for the heartbeat.
    pub info: HeartbeatSource,
}

impl LinkConfig {
    /// Link settings of a follower from its validated policies.
    ///
    /// # Errors
    /// The policies have no leader URL or token (they do not describe a follower).
    pub fn from_policies(
        policies: &Policies,
        session_id: Uuid,
        info: HeartbeatSource,
    ) -> Result<Self, String> {
        Ok(Self {
            leader: policies
                .leader
                .clone()
                .ok_or("a follower needs a leader URL")?,
            token: policies
                .token
                .clone()
                .ok_or("a follower needs a leader token")?,
            heartbeat: policies.heartbeat,
            link_lost: policies.link_lost,
            session_id,
            info,
        })
    }
}

impl std::fmt::Debug for LinkConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LinkConfig")
            .field("leader", &self.leader)
            .field("heartbeat", &self.heartbeat)
            .field("link_lost", &self.link_lost)
            .finish_non_exhaustive()
    }
}

/// Something that happened on the link.
#[derive(Clone, Debug)]
pub enum LinkEvent {
    /// The link came up, or its state must be re-read (gap, reconnect, leader restart).
    Up {
        /// The leader's session id changed: it restarted and forgot every request.
        session_changed: bool,
        /// `GET coordination` read right after the successful heartbeat.
        snapshot: Box<CoordinationDto>,
        /// Instance name of the leader, from its heartbeat reply.
        leader: Option<String>,
    },
    /// No successful round trip for `link_lost`.
    Lost,
    /// A request phase changed on the leader.
    Phase(CoordPhaseEvent),
    /// A request was created, merged or finished.
    Request(CoordRequestDto),
    /// A notification fanned out by the leader.
    Notification(CoordNotificationEvent),
    /// A hold changed.
    Hold(CoordHoldEvent),
    /// A peer link of the leader changed.
    Peer(CoordPeerEvent),
    /// Any other subscribed event (`device.state` of the mount, `guider.*`).
    Remote(EventFrame),
}

/// Handle of the follower's link task. Cheap to clone; the task stops with `shutdown`.
#[derive(Clone)]
pub struct PeerLinkHandle {
    client: Client,
    link: watch::Receiver<PeerLink>,
    resync: Arc<Notify>,
}

impl std::fmt::Debug for PeerLinkHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PeerLinkHandle")
            .field("link", &*self.link.borrow())
            .finish_non_exhaustive()
    }
}

struct Task {
    cfg: LinkConfig,
    me: PeerRef,
    client: Client,
    events: mpsc::Sender<LinkEvent>,
    link: watch::Sender<PeerLink>,
    resync: Arc<Notify>,
}

impl PeerLinkHandle {
    /// Start the link task. Must run inside a tokio runtime. An unusable leader URL makes
    /// every call fail with `LeaderUnreachable`.
    #[must_use]
    pub fn spawn(
        cfg: LinkConfig,
        me: PeerRef,
        events: mpsc::Sender<LinkEvent>,
        shutdown: CancellationToken,
    ) -> Self {
        let timeout =
            (cfg.link_lost / 3).clamp(Duration::from_millis(200), Duration::from_secs(10));
        let url = cfg.leader.parse::<Url>().unwrap_or_else(|_| fallback_url());
        let mut client_cfg = ClientConfig::new(url).with_token(cfg.token.clone());
        client_cfg.timeout = timeout;
        let client = Client::new(client_cfg).unwrap_or_else(|_| fallback_client());
        let (link_tx, link_rx) = watch::channel(PeerLink::Lost);
        let resync = Arc::new(Notify::new());
        let task = Task {
            cfg,
            me,
            client: client.clone(),
            events,
            link: link_tx,
            resync: resync.clone(),
        };
        tokio::spawn(task.run(shutdown));
        Self {
            client,
            link: link_rx,
            resync,
        }
    }

    /// The link state (starts `Lost` until the first heartbeat succeeds).
    #[must_use]
    pub fn link(&self) -> watch::Receiver<PeerLink> {
        self.link.clone()
    }

    /// The HTTP client bound to the leader (for the `peer:` mirrors of wave 4).
    #[must_use]
    pub fn client(&self) -> &Client {
        &self.client
    }

    /// Re-read the leader's snapshot at the next heartbeat.
    pub fn request_resync(&self) {
        self.resync.notify_one();
    }

    /// Forward a request to the leader. The id is generated here when the body has none and
    /// reused on every retry, so a lost reply never creates a second request.
    ///
    /// # Errors
    /// [`CoordError::LeaderUnreachable`] when every attempt failed on the transport, otherwise
    /// the leader's refusal mapped to a [`CoordError`].
    pub async fn forward(&self, mut body: CoordRequestBody) -> Result<CoordRequestDto, CoordError> {
        let id = *body.id.get_or_insert_with(Uuid::now_v7);
        let kind = body.kind;
        self.retry(|| self.client.coord_request(&body), kind, Some(id))
            .await
    }

    /// Answer a barrier on the leader.
    ///
    /// # Errors
    /// See [`PeerLinkHandle::forward`].
    pub async fn ack(&self, id: Uuid, ack: CoordAckBody) -> Result<(), CoordError> {
        self.retry(
            || self.client.coord_ack(id, &ack),
            CoordKind::Custom,
            Some(id),
        )
        .await
        .map(|_| ())
    }

    /// Cancel a request on the leader.
    ///
    /// # Errors
    /// See [`PeerLinkHandle::forward`].
    pub async fn cancel(&self, id: Uuid) -> Result<CoordRequestDto, CoordError> {
        self.retry(|| self.client.coord_cancel(id), CoordKind::Custom, Some(id))
            .await
    }

    /// Read one request from the leader.
    ///
    /// # Errors
    /// See [`PeerLinkHandle::forward`].
    pub async fn request(&self, id: Uuid) -> Result<CoordRequestDto, CoordError> {
        self.retry(
            || self.client.coord_request_get(id),
            CoordKind::Custom,
            Some(id),
        )
        .await
    }

    /// Place a hold on the leader.
    ///
    /// # Errors
    /// See [`PeerLinkHandle::forward`].
    pub async fn hold(&self, body: HoldBody) -> Result<HoldDto, CoordError> {
        let ttl = body.ttl_s;
        self.retry(|| self.client.coord_hold(&body), CoordKind::Hold, None)
            .await
            .map_err(|error| match error {
                CoordError::HoldTtl(_) => CoordError::HoldTtl(ttl),
                other => other,
            })
    }

    /// Release a hold on the leader.
    ///
    /// # Errors
    /// See [`PeerLinkHandle::forward`].
    pub async fn release_hold(&self, id: Uuid) -> Result<(), CoordError> {
        self.retry(
            || self.client.coord_release_hold(id),
            CoordKind::Hold,
            Some(id),
        )
        .await
    }

    async fn retry<T, F, Fut>(
        &self,
        call: F,
        kind: CoordKind,
        id: Option<Uuid>,
    ) -> Result<T, CoordError>
    where
        F: Fn() -> Fut,
        Fut: std::future::Future<Output = Result<T, ClientError>>,
    {
        let mut last = None;
        for attempt in 0..FORWARD_ATTEMPTS {
            if attempt > 0 {
                tokio::time::sleep(FORWARD_PAUSE).await;
            }
            match call().await {
                Ok(value) => return Ok(value),
                Err(error) if transient(&error) => last = Some(error),
                Err(error) => return Err(map_client_error(&error, kind, id)),
            }
        }
        Err(last.map_or_else(
            || CoordError::LeaderUnreachable("no attempt was made".into()),
            |error| CoordError::LeaderUnreachable(error.to_string()),
        ))
    }
}

/// Stand-in for an unparsable leader URL: every call then fails as unreachable.
fn fallback_url() -> Url {
    Url::parse("http://localhost:9/").expect("constant URL parses")
}

fn fallback_client() -> Client {
    Client::new(ClientConfig::new(fallback_url())).expect("default client builds")
}

/// A failure worth retrying: nothing reached the coordination logic.
fn transient(error: &ClientError) -> bool {
    match error {
        ClientError::Http(_) | ClientError::Ws(_) | ClientError::Timeout => true,
        ClientError::Status { status, .. } => *status >= 500,
        ClientError::Problem(problem) => {
            problem.code == ProblemCode::Unavailable && problem.reason.is_none()
        }
        _ => false,
    }
}

/// Map a refusal of the leader's coordination routes onto the engine's error type.
#[must_use]
pub fn map_client_error(error: &ClientError, kind: CoordKind, id: Option<Uuid>) -> CoordError {
    let Some(problem) = error.problem() else {
        return CoordError::LeaderUnreachable(error.to_string());
    };
    let detail = problem
        .detail
        .clone()
        .unwrap_or_else(|| problem.title.clone());
    match problem.reason.as_deref() {
        Some("coordination-not-permitted") => CoordError::NotPermitted(kind),
        Some("coordination-no-group") => CoordError::NoGroup,
        Some("coordination-not-leader") => CoordError::NotLeader,
        Some("coordination-request-not-found") => {
            CoordError::RequestNotFound(id.unwrap_or_default())
        }
        Some("coordination-hold-not-found") => CoordError::HoldNotFound(id.unwrap_or_default()),
        Some("coordination-hold-ttl") => CoordError::HoldTtl(0),
        Some("coordination-leader-unreachable") => CoordError::LeaderUnreachable(detail),
        _ => CoordError::Invalid(detail),
    }
}

impl Task {
    async fn run(self, shutdown: CancellationToken) {
        let events = tokio::spawn(stream_events(
            self.client.clone(),
            self.events.clone(),
            self.resync.clone(),
            shutdown.clone(),
        ));
        let mut ticker = tokio::time::interval(self.cfg.heartbeat);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let started = Instant::now();
        let mut last_ok: Option<Instant> = None;
        let mut session: Option<Uuid> = None;
        let mut up = false;
        // A link that never came up is reported lost once as well, so a follower that starts
        // without its leader applies `onLeaderLost`.
        let mut lost_reported = false;
        let mut resync = false;
        loop {
            tokio::select! {
                () = shutdown.cancelled() => break,
                _ = ticker.tick() => {}
                () = self.resync.notified() => resync = true,
            }
            let info = (self.cfg.info)();
            let beat = PeerHeartbeat {
                instance: self.me.instance.clone(),
                id: self.me.id,
                session_id: self.cfg.session_id,
                sequence: info.sequence,
                exposing_until: info.exposing_until,
            };
            match self.client.coord_heartbeat(&beat).await {
                Ok(reply) => {
                    last_ok = Some(Instant::now());
                    let changed = session.is_some_and(|known| known != reply.session_id);
                    session = Some(reply.session_id);
                    let leader = Some(reply.leader.instance.clone());
                    if !up || changed || resync {
                        match self.client.coordination().await {
                            Ok(snapshot) => {
                                resync = false;
                                up = true;
                                lost_reported = false;
                                self.link.send_replace(PeerLink::Up);
                                let event = LinkEvent::Up {
                                    session_changed: changed,
                                    snapshot: Box::new(snapshot),
                                    leader: leader.clone(),
                                };
                                if self.events.send(event).await.is_err() {
                                    break;
                                }
                            }
                            Err(error) => {
                                tracing::debug!(%error, "coordination snapshot failed");
                                // Remember the restart: the next try reports it.
                                if changed {
                                    session = None;
                                    resync = true;
                                }
                            }
                        }
                    }
                }
                Err(error) => {
                    tracing::debug!(%error, "heartbeat to the leader failed");
                    let since = last_ok.unwrap_or(started);
                    if !lost_reported && since.elapsed() >= self.cfg.link_lost {
                        up = false;
                        lost_reported = true;
                        self.link.send_replace(PeerLink::Lost);
                        if self.events.send(LinkEvent::Lost).await.is_err() {
                            break;
                        }
                    }
                }
            }
        }
        events.abort();
    }
}

/// Subscribe to the leader's events and forward them; reconnects forever.
async fn stream_events(
    client: Client,
    events: mpsc::Sender<LinkEvent>,
    resync: Arc<Notify>,
    shutdown: CancellationToken,
) {
    loop {
        let stream = tokio::select! {
            () = shutdown.cancelled() => return,
            stream = client.events(TOPICS, None) => stream,
        };
        match stream {
            Ok(mut stream) => loop {
                let item = tokio::select! {
                    () = shutdown.cancelled() => return,
                    item = stream.next() => item,
                };
                match item {
                    Some(Ok(StreamItem::Event(frame))) => {
                        if let Some(event) = decode(frame)
                            && events.send(event).await.is_err()
                        {
                            return;
                        }
                    }
                    Some(Ok(StreamItem::Gap { .. } | StreamItem::Reconnected { .. })) => {
                        resync.notify_one();
                    }
                    Some(Err(error)) => tracing::debug!(%error, "leader event stream error"),
                    None => break,
                }
            },
            Err(error) => tracing::debug!(%error, "leader event stream unavailable"),
        }
        tokio::select! {
            () = shutdown.cancelled() => return,
            () = tokio::time::sleep(Duration::from_secs(1)) => {}
        }
    }
}

/// Turn a subscribed frame into a link event; unknown or malformed frames are dropped.
fn decode(frame: EventFrame) -> Option<LinkEvent> {
    let data = frame.data.clone();
    match frame.topic.as_str() {
        "coord.request" => serde_json::from_value(data).ok().map(LinkEvent::Request),
        "coord.phase" => serde_json::from_value(data).ok().map(LinkEvent::Phase),
        "coord.notification" => serde_json::from_value(data)
            .ok()
            .map(LinkEvent::Notification),
        "coord.hold" => serde_json::from_value(data).ok().map(LinkEvent::Hold),
        "coord.peer" => serde_json::from_value(data).ok().map(LinkEvent::Peer),
        "device.state" => (frame.data.get("kind").and_then(|kind| kind.as_str()) == Some("mount"))
            .then_some(LinkEvent::Remote(frame)),
        topic if topic.starts_with("guider.") => Some(LinkEvent::Remote(frame)),
        _ => None,
    }
}

#[cfg(test)]
mod tests;
