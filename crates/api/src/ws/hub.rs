// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! WebSocket hub: the seams to the application (`EventSource`, `WsCommandHandler`),
//! topic filtering and the `/ws` route.

use crate::auth::{Access, PluginCaller, Principal};
use crate::problem::ApiResult;
use crate::ws::session::{SessionConfig, SessionCtx, run_session};
use axum::extract::{Extension, WebSocketUpgrade};
use axum::routing::{MethodRouter, get};
use ferrosky_proto::{ClientCommand, EventFrame, InstanceInfo, Scope, is_opt_in};
use futures::future::BoxFuture;
use std::sync::Arc;
use uuid::Uuid;

/// The journal cannot serve a resume cursor: events `from..=to` are missing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReplayGap {
    /// First missing sequence.
    pub from: u64,
    /// Last missing sequence.
    pub to: u64,
}

/// Source of events, implemented over the application's event journal.
pub trait EventSource: Send + Sync + 'static {
    /// Last assigned sequence.
    fn last_seq(&self) -> u64;
    /// Identity of this daemon run (changes on restart).
    fn session_id(&self) -> Uuid;
    /// Instance identity for the `hello` frame.
    fn instance(&self) -> InstanceInfo;
    /// Daemon version for the `hello` frame.
    fn server_version(&self) -> String {
        env!("CARGO_PKG_VERSION").to_owned()
    }
    /// Journal events with `seq > after` matching `filter`, or the missing range.
    fn replay(&self, after: u64, filter: &TopicFilter) -> Result<Vec<EventFrame>, ReplayGap>;
    /// Live feed. Create the receiver before reading `last_seq` to avoid races.
    fn subscribe(&self) -> tokio::sync::broadcast::Receiver<EventFrame>;
    /// Coalescing key for state topics (`Some`), `None` for discrete topics.
    fn state_key(&self, frame: &EventFrame) -> Option<String>;
    /// Resolves when the source is shutting down.
    fn shutdown(&self) -> BoxFuture<'_, ()> {
        Box::pin(std::future::pending())
    }
}

/// Executes client commands other than subscribe/unsubscribe/ping (e.g. `mount.jog`).
pub trait WsCommandHandler: Send + Sync + 'static {
    /// Run a command as `principal` (scope already checked by the session).
    fn handle(
        &self,
        principal: &Principal,
        msg: ClientCommand,
    ) -> BoxFuture<'_, ApiResult<serde_json::Value>>;
}

/// Commands of a plugin without the `mount` device permission: `mount.jog` is refused.
struct NoMountCommands(String);

impl WsCommandHandler for NoMountCommands {
    fn handle(
        &self,
        _: &Principal,
        msg: ClientCommand,
    ) -> BoxFuture<'_, ApiResult<serde_json::Value>> {
        let ClientCommand::MountJog { .. } = msg;
        Box::pin(async move {
            Err(crate::ApiProblem::new(
                ferrosky_proto::ProblemCode::Forbidden,
                format!(
                    "plugin {} has no permission for the device kind mount",
                    self.0
                ),
            )
            .with_reason("plugin-permission-denied", &[("plugin", self.0.clone())]))
        })
    }
}

/// Scope needed for a command.
#[must_use]
pub fn command_scope(cmd: &ClientCommand) -> Scope {
    match cmd {
        ClientCommand::MountJog { .. } => Scope::Control,
    }
}

/// Set of subscribed topic patterns. `*` suffix wildcards; opt-in topics (`log`,
/// `guider.frame`) only match when named exactly.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TopicFilter {
    patterns: Vec<String>,
}

impl TopicFilter {
    /// Build from patterns.
    #[must_use]
    pub fn parse(topics: &[String]) -> Self {
        let mut f = Self::default();
        f.add(topics);
        f
    }

    /// Add patterns (duplicates ignored).
    pub fn add(&mut self, topics: &[String]) {
        for t in topics {
            let t = t.trim();
            if !t.is_empty() && !self.patterns.iter().any(|p| p == t) {
                self.patterns.push(t.to_owned());
            }
        }
    }

    /// Remove patterns.
    pub fn remove(&mut self, topics: &[String]) {
        self.patterns
            .retain(|p| !topics.iter().any(|t| t.trim() == p));
    }

    /// Active patterns.
    #[must_use]
    pub fn patterns(&self) -> &[String] {
        &self.patterns
    }

    /// No patterns.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.patterns.is_empty()
    }

    /// Does `topic` match any pattern?
    #[must_use]
    pub fn matches(&self, topic: &str) -> bool {
        self.patterns.iter().any(|p| match p.strip_suffix('*') {
            Some(prefix) => topic.starts_with(prefix) && !is_opt_in(topic),
            None => p == topic,
        })
    }
}

/// Subprotocol offered by the server.
pub const SUBPROTOCOL: &str = "ferrosky.v1";

/// The `/ws` route with default session limits.
pub fn ws_route(source: Arc<dyn EventSource>, commands: Arc<dyn WsCommandHandler>) -> MethodRouter {
    ws_route_with(source, commands, SessionConfig::default())
}

/// The `/ws` route with explicit session limits (tests use small ones).
pub fn ws_route_with(
    source: Arc<dyn EventSource>,
    commands: Arc<dyn WsCommandHandler>,
    cfg: SessionConfig,
) -> MethodRouter {
    get(
        move |ws: WebSocketUpgrade,
              principal: Option<Extension<Principal>>,
              access: Option<Extension<Access>>,
              plugin: Option<Extension<PluginCaller>>| {
            let source = source.clone();
            let commands: Arc<dyn WsCommandHandler> = match plugin {
                Some(Extension(PluginCaller(grant)))
                    if !grant.devices.iter().any(|d| d == "mount") =>
                {
                    Arc::new(NoMountCommands(grant.plugin))
                }
                _ => commands.clone(),
            };
            async move {
                let principal = principal.map_or_else(
                    || Principal {
                        scope: Scope::Read,
                        name: "anonymous".to_owned(),
                    },
                    |Extension(p)| p,
                );
                ws.protocols([SUBPROTOCOL]).on_upgrade(move |socket| {
                    run_session(
                        socket,
                        SessionCtx {
                            source,
                            commands,
                            principal,
                            access: access.map(|Extension(access)| access),
                            cfg,
                        },
                    )
                })
            }
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(p: &[&str]) -> TopicFilter {
        TopicFilter::parse(&p.iter().map(ToString::to_string).collect::<Vec<_>>())
    }

    #[test]
    fn wildcard_rules() {
        let all = f(&["*"]);
        assert!(all.matches("job.created") && !all.matches("log") && !all.matches("guider.frame"));
        let dev = f(&["device.*", "log"]);
        assert!(dev.matches("device.state") && dev.matches("log") && !dev.matches("job.created"));
        assert!(!f(&["lo*"]).matches("log"));
        assert!(f(&["job.progress"]).matches("job.progress"));
        assert!(!f(&["job.progress"]).matches("job.created"));
        let mut x = f(&["a.*", "b"]);
        x.remove(&["a.*".to_owned()]);
        assert_eq!(x.patterns(), ["b".to_owned()]);
    }
}
