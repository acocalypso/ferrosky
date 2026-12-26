// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Planetarium clients (M14, API.md section 19).

use crate::Coordinates;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// A planetarium program Ferrosky can read the selected target and the site from.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
pub enum PlanetariumSource {
    /// Stellarium with the remote control plug-in (HTTP).
    Stellarium,
    /// Cartes du Ciel (TCP).
    CartesDuCiel,
    /// `TheSkyX` (TCP).
    TheSkyX,
    /// HNSKY (TCP).
    Hnsky,
    /// C2A (TCP).
    C2a,
}

/// Answer of `GET /planetarium/target`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PlanetariumTargetDto {
    /// The program that answered.
    pub source: PlanetariumSource,
    /// Object name as the program shows it; absent for a chart centre.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// J2000 position of the selected object or the chart centre.
    pub coordinates: Coordinates,
    /// Whether the program can report a field-of-view rotation at all.
    pub can_get_rotation: bool,
    /// Rotation of the program's field-of-view frame in degrees (`0..360`); absent when the
    /// program shows no frame or cannot tell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rotation_deg: Option<f64>,
    /// Identifier of the catalogue object within 1 arcminute (the one the program's name
    /// matches, else the nearest); absent when the catalogue holds none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_object_id: Option<String>,
    /// Display name of that catalogue object.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_object_name: Option<String>,
    /// Distance to that catalogue object in arcminutes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_separation_arcmin: Option<f64>,
}

/// Answer of `GET /planetarium/site`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PlanetariumSiteDto {
    /// The program that answered.
    pub source: PlanetariumSource,
    /// Latitude in degrees, north positive.
    pub latitude_deg: f64,
    /// Longitude in degrees, east positive.
    pub longitude_deg: f64,
    /// Elevation in metres (0 where the program has none).
    pub elevation_m: f64,
}

/// Query of `GET /planetarium/target` and `GET /planetarium/site`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct PlanetariumQuery {
    /// Program to ask; the profile's `planetarium.preferred` when absent.
    pub source: Option<PlanetariumSource>,
}
