// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Dual-rig coordination (`/coordination/*`, API.md section 12).

use crate::{Client, ClientError};
use ferrosky_proto::coord::{
    CoordAckBody, CoordHistoryDto, CoordRequestBody, CoordRequestDto, CoordinationDto, HoldBody,
    HoldDto, PeerHeartbeat, PeerHeartbeatReply, PeerTokenBody, PeerTokenDto,
};
use reqwest::Method;
use uuid::Uuid;

impl Client {
    /// `GET /coordination`: role, peers, the active request and the policies.
    pub async fn coordination(&self) -> Result<CoordinationDto, ClientError> {
        self.get_json("/coordination").await
    }

    /// `POST /coordination/requests`: ask the group for a barrier or send a notification. A
    /// follower daemon forwards the call to its leader.
    pub async fn coord_request(
        &self,
        body: &CoordRequestBody,
    ) -> Result<CoordRequestDto, ClientError> {
        self.send_json(Method::POST, "/coordination/requests", body)
            .await
    }

    /// `GET /coordination/requests/{id}`.
    pub async fn coord_request_get(&self, id: Uuid) -> Result<CoordRequestDto, ClientError> {
        self.get_json(&format!("/coordination/requests/{id}")).await
    }

    /// `POST /coordination/requests/{id}/ack`: answer a barrier in `preparing` (leader only).
    pub async fn coord_ack(
        &self,
        id: Uuid,
        body: &CoordAckBody,
    ) -> Result<CoordRequestDto, ClientError> {
        self.send_json(
            Method::POST,
            &format!("/coordination/requests/{id}/ack"),
            body,
        )
        .await
    }

    /// `POST /coordination/requests/{id}/cancel`.
    pub async fn coord_cancel(&self, id: Uuid) -> Result<CoordRequestDto, ClientError> {
        let rb = self.req(
            Method::POST,
            &format!("/coordination/requests/{id}/cancel"),
            Some(self.inner.timeout),
        )?;
        Self::decode(self.send(rb).await?).await
    }

    /// `POST /coordination/holds`: keep non-priority barriers waiting for up to `ttl_s`.
    pub async fn coord_hold(&self, body: &HoldBody) -> Result<HoldDto, ClientError> {
        self.send_json(Method::POST, "/coordination/holds", body)
            .await
    }

    /// `DELETE /coordination/holds/{id}`.
    pub async fn coord_release_hold(&self, id: Uuid) -> Result<(), ClientError> {
        let rb = self.req(
            Method::DELETE,
            &format!("/coordination/holds/{id}"),
            Some(self.inner.timeout),
        )?;
        self.send(rb).await?;
        Ok(())
    }

    /// `GET /coordination/history`: finished requests and mount motion windows.
    pub async fn coord_history(&self, limit: Option<u32>) -> Result<CoordHistoryDto, ClientError> {
        let path = match limit {
            Some(limit) => format!("/coordination/history?limit={limit}"),
            None => "/coordination/history".to_owned(),
        };
        self.get_json(&path).await
    }

    /// `POST /coordination/peers/heartbeat`: the follower's liveness call (leader only).
    pub async fn coord_heartbeat(
        &self,
        body: &PeerHeartbeat,
    ) -> Result<PeerHeartbeatReply, ClientError> {
        self.send_json(Method::POST, "/coordination/peers/heartbeat", body)
            .await
    }

    /// `POST /coordination/peer-tokens`: create the control token `peer-<instance>` (admin,
    /// leader only). The plaintext is shown once.
    pub async fn coord_peer_token(
        &self,
        body: &PeerTokenBody,
    ) -> Result<PeerTokenDto, ClientError> {
        self.send_json(Method::POST, "/coordination/peer-tokens", body)
            .await
    }
}
