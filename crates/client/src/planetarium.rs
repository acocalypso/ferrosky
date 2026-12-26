// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Planetarium routes (API.md section 19): one typed method per route.

use crate::{Client, ClientError};
use ferrosky_proto::{
    PlanetariumQuery, PlanetariumSiteDto, PlanetariumSource, PlanetariumTargetDto,
};
use reqwest::Method;

impl Client {
    /// `GET /planetarium/target`: the selected object of a planetarium in J2000 with its rotation
    /// and the catalogue object within 1 arcminute. `source` is the profile's preferred program
    /// when `None`; a daemon without one answers 409 `planetarium-not-configured`.
    pub async fn planetarium_target(
        &self,
        source: Option<PlanetariumSource>,
    ) -> Result<PlanetariumTargetDto, ClientError> {
        let request = self
            .req(Method::GET, "/planetarium/target", Some(self.inner.timeout))?
            .query(&PlanetariumQuery { source });
        Self::decode(self.send(request).await?).await
    }

    /// `GET /planetarium/site`: the observing site configured in a planetarium.
    pub async fn planetarium_site(
        &self,
        source: Option<PlanetariumSource>,
    ) -> Result<PlanetariumSiteDto, ClientError> {
        let request = self
            .req(Method::GET, "/planetarium/site", Some(self.inner.timeout))?
            .query(&PlanetariumQuery { source });
        Self::decode(self.send(request).await?).await
    }
}
