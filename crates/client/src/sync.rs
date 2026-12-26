// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! GNSS state, site sync and time sync (API.md section 18): one typed method per route.

use crate::{Client, ClientError};
use ferrosky_proto::{GnssStateDto, Job, SiteSyncRequest, TimeSyncRequest, TimeSyncResult};
use reqwest::Method;
use std::time::Duration;

impl Client {
    /// `GET /site/gnss`: the GNSS service state with the newest fix and its age.
    pub async fn gnss_state(&self) -> Result<GnssStateDto, ClientError> {
        self.get_json("/site/gnss").await
    }

    /// `POST /site/sync` (admin): the `site.sync` job. A move beyond the daemon's
    /// `[site] confirmDistanceKm` answers 409 `site-far-move-unconfirmed` unless
    /// `request.confirm` is set.
    pub async fn sync_site(
        &self,
        request: &SiteSyncRequest,
        wait: Option<Duration>,
    ) -> Result<Job, ClientError> {
        self.job_request(Method::POST, "/site/sync", request, wait)
            .await
    }

    /// `POST /system/time/sync` (admin): set the daemon clock (or, when allowed, the host
    /// clock) from the client's time or from GNSS.
    pub async fn sync_time(
        &self,
        request: &TimeSyncRequest,
    ) -> Result<TimeSyncResult, ClientError> {
        self.send_json(Method::POST, "/system/time/sync", request)
            .await
    }
}
