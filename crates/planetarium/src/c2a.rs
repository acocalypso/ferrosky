// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016–2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: https://github.com/isbeorn/nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/Equipment/MyPlanetarium/C2A.cs

//! C2A over TCP: `GetRa;GetDe;` and `GetLatitude;GetLongitude;`, answers separated by `;`.

use crate::error::{Error, Result};
use crate::{Config, Planetarium, Site, Target, j2000, parse_number, site as checked_site, tcp};
use std::future::Future;
use std::time::Duration;

/// A C2A client.
#[derive(Debug)]
pub struct C2a {
    host: String,
    port: u16,
    timeout: Duration,
}

impl C2a {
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

impl Planetarium for C2a {
    fn name(&self) -> &'static str {
        "C2A"
    }

    fn can_get_rotation(&self) -> bool {
        false
    }

    /// Right ascension in hours and declination in degrees, J2000, then the object name. An
    /// empty answer means nothing is selected.
    async fn target(&self) -> Result<Target> {
        let answer = self.ask("GetRa;GetDe;\r\n").await?;
        if answer.is_empty() {
            return Err(Error::NoSelection);
        }
        let fields: Vec<&str> = answer.split(';').collect();
        let [ra, dec, ..] = fields.as_slice() else {
            return Err(Error::bad(format!("`{answer}` lacks the declination")));
        };
        j2000(
            fields.get(2).map(|name| (*name).to_owned()),
            parse_number(ra)? * 15.0,
            parse_number(dec)?,
        )
    }

    async fn site(&self) -> Result<Site> {
        let answer = self.ask("GetLatitude;GetLongitude;\r\n").await?;
        let fields: Vec<&str> = answer.split(';').collect();
        let [latitude, longitude, ..] = fields.as_slice() else {
            return Err(Error::bad(format!(
                "`{answer}` is not a latitude and longitude"
            )));
        };
        checked_site(parse_number(latitude)?, parse_number(longitude)?, 0.0)
    }

    fn rotation(&self) -> impl Future<Output = Result<Option<f64>>> + Send {
        std::future::ready(Ok(None))
    }
}
