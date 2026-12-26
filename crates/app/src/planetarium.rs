// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Planetarium access (M14, T141): the selected target with its catalogue match, the site, and
//! the capability list.
//!
//! The daemon asks a planetarium program only when a client calls a route (or syncs the site
//! from it); nothing runs in the background and nothing is cached.

use crate::CoreHandle;
use ferrosky_catalog::{CatalogObject, Cone, Filters};
use ferrosky_planetarium::{Client, Config, Error, Kind, Planetarium, Target};
use ferrosky_profile::settings::PlanetariumKind;
use ferrosky_proto::{
    Coordinates, EpochDto, PlanetariumSiteDto, PlanetariumSource, PlanetariumTargetDto,
};

/// Radius of the catalogue match around the planetarium's position, in arcminutes.
pub const CATALOG_MATCH_ARCMIN: f64 = 1.0;
/// Most catalogue objects inspected inside the match radius.
const MATCH_CANDIDATES: usize = 64;

/// Why a planetarium request failed.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum PlanetariumFailure {
    /// The request named no program and the profile prefers none.
    #[error("no planetarium program is configured in the active profile")]
    NotConfigured,
    /// The program is not running or refuses the connection.
    #[error("cannot reach the planetarium at {address}: {detail}")]
    Unreachable {
        /// `host:port` that was tried.
        address: String,
        /// The operating system's words.
        detail: String,
    },
    /// The program did not answer in time.
    #[error("the planetarium at {address} did not answer within {seconds} s")]
    Timeout {
        /// `host:port` that was tried.
        address: String,
        /// The timeout in seconds.
        seconds: f64,
    },
    /// The program has nothing selected.
    #[error("nothing is selected in the planetarium")]
    NoSelection,
    /// The program sent something the protocol does not allow.
    #[error("the planetarium sent an unexpected answer: {0}")]
    BadAnswer(String),
    /// The catalogue could not be read.
    #[error("the catalogue could not be read: {0}")]
    Catalog(String),
}

impl PlanetariumFailure {
    /// The stable reason id (`planetarium-*`).
    #[must_use]
    pub fn reason(&self) -> &'static str {
        match self {
            Self::NotConfigured => "planetarium-not-configured",
            Self::Unreachable { .. } => "planetarium-unreachable",
            Self::Timeout { .. } => "planetarium-timeout",
            Self::NoSelection => "planetarium-no-selection",
            Self::BadAnswer(_) => "planetarium-bad-answer",
            Self::Catalog(_) => "planetarium-catalog-failed",
        }
    }

    /// The named values the localized reason text uses.
    #[must_use]
    pub fn reason_args(&self) -> Vec<(String, String)> {
        match self {
            Self::Unreachable { address, detail } => vec![
                ("address".to_owned(), address.clone()),
                ("detail".to_owned(), detail.clone()),
            ],
            Self::Timeout { address, seconds } => vec![
                ("address".to_owned(), address.clone()),
                ("seconds".to_owned(), seconds.to_string()),
            ],
            Self::BadAnswer(detail) | Self::Catalog(detail) => {
                vec![("detail".to_owned(), detail.clone())]
            }
            Self::NotConfigured | Self::NoSelection => Vec::new(),
        }
    }
}

impl From<Error> for PlanetariumFailure {
    fn from(error: Error) -> Self {
        match error {
            Error::Unreachable { address, detail } => Self::Unreachable { address, detail },
            Error::Timeout { address, seconds } => Self::Timeout { address, seconds },
            Error::NoSelection => Self::NoSelection,
            Error::BadAnswer(detail) => Self::BadAnswer(detail),
        }
    }
}

/// The program kinds this build can talk to, for `GET /system/capabilities`.
#[must_use]
pub fn source_kinds() -> Vec<String> {
    Kind::ALL
        .iter()
        .map(|kind| source_name(source_of_kind(*kind)).to_owned())
        .collect()
}

fn source_name(source: PlanetariumSource) -> &'static str {
    match source {
        PlanetariumSource::Stellarium => "stellarium",
        PlanetariumSource::CartesDuCiel => "cartesDuCiel",
        PlanetariumSource::TheSkyX => "theSkyX",
        PlanetariumSource::Hnsky => "hnsky",
        PlanetariumSource::C2a => "c2a",
    }
}

const fn kind_of_source(source: PlanetariumSource) -> Kind {
    match source {
        PlanetariumSource::Stellarium => Kind::Stellarium,
        PlanetariumSource::CartesDuCiel => Kind::CartesDuCiel,
        PlanetariumSource::TheSkyX => Kind::TheSkyX,
        PlanetariumSource::Hnsky => Kind::Hnsky,
        PlanetariumSource::C2a => Kind::C2a,
    }
}

const fn source_of_kind(kind: Kind) -> PlanetariumSource {
    match kind {
        Kind::Stellarium => PlanetariumSource::Stellarium,
        Kind::CartesDuCiel => PlanetariumSource::CartesDuCiel,
        Kind::TheSkyX => PlanetariumSource::TheSkyX,
        Kind::Hnsky => PlanetariumSource::Hnsky,
        Kind::C2a => PlanetariumSource::C2a,
    }
}

/// The profile's choice as an API source.
#[must_use]
pub const fn source_of_setting(kind: PlanetariumKind) -> PlanetariumSource {
    match kind {
        PlanetariumKind::Stellarium => PlanetariumSource::Stellarium,
        PlanetariumKind::CartesDuCiel => PlanetariumSource::CartesDuCiel,
        PlanetariumKind::TheSkyX => PlanetariumSource::TheSkyX,
        PlanetariumKind::Hnsky => PlanetariumSource::Hnsky,
        PlanetariumKind::C2a => PlanetariumSource::C2a,
    }
}

const fn setting_of_source(source: PlanetariumSource) -> PlanetariumKind {
    match source {
        PlanetariumSource::Stellarium => PlanetariumKind::Stellarium,
        PlanetariumSource::CartesDuCiel => PlanetariumKind::CartesDuCiel,
        PlanetariumSource::TheSkyX => PlanetariumKind::TheSkyX,
        PlanetariumSource::Hnsky => PlanetariumKind::Hnsky,
        PlanetariumSource::C2a => PlanetariumKind::C2a,
    }
}

/// Lower-case text without spaces, hyphens and underscores, so `M 42` equals `m42`.
fn squash(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn separation_arcmin(ra_a: f64, dec_a: f64, ra_b: f64, dec_b: f64) -> f64 {
    let (dec_a, dec_b) = (dec_a.to_radians(), dec_b.to_radians());
    let half = ((dec_b - dec_a) / 2.0).sin().powi(2)
        + dec_a.cos() * dec_b.cos() * ((ra_b - ra_a).to_radians() / 2.0).sin().powi(2);
    (2.0 * half.clamp(0.0, 1.0).sqrt().asin()).to_degrees() * 60.0
}

/// The catalogue object to report: one whose id, name or alias equals the planetarium's name,
/// else the nearest one; with its distance in arcminutes.
fn best_match(target: &Target, candidates: Vec<CatalogObject>) -> Option<(CatalogObject, f64)> {
    let named = target.name.as_deref().map(squash).filter(|n| !n.is_empty());
    let mut best: Option<(CatalogObject, f64, bool)> = None;
    for object in candidates {
        let (Some(ra), Some(dec)) = (object.ra_deg, object.dec_deg) else {
            continue;
        };
        let distance = separation_arcmin(target.ra_deg, target.dec_deg, ra, dec);
        if distance > CATALOG_MATCH_ARCMIN {
            continue;
        }
        let by_name = named.as_ref().is_some_and(|name| {
            squash(&object.id) == *name
                || squash(&object.name) == *name
                || object.aliases.iter().any(|alias| squash(alias) == *name)
        });
        let better = best.as_ref().is_none_or(|(_, best_distance, best_named)| {
            (by_name, -distance) > (*best_named, -*best_distance)
        });
        if better {
            best = Some((object, distance, by_name));
        }
    }
    best.map(|(object, distance, _)| (object, distance))
}

impl CoreHandle {
    /// The program to ask and how to reach it. `source` overrides the profile's preferred
    /// program.
    ///
    /// # Errors
    /// [`PlanetariumFailure::NotConfigured`] when neither names a program.
    pub fn planetarium_config(
        &self,
        source: Option<PlanetariumSource>,
    ) -> Result<(PlanetariumSource, Config), PlanetariumFailure> {
        let profile = self.profiles().active();
        let settings = &profile.settings.planetarium;
        let source = source
            .or_else(|| settings.preferred.map(source_of_setting))
            .ok_or(PlanetariumFailure::NotConfigured)?;
        let kind = kind_of_source(source);
        let endpoint = settings.endpoint(setting_of_source(source));
        Ok((
            source,
            Config {
                host: endpoint.host.clone(),
                port: endpoint.port,
                use_selected_object: settings.the_sky_x_use_selected_object,
                ..Config::local(kind)
            },
        ))
    }

    /// Ask a planetarium client built from `config`.
    fn planetarium_client(&self, config: &Config) -> Client {
        Client::new(config, self.clock().clone())
    }

    /// The selected target of a planetarium with its rotation and catalogue match.
    ///
    /// # Errors
    /// [`PlanetariumFailure`].
    pub async fn planetarium_target(
        &self,
        source: Option<PlanetariumSource>,
    ) -> Result<PlanetariumTargetDto, PlanetariumFailure> {
        let (source, config) = self.planetarium_config(source)?;
        let client = self.planetarium_client(&config);
        let target = client.target().await?;
        let rotation_deg = if client.can_get_rotation() {
            // A rotation that cannot be read does not fail the target.
            client.rotation().await.unwrap_or(None)
        } else {
            None
        };
        let matched = self.catalog_match(&target).await?;
        Ok(PlanetariumTargetDto {
            source,
            name: target.name,
            coordinates: Coordinates {
                ra_deg: target.ra_deg,
                dec_deg: target.dec_deg,
                epoch: EpochDto::J2000,
            },
            can_get_rotation: client.can_get_rotation(),
            rotation_deg,
            catalog_object_id: matched.as_ref().map(|(o, _)| o.id.clone()),
            catalog_object_name: matched.as_ref().map(|(o, _)| o.name.clone()),
            catalog_separation_arcmin: matched.map(|(_, d)| d),
        })
    }

    /// The observing site configured in a planetarium.
    ///
    /// # Errors
    /// [`PlanetariumFailure`].
    pub async fn planetarium_site(
        &self,
        source: Option<PlanetariumSource>,
    ) -> Result<PlanetariumSiteDto, PlanetariumFailure> {
        let (source, config) = self.planetarium_config(source)?;
        let site = self.planetarium_client(&config).site().await?;
        Ok(PlanetariumSiteDto {
            source,
            latitude_deg: site.latitude_deg,
            longitude_deg: site.longitude_deg,
            elevation_m: site.elevation_m,
        })
    }

    /// The catalogue object within [`CATALOG_MATCH_ARCMIN`] of the target. The scan runs on the
    /// blocking pool because the packs are read from disk.
    async fn catalog_match(
        &self,
        target: &Target,
    ) -> Result<Option<(CatalogObject, f64)>, PlanetariumFailure> {
        let core = self.clone();
        let wanted = target.clone();
        tokio::task::spawn_blocking(move || {
            let filters = Filters {
                cone: Some(Cone {
                    ra_deg: wanted.ra_deg,
                    dec_deg: wanted.dec_deg,
                    radius_deg: CATALOG_MATCH_ARCMIN / 60.0,
                }),
                ..Filters::default()
            };
            let candidates = core
                .catalog()
                .query(&filters, MATCH_CANDIDATES)
                .map_err(|error| PlanetariumFailure::Catalog(error.to_string()))?;
            Ok(best_match(&wanted, candidates))
        })
        .await
        .map_err(|error| PlanetariumFailure::Catalog(error.to_string()))?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn object(id: &str, name: &str, aliases: &[&str], ra: f64, dec: f64) -> CatalogObject {
        CatalogObject {
            id: id.into(),
            name: name.into(),
            aliases: aliases.iter().map(|a| (*a).to_owned()).collect(),
            object_type: "Nebula".into(),
            ra_deg: Some(ra),
            dec_deg: Some(dec),
            magnitude: None,
            size_arcmin: None,
            constellation: None,
            details: json!({}),
        }
    }

    fn target(name: Option<&str>) -> Target {
        Target {
            name: name.map(str::to_owned),
            ra_deg: 83.82,
            dec_deg: -5.39,
        }
    }

    #[test]
    fn the_named_object_beats_a_nearer_one_and_far_objects_are_dropped() {
        let near_star = object("HIP 1", "Star", &[], 83.8201, -5.39);
        let m42 = object("M42", "Orion Nebula", &["NGC 1976"], 83.8221, -5.3911);
        let far = object("M43", "De Mairan", &[], 83.88, -5.27);
        let (found, distance) = best_match(
            &target(Some("m 42")),
            vec![near_star.clone(), m42.clone(), far.clone()],
        )
        .unwrap();
        assert_eq!(found.id, "M42");
        assert!(distance < 1.0);
        let (nearest, _) = best_match(&target(None), vec![m42, near_star, far]).unwrap();
        assert_eq!(nearest.id, "HIP 1");
        assert!(best_match(&target(None), Vec::new()).is_none());
    }

    #[test]
    fn reasons_are_stable() {
        assert_eq!(
            PlanetariumFailure::NotConfigured.reason(),
            "planetarium-not-configured"
        );
        assert_eq!(
            PlanetariumFailure::NoSelection.reason(),
            "planetarium-no-selection"
        );
        let timeout = PlanetariumFailure::from(Error::Timeout {
            address: "x:1".into(),
            seconds: 5.0,
        });
        assert_eq!(timeout.reason(), "planetarium-timeout");
        assert_eq!(timeout.reason_args()[0].0, "address");
        assert_eq!(
            source_kinds(),
            ["stellarium", "cartesDuCiel", "theSkyX", "hnsky", "c2a"]
        );
    }
}
