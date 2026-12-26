// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016–2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: https://github.com/isbeorn/nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/Equipment/MyPlanetarium/Stellarium.cs

//! Stellarium over its remote control plug-in (HTTP, default port 8090).
//!
//! Routes: `/api/main/status` (site), `/api/main/view` (centre of the view),
//! `/api/objects/info?format=json` (selected object) and `/api/stelproperty/list?format=json`
//! (Oculars state). With the Oculars CCD frame active the target is the centre of the view
//! (named after the selection if there is one); otherwise it is the selected object, and
//! without a selection (HTTP 404) the centre of the view.

use crate::error::{Error, Result};
use crate::{Config, Planetarium, Site, Target, j2000, site as checked_site};
use serde_json::Value;
use std::time::Duration;

/// A Stellarium client.
#[derive(Debug)]
pub struct Stellarium {
    base: String,
    address: String,
    http: reqwest::Client,
    timeout: Duration,
}

/// Whether the Oculars plug-in has its CCD frame enabled.
#[must_use]
pub fn parse_enable_ccd(properties: &Value) -> bool {
    match &properties["Oculars.enableCCD"]["value"] {
        Value::Bool(enabled) => *enabled,
        Value::String(text) => text.eq_ignore_ascii_case("true"),
        _ => false,
    }
}

/// The rotation of the Oculars CCD frame as a counter-clockwise angle: Stellarium's own angle
/// is clockwise, so it is reversed. `0` when the value is missing or unreadable.
#[must_use]
pub fn parse_rotation_angle(properties: &Value) -> f64 {
    let angle = match &properties["Oculars.selectedCCDRotationAngle"]["value"] {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.trim().parse::<f64>().ok(),
        _ => None,
    };
    angle
        .filter(|a| a.is_finite())
        .map_or(0.0, |a| (360.0 - a).rem_euclid(360.0))
}

/// The name of a selected object: the localised name, the name, the first designation, the type.
fn object_name(info: &Value) -> String {
    let text = |key: &str| info[key].as_str().filter(|s| !s.is_empty());
    text("localized-name")
        .or_else(|| text("name"))
        .or_else(|| text("designations").and_then(|d| d.split(" - ").next()))
        .or_else(|| text("type"))
        .unwrap_or_default()
        .to_owned()
}

impl Stellarium {
    /// A client for the plug-in at `config.host:config.port`.
    #[must_use]
    pub fn new(config: &Config) -> Self {
        let host = if config.host.contains(':') && !config.host.starts_with('[') {
            format!("[{}]", config.host)
        } else {
            config.host.clone()
        };
        let address = format!("{host}:{}", config.port);
        let http = reqwest::Client::builder()
            .timeout(config.timeout)
            .build()
            .unwrap_or_default();
        Self {
            base: format!("http://{address}"),
            address,
            http,
            timeout: config.timeout,
        }
    }

    /// GET a route; the status and the text of the answer.
    async fn get(&self, route: &str) -> Result<(u16, String)> {
        let response = self
            .http
            .get(format!("{}{route}", self.base))
            .send()
            .await
            .map_err(|e| self.transport(&e))?;
        let status = response.status().as_u16();
        let text = response.text().await.map_err(|e| self.transport(&e))?;
        Ok((status, text))
    }

    fn transport(&self, error: &reqwest::Error) -> Error {
        if error.is_timeout() {
            Error::Timeout {
                address: self.address.clone(),
                seconds: self.timeout.as_secs_f64(),
            }
        } else {
            Error::Unreachable {
                address: self.address.clone(),
                detail: error.to_string(),
            }
        }
    }

    async fn json(&self, route: &str) -> Result<Value> {
        let (status, text) = self.get(route).await?;
        if !(200..300).contains(&status) {
            return Err(Error::bad(format!("{route} answered HTTP {status}")));
        }
        if text.trim().is_empty() {
            return Err(Error::bad(format!("{route} answered nothing")));
        }
        serde_json::from_str(&text).map_err(|_| Error::bad(format!("{route} did not answer JSON")))
    }

    async fn ocular_enabled(&self) -> Result<bool> {
        match self.json("/api/stelproperty/list?format=json").await {
            Ok(properties) => Ok(parse_enable_ccd(&properties)),
            Err(Error::BadAnswer(_)) => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// The selected object, or `None` when nothing is selected (HTTP 404 or an `empty` answer).
    async fn selected(&self) -> Result<Option<Target>> {
        let (status, text) = self.get("/api/objects/info?format=json").await?;
        if status == 404 || text.trim().eq_ignore_ascii_case("empty") {
            return Ok(None);
        }
        if !(200..300).contains(&status) {
            return Err(Error::bad(format!("object info answered HTTP {status}")));
        }
        let info: Value = serde_json::from_str(&text)
            .map_err(|_| Error::bad("object info did not answer JSON"))?;
        if info["found"] == Value::Bool(false) {
            return Ok(None);
        }
        let (Some(ra), Some(dec)) = (info["raJ2000"].as_f64(), info["decJ2000"].as_f64()) else {
            return Err(Error::bad("object info lacks raJ2000 and decJ2000"));
        };
        j2000(Some(object_name(&info)), ra.rem_euclid(360.0), dec).map(Some)
    }

    /// The centre of the view. Stellarium >= 0.20 sends the vectors as strings with brackets.
    async fn centre(&self, with_name: bool) -> Result<Target> {
        let (status, text) = self.get("/api/main/view").await?;
        if !(200..300).contains(&status) {
            return Err(Error::bad(format!("view answered HTTP {status}")));
        }
        let text = text.replace("\"[", "[").replace("]\"", "]");
        let view: Value =
            serde_json::from_str(&text).map_err(|_| Error::bad("view did not answer JSON"))?;
        let vector: Vec<f64> = view["j2000"].as_array().map_or_else(Vec::new, |items| {
            items.iter().filter_map(Value::as_f64).collect()
        });
        let [x, y, z] = vector.as_slice() else {
            return Err(Error::bad("view lacks the j2000 vector"));
        };
        let norm = (x * x + y * y + z * z).sqrt();
        if !norm.is_finite() || norm < 1e-9 {
            return Err(Error::bad("the j2000 vector is empty"));
        }
        // Stellarium >= 0.20 may report a negative y, which makes the right ascension negative.
        let ra = y.atan2(*x).to_degrees().rem_euclid(360.0);
        let dec = (z / norm).clamp(-1.0, 1.0).asin().to_degrees();
        let name = if with_name {
            self.selected().await?.and_then(|t| t.name)
        } else {
            None
        };
        j2000(name, ra, dec)
    }
}

impl Planetarium for Stellarium {
    fn name(&self) -> &'static str {
        "Stellarium"
    }

    fn can_get_rotation(&self) -> bool {
        true
    }

    async fn target(&self) -> Result<Target> {
        if self.ocular_enabled().await? {
            return self.centre(true).await;
        }
        match self.selected().await? {
            Some(target) => Ok(target),
            None => self.centre(false).await,
        }
    }

    async fn site(&self) -> Result<Site> {
        let status = self.json("/api/main/status").await?;
        let location = &status["location"];
        let (Some(latitude), Some(longitude)) = (
            location["latitude"].as_f64(),
            location["longitude"].as_f64(),
        ) else {
            return Err(Error::bad("status lacks the location"));
        };
        checked_site(
            latitude,
            longitude,
            location["altitude"].as_f64().unwrap_or(0.0),
        )
    }

    async fn rotation(&self) -> Result<Option<f64>> {
        match self.json("/api/stelproperty/list?format=json").await {
            Ok(properties) if parse_enable_ccd(&properties) => {
                Ok(Some(parse_rotation_angle(&properties)))
            }
            Ok(_) | Err(Error::BadAnswer(_)) => Ok(None),
            Err(error) => Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    //! Ported from NINA `StellariumTest.cs`.
    use super::*;
    use serde_json::json;

    #[test]
    fn ocular_state_and_rotation_are_read_from_the_property_list() {
        let properties = json!({
            "Oculars.enableCCD": {"canNotify": true, "typeString": "bool", "value": true},
            "Oculars.selectedCCDRotationAngle": {"typeString": "double", "value": -246},
        });
        assert!(parse_enable_ccd(&properties));
        assert!((parse_rotation_angle(&properties) - 246.0).abs() < 1e-9);
    }

    #[test]
    fn missing_or_odd_values_fall_back() {
        assert!(!parse_enable_ccd(&json!({})));
        assert!(parse_enable_ccd(
            &json!({"Oculars.enableCCD": {"value": "True"}})
        ));
        assert!(parse_rotation_angle(&json!({})).abs() < 1e-12);
        let clockwise = json!({"Oculars.selectedCCDRotationAngle": {"value": "30"}});
        assert!((parse_rotation_angle(&clockwise) - 330.0).abs() < 1e-9);
    }

    #[test]
    fn object_names_prefer_the_localised_name() {
        assert_eq!(
            object_name(&json!({"localized-name": "Iris Nebula", "name": "NGC 7023"})),
            "Iris Nebula"
        );
        assert_eq!(object_name(&json!({"name": "NGC 7023"})), "NGC 7023");
        assert_eq!(
            object_name(&json!({"designations": "NGC 7023 - LBN 487", "type": "x"})),
            "NGC 7023"
        );
        assert_eq!(object_name(&json!({"type": "galaxy"})), "galaxy");
        assert_eq!(object_name(&json!({})), "");
    }
}
