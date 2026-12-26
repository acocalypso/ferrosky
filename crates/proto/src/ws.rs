// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! WebSocket control messages (API.md section 7).

use crate::{InstanceInfo, Problem, PulseDirectionDto};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

/// `subscribe` payload.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SubscribeMsg {
    /// Client correlation id.
    pub id: Option<String>,
    /// Topic patterns (`*` suffix wildcard).
    pub topics: Vec<String>,
    /// Replay events with `seq` greater than this.
    pub resume_after: Option<u64>,
}

/// `unsubscribe` payload.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct UnsubscribeMsg {
    /// Client correlation id.
    pub id: Option<String>,
    /// Patterns to drop.
    pub topics: Vec<String>,
}

/// `ping` payload.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PingMsg {
    /// Echoed in `pong`.
    pub id: Option<String>,
}

/// `mount.jog` payload (deadman: repeat at least every second).
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct MountJogMsg {
    /// Client correlation id.
    pub id: Option<String>,
    /// Direction.
    pub direction: PulseDirectionDto,
    /// Rate, deg/s; 0 stops.
    pub rate_deg_s: f64,
}

/// Client to server message.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(tag = "op")]
pub enum ClientMsg {
    /// Subscribe.
    #[serde(rename = "subscribe")]
    Subscribe(SubscribeMsg),
    /// Unsubscribe.
    #[serde(rename = "unsubscribe")]
    Unsubscribe(UnsubscribeMsg),
    /// Ping.
    #[serde(rename = "ping")]
    Ping(PingMsg),
    /// Jog the mount.
    #[serde(rename = "mount.jog")]
    MountJog(MountJogMsg),
}

/// Commands a session forwards to the application.
#[derive(Clone, Debug, PartialEq)]
pub enum ClientCommand {
    /// `mount.jog`.
    MountJog {
        /// Direction.
        direction: PulseDirectionDto,
        /// Rate, deg/s.
        rate_deg_s: f64,
    },
}

/// `hello` payload.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct HelloMsg {
    /// Daemon version.
    pub server_version: String,
    /// API version.
    pub api_version: String,
    /// Last assigned sequence.
    pub last_seq: u64,
    /// Changes on daemon restart.
    pub session_id: Uuid,
    /// Instance identity.
    pub instance: InstanceInfo,
}

/// `subscribed` payload.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SubscribedMsg {
    /// Request id, when given.
    pub id: Option<String>,
    /// All active patterns.
    pub topics: Vec<String>,
    /// The `resumeAfter` value when a replay was performed.
    pub replayed_from: Option<u64>,
}

/// `gap` payload.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GapMsg {
    /// First missing sequence.
    pub from: u64,
    /// Last missing sequence.
    pub to: u64,
}

/// `pong` payload.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PongMsg {
    /// Echoed id.
    pub id: Option<String>,
}

/// `error` payload.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ErrorMsg {
    /// Request id.
    pub id: Option<String>,
    /// Problem.
    pub problem: Problem,
}

/// `result` payload.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ResultMsg {
    /// Request id.
    pub id: Option<String>,
    /// Result.
    #[schema(value_type = Object)]
    pub data: serde_json::Value,
}

/// Server to client control frame (event frames carry `seq` instead of `op`).
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(tag = "op", rename_all = "lowercase")]
pub enum ServerControl {
    /// First frame.
    Hello(HelloMsg),
    /// Subscription ack.
    Subscribed(SubscribedMsg),
    /// Missed events.
    Gap(GapMsg),
    /// Ping answer.
    Pong(PongMsg),
    /// Rejected command.
    Error(ErrorMsg),
    /// Command result.
    Result(ResultMsg),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_msgs_parse() {
        let m: ClientMsg = serde_json::from_str(
            r#"{"op":"subscribe","id":"1","topics":["device.*"],"resumeAfter":10}"#,
        )
        .unwrap();
        assert!(matches!(m, ClientMsg::Subscribe(s) if s.resume_after == Some(10)));
        let m: ClientMsg = serde_json::from_str(
            r#"{"op":"mount.jog","id":"4","direction":"east","rateDegS":0.5}"#,
        )
        .unwrap();
        assert!(matches!(m, ClientMsg::MountJog(_)));
        assert!(serde_json::from_str::<ClientMsg>(r#"{"op":"nope"}"#).is_err());
    }

    #[test]
    fn server_control_shape() {
        let v = serde_json::to_value(ServerControl::Gap(GapMsg { from: 1, to: 2 })).unwrap();
        assert_eq!(v, serde_json::json!({"op":"gap","from":1,"to":2}));
        let v = serde_json::to_value(ServerControl::Pong(PongMsg { id: None })).unwrap();
        assert!(v["id"].is_null());
    }
}
