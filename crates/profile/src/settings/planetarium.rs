// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Planetarium programs (M14): where the daemon reaches Stellarium, Cartes du Ciel, `TheSkyX`,
//! HNSKY and C2A to read the selected target and the site. The defaults are NINA's.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::validate::{Violation, push};

/// A planetarium program.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum PlanetariumKind {
    /// Stellarium with the remote control plug-in.
    Stellarium,
    /// Cartes du Ciel.
    CartesDuCiel,
    /// `TheSkyX`.
    TheSkyX,
    /// HNSKY.
    Hnsky,
    /// C2A.
    C2a,
}

/// Where one planetarium program listens.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PlanetariumEndpoint {
    /// Host name or address.
    pub host: String,
    /// TCP port.
    #[schema(minimum = 1, maximum = 65535)]
    pub port: u16,
}

impl PlanetariumEndpoint {
    fn at(port: u16) -> Self {
        Self {
            host: "localhost".into(),
            port,
        }
    }

    fn validate(&self, p: &str, out: &mut Vec<Violation>) {
        if self.host.trim().is_empty()
            || self.host.len() > 253
            || self.host.chars().any(char::is_whitespace)
        {
            push(
                out,
                &format!("{p}/host"),
                "must be a host name or address".into(),
            );
        }
        if self.port == 0 {
            push(out, &format!("{p}/port"), "must be 1 to 65535".into());
        }
    }
}

/// Planetarium settings of a profile.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct PlanetariumSettings {
    /// The program `GET /planetarium/target` asks when the request names none; `null` means
    /// none is configured.
    pub preferred: Option<PlanetariumKind>,
    /// Stellarium (default port 8090).
    pub stellarium: PlanetariumEndpoint,
    /// Cartes du Ciel (default port 3292).
    pub cartes_du_ciel: PlanetariumEndpoint,
    /// `TheSkyX` (default port 3040).
    pub the_sky_x: PlanetariumEndpoint,
    /// `TheSkyX`: read the selected object instead of the chart centre.
    pub the_sky_x_use_selected_object: bool,
    /// HNSKY (default port 7700).
    pub hnsky: PlanetariumEndpoint,
    /// C2A (default port 5876).
    pub c2a: PlanetariumEndpoint,
}

impl Default for PlanetariumSettings {
    fn default() -> Self {
        Self {
            preferred: None,
            stellarium: PlanetariumEndpoint::at(8090),
            cartes_du_ciel: PlanetariumEndpoint::at(3292),
            the_sky_x: PlanetariumEndpoint::at(3040),
            the_sky_x_use_selected_object: false,
            hnsky: PlanetariumEndpoint::at(7700),
            c2a: PlanetariumEndpoint::at(5876),
        }
    }
}

impl PlanetariumSettings {
    /// The endpoint of `kind`.
    #[must_use]
    pub fn endpoint(&self, kind: PlanetariumKind) -> &PlanetariumEndpoint {
        match kind {
            PlanetariumKind::Stellarium => &self.stellarium,
            PlanetariumKind::CartesDuCiel => &self.cartes_du_ciel,
            PlanetariumKind::TheSkyX => &self.the_sky_x,
            PlanetariumKind::Hnsky => &self.hnsky,
            PlanetariumKind::C2a => &self.c2a,
        }
    }

    pub(crate) fn validate(&self, p: &str, out: &mut Vec<Violation>) {
        self.stellarium.validate(&format!("{p}/stellarium"), out);
        self.cartes_du_ciel
            .validate(&format!("{p}/cartesDuCiel"), out);
        self.the_sky_x.validate(&format!("{p}/theSkyX"), out);
        self.hnsky.validate(&format!("{p}/hnsky"), out);
        self.c2a.validate(&format!("{p}/c2a"), out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_nina_ports_and_older_documents_still_load() {
        let settings: PlanetariumSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(settings, PlanetariumSettings::default());
        assert_eq!(settings.preferred, None);
        let ports: Vec<u16> = [
            PlanetariumKind::Stellarium,
            PlanetariumKind::CartesDuCiel,
            PlanetariumKind::TheSkyX,
            PlanetariumKind::Hnsky,
            PlanetariumKind::C2a,
        ]
        .map(|kind| settings.endpoint(kind).port)
        .to_vec();
        assert_eq!(ports, [8090, 3292, 3040, 7700, 5876]);
        let mut out = Vec::new();
        settings.validate("/planetarium", &mut out);
        assert_eq!(out.len(), 0);
    }

    #[test]
    fn an_endpoint_is_given_whole_and_a_missing_section_keeps_its_defaults() {
        let settings: PlanetariumSettings = serde_json::from_str(
            r#"{"stellarium":{"host":"pi.local","port":8091},"preferred":"stellarium"}"#,
        )
        .unwrap();
        assert_eq!(settings.stellarium.host, "pi.local");
        assert_eq!(settings.preferred, Some(PlanetariumKind::Stellarium));
        assert_eq!(settings.c2a.port, 5876);
        // The endpoint has no per-field defaults: the port of a program differs.
        assert!(
            serde_json::from_str::<PlanetariumSettings>(r#"{"stellarium":{"host":"x"}}"#).is_err()
        );
    }

    #[test]
    fn rejects_bad_hosts() {
        let mut settings = PlanetariumSettings::default();
        settings.c2a.host = " ".into();
        settings.hnsky.port = 0;
        let mut out = Vec::new();
        settings.validate("/planetarium", &mut out);
        let pointers: Vec<&str> = out.iter().map(|v| v.pointer.as_str()).collect();
        assert_eq!(
            pointers,
            ["/planetarium/hnsky/port", "/planetarium/c2a/host"]
        );
    }
}
