// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016–2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: https://github.com/isbeorn/nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/Equipment/MyPlanetarium/CartesDuCiel.cs

//! Cartes du Ciel (`SkyChart`) over its TCP server: `GETSELECTEDOBJECT`, `GETRA F`, `GETDEC F`,
//! `GETCHARTEQSYS F` and `GETOBS`. Answers start with `OK!`.
//!
//! The selected object comes with its equinox; positions of date are converted to J2000 with the
//! astrometry crate at the clock's time. Without a selection the chart centre is read.

use crate::error::{Error, Result};
use crate::sexagesimal::sexagesimal;
use crate::{Config, Planetarium, Site, Target, j2000, parse_number, site as checked_site, tcp};
use ferrosky_astrometry::jnow_to_j2000;
use ferrosky_core::clock::Clock;
use ferrosky_core::coords::{Epoch, Equatorial};
use ferrosky_core::units::Angle;
use std::fmt;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

/// A Cartes du Ciel client.
pub struct CartesDuCiel {
    host: String,
    port: u16,
    timeout: Duration,
    clock: Arc<dyn Clock>,
}

impl fmt::Debug for CartesDuCiel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CartesDuCiel")
            .field("host", &self.host)
            .field("port", &self.port)
            .finish_non_exhaustive()
    }
}

/// The text after `key` up to the next whitespace.
fn token_after<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    let start = text.find(key)? + key.len();
    text[start..].split_whitespace().next()
}

impl CartesDuCiel {
    /// A client for the program at `config.host:config.port`.
    #[must_use]
    pub fn new(config: &Config, clock: Arc<dyn Clock>) -> Self {
        Self {
            host: config.host.clone(),
            port: config.port,
            timeout: config.timeout,
            clock,
        }
    }

    async fn ask(&self, command: &str) -> Result<String> {
        tcp::query(&self.host, self.port, command, self.timeout).await
    }

    /// Convert to J2000 when the answer is in the equinox of date.
    fn to_j2000(&self, ra_deg: f64, dec_deg: f64, equinox_2000: bool) -> (f64, f64) {
        if equinox_2000 {
            return (ra_deg, dec_deg);
        }
        let of_date = Equatorial {
            ra: Angle::from_deg(ra_deg),
            dec: Angle::from_deg(dec_deg),
            epoch: Epoch::JNow,
        };
        let result = jnow_to_j2000(of_date, self.clock.now());
        (result.ra.wrap_0_360().deg(), result.dec.deg())
    }

    /// The chart centre, used when nothing is selected.
    async fn view(&self) -> Result<Target> {
        let ra = self.ask("GETRA F\r\n").await?;
        let dec = self.ask("GETDEC F\r\n").await?;
        let equinox = self.ask("GETCHARTEQSYS F\r\n").await?;
        if !ra.starts_with("OK!") || !dec.starts_with("OK!") {
            return Err(Error::NoSelection);
        }
        let value = |answer: &str| answer.replacen("OK!", "", 1).trim().to_owned();
        let ra_deg = parse_number(&value(&ra))? * 15.0;
        let dec_deg = parse_number(&value(&dec))?;
        let (ra_deg, dec_deg) = self.to_j2000(
            ra_deg,
            dec_deg,
            value(&equinox).to_lowercase().contains("2000"),
        );
        j2000(None, ra_deg, dec_deg)
    }
}

impl Planetarium for CartesDuCiel {
    fn name(&self) -> &'static str {
        "Cartes Du Ciel"
    }

    fn can_get_rotation(&self) -> bool {
        false
    }

    async fn target(&self) -> Result<Target> {
        let answer = self.ask("GETSELECTEDOBJECT\r\n").await?;
        if !answer.starts_with("OK!") {
            return self.view().await;
        }
        let columns: Vec<&str> = answer.split('\t').collect();
        // `OK!` with fewer than two columns: CdC listens, but the user selected nothing.
        if columns.len() < 2 {
            return self.view().await;
        }
        let ra_text = columns[0].replacen("OK!", "", 1);
        let ra_text = ra_text.split_whitespace().next().unwrap_or_default();
        let dec_text = columns[1].find(['+', '-']).map_or("", |at| {
            columns[1][at..]
                .split_whitespace()
                .next()
                .unwrap_or_default()
        });
        let (Some(ra_hours), Some(dec_deg)) = (sexagesimal(ra_text), sexagesimal(dec_text)) else {
            return Err(Error::NoSelection);
        };
        let Some(equinox) = columns.last().and_then(|last| {
            last.find("Equinox:")
                .map(|at| &last[at + "Equinox:".len()..])
        }) else {
            return Err(Error::NoSelection);
        };
        let (ra_deg, dec_deg) = self.to_j2000(
            ra_hours * 15.0,
            dec_deg,
            equinox.to_lowercase().contains("2000"),
        );
        j2000(columns.get(3).map(|n| (*n).to_owned()), ra_deg, dec_deg)
    }

    /// `GETOBS` answers `OK!OBS-LAT:+48d08m00s OBS-LON:-011d34m00s OBS-ALT:520m ...`; `CdC` counts
    /// longitude positive to the west, so the sign flips.
    async fn site(&self) -> Result<Site> {
        let answer = self.ask("GETOBS\r\n").await?;
        if !answer.starts_with("OK!") {
            return Err(Error::bad(format!(
                "`{}` is not a CdC observatory",
                answer.trim()
            )));
        }
        let signed = |key: &str| {
            token_after(&answer, key)
                .filter(|token| token.starts_with(['+', '-']))
                .and_then(sexagesimal)
        };
        let latitude = signed("LAT:");
        let longitude = signed("LON:");
        let elevation = token_after(&answer, "ALT:")
            .filter(|token| token.contains('m'))
            .and_then(sexagesimal);
        let (Some(latitude), Some(longitude), Some(elevation)) = (latitude, longitude, elevation)
        else {
            return Err(Error::bad(format!(
                "`{}` lacks LAT, LON or ALT",
                answer.trim()
            )));
        };
        checked_site(latitude, -longitude, elevation)
    }

    fn rotation(&self) -> impl Future<Output = Result<Option<f64>>> + Send {
        std::future::ready(Ok(None))
    }
}
