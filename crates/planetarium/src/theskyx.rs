// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016–2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: https://github.com/isbeorn/nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/Equipment/MyPlanetarium/TheSkyX.cs

//! `TheSkyX` over its TCP scripting server: JavaScript snippets framed by socket packet comments.
//! The answer is `value|No error. Error = 0.`.

use crate::error::{Error, Result};
use crate::{Config, Planetarium, Site, Target, j2000, parse_number, site as checked_site, tcp};
use std::time::Duration;

const OK: &str = "No error. Error = 0.";

const TARGET_SCRIPT: &[&str] = &[
    "/* Java Script */",
    "/* Socket Start Packet */",
    "var Out = \"\";",
    "var Target56 = 0;",
    "var Target57 = 0;",
    "var Name0 = \"\";",
    "sky6ObjectInformation.Property(56);",
    "Target56 = sky6ObjectInformation.ObjInfoPropOut;",
    "sky6ObjectInformation.Property(57);",
    "Target57 = sky6ObjectInformation.ObjInfoPropOut;",
    "sky6ObjectInformation.Property(0);",
    "Name0 = sky6ObjectInformation.ObjInfoPropOut;",
    "Out = String(Target56) + \",\" + String(Target57) + \",\" + String(Name0);",
    "/* Socket End Packet */",
];

const CENTRE_SCRIPT: &[&str] = &[
    "/* Java Script */",
    "/* Socket Start Packet */",
    "var Out = \"\";",
    "var chartRA = 0;",
    "var chartDec = 0;",
    "chartRA = sky6StarChart.RightAscension;",
    "chartDec = sky6StarChart.Declination;",
    "Out = String(chartRA) + \",\" + String(chartDec);",
    "/* Socket End Packet */",
];

const SITE_SCRIPT: &[&str] = &[
    "/* Java Script */",
    "/* Socket Start Packet */",
    "var Out = \"\";",
    "var Lat = 0;",
    "var Long = 0;",
    "var Elevation = 0;",
    "sky6StarChart.DocumentProperty(0);",
    "Lat = sky6StarChart.DocPropOut;",
    "sky6StarChart.DocumentProperty(1);",
    "Long = sky6StarChart.DocPropOut;",
    "sky6StarChart.DocumentProperty(3);",
    "Elevation = sky6StarChart.DocPropOut;",
    "Out = String(Lat) + \",\" + String(Long) + \",\" + String(Elevation);",
    "/* Socket End Packet */",
];

const ROTATION_SCRIPT: &[&str] = &[
    "/* Java Script */",
    "/* Socket Start Packet */",
    "var angle = NaN;",
    "var fov = sky6MyFOVs;",
    "for (var i = 0; i < fov.Count; i++) {",
    "fov.Name(i);",
    "var name = fov.OutString;",
    "fov.Property(name, 0, 0);",
    "var isVisible = fov.OutVar;",
    "fov.Property(name, 0, 2);",
    "var refFrame = fov.OutVar;",
    "if (isVisible == 1 && refFrame == 0) {",
    "fov.Property(name, 0, 1);",
    "angle = fov.OutVar;",
    "break; } }",
    "Out = String(angle);",
    "/* Socket End Packet */",
];

fn script(lines: &[&str]) -> String {
    lines.join("\r\n")
}

/// A `TheSkyX` client.
#[derive(Debug)]
pub struct TheSkyX {
    host: String,
    port: u16,
    use_selected_object: bool,
    timeout: Duration,
}

impl TheSkyX {
    /// A client for the program at `config.host:config.port`; with
    /// `config.use_selected_object` it reads the selected object, otherwise the chart centre.
    #[must_use]
    pub fn new(config: &Config) -> Self {
        Self {
            host: config.host.clone(),
            port: config.port,
            use_selected_object: config.use_selected_object,
            timeout: config.timeout,
        }
    }

    /// Run a script and return the value part of a successful answer.
    async fn run(&self, lines: &[&str]) -> Result<String> {
        let answer = tcp::query(&self.host, self.port, &script(lines), self.timeout).await?;
        let mut parts = answer.split('|');
        let value = parts.next().unwrap_or_default();
        match parts.next() {
            Some(status) if status.trim() == OK => Ok(value.trim().to_owned()),
            Some(status) => Err(Error::bad(format!("TheSkyX reported `{}`", status.trim()))),
            None => Err(Error::bad(format!("`{}` lacks a status", answer.trim()))),
        }
    }
}

impl Planetarium for TheSkyX {
    fn name(&self) -> &'static str {
        "TheSkyX"
    }

    fn can_get_rotation(&self) -> bool {
        true
    }

    /// J2000 right ascension (hours), declination (degrees) and the object name. Right
    /// ascension and declination of exactly 0 with no name mean nothing is selected.
    async fn target(&self) -> Result<Target> {
        let value = if self.use_selected_object {
            self.run(TARGET_SCRIPT).await?
        } else {
            self.run(CENTRE_SCRIPT).await?
        };
        let fields: Vec<&str> = value.splitn(3, ',').collect();
        let [ra, dec, ..] = fields.as_slice() else {
            return Err(Error::bad(format!("`{value}` lacks the declination")));
        };
        let name = fields.get(2).copied().unwrap_or_default().trim();
        if self.use_selected_object && *ra == "0" && *dec == "0" && name.is_empty() {
            return Err(Error::NoSelection);
        }
        j2000(
            Some(name.to_owned()),
            parse_number(ra)? * 15.0,
            parse_number(dec)?,
        )
    }

    /// Latitude, longitude and elevation of the chart; `TheSkyX` counts longitude positive to the
    /// west, so the sign flips.
    async fn site(&self) -> Result<Site> {
        let value = self.run(SITE_SCRIPT).await?;
        let fields: Vec<&str> = value.split(',').collect();
        let [latitude, longitude, elevation, ..] = fields.as_slice() else {
            return Err(Error::bad(format!("`{value}` is not a site")));
        };
        checked_site(
            parse_number(latitude)?,
            -parse_number(longitude)?,
            parse_number(elevation)?,
        )
    }

    /// The angle of the first visible field-of-view indicator that is tied to the chart centre.
    /// Needs `use_selected_object` off, like NINA.
    async fn rotation(&self) -> Result<Option<f64>> {
        if self.use_selected_object {
            return Ok(None);
        }
        match self.run(ROTATION_SCRIPT).await {
            Ok(value) => Ok(value
                .parse::<f64>()
                .ok()
                .filter(|angle| angle.is_finite())
                .map(|angle| angle.rem_euclid(360.0))),
            Err(error @ (Error::Unreachable { .. } | Error::Timeout { .. })) => Err(error),
            Err(_) => Ok(None),
        }
    }
}
