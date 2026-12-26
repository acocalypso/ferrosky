// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016–2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: https://github.com/isbeorn/nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/Equipment/MyPlanetarium/HNSKY.cs

//! HNSKY over TCP: `GET_TARGET` and `GET_LOCATION`, answers separated by spaces, angles in
//! radians.

use crate::error::{Error, Result};
use crate::{Config, Planetarium, Site, Target, j2000, parse_number, site as checked_site, tcp};
use std::future::Future;
use std::time::Duration;

/// A HNSKY client.
#[derive(Debug)]
pub struct Hnsky {
    host: String,
    port: u16,
    timeout: Duration,
}

impl Hnsky {
    /// A client for the program at `config.host:config.port`.
    #[must_use]
    pub fn new(config: &Config) -> Self {
        Self {
            host: config.host.clone(),
            port: config.port,
            timeout: config.timeout,
        }
    }

    async fn ask(&self, command: &str) -> Result<String> {
        let answer = tcp::query(&self.host, self.port, command, self.timeout).await?;
        Ok(answer.trim_end_matches(['\r', '\n']).to_owned())
    }
}

impl Planetarium for Hnsky {
    fn name(&self) -> &'static str {
        "HNSKY"
    }

    fn can_get_rotation(&self) -> bool {
        false
    }

    /// `GET_TARGET` answers `RA Dec Name PositionAngle` (radians, J2000); `?` means no target.
    async fn target(&self) -> Result<Target> {
        let answer = self.ask("GET_TARGET\r\n").await?;
        let fields: Vec<&str> = answer.split(' ').collect();
        if fields.first().is_none_or(|f| f.is_empty() || *f == "?")
            || fields.get(2).is_none_or(|f| f.is_empty())
        {
            return if answer.trim().is_empty() || fields.first() == Some(&"?") {
                Err(Error::NoSelection)
            } else {
                Err(Error::bad(format!("`{answer}` is not a HNSKY target")))
            };
        }
        j2000(
            Some(fields[2].to_owned()),
            parse_number(fields[0])?.to_degrees(),
            parse_number(fields[1])?.to_degrees(),
        )
    }

    /// `GET_LOCATION` answers `Longitude Latitude JulianDate` in radians; HNSKY counts longitude
    /// positive to the west, so the sign flips.
    async fn site(&self) -> Result<Site> {
        let answer = self.ask("GET_LOCATION\r\n").await?;
        let fields: Vec<&str> = answer.split(' ').collect();
        if fields.first().is_none_or(|f| f.is_empty() || *f == "?")
            || fields.get(1).is_none_or(|f| f.is_empty())
        {
            return Err(Error::bad(format!("`{answer}` is not a HNSKY location")));
        }
        checked_site(
            parse_number(fields[1])?.to_degrees(),
            -parse_number(fields[0])?.to_degrees(),
            0.0,
        )
    }

    fn rotation(&self) -> impl Future<Output = Result<Option<f64>>> + Send {
        std::future::ready(Ok(None))
    }
}
