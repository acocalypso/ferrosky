// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Ephemeris queries and results.

use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use crate::{Coordinates, Timestamp};

/// Time selection for the solar-system ephemeris.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EphemerisQuery {
    /// Observation time. Defaults to the daemon clock.
    pub at: Option<Timestamp>,
}

/// Select comets from the bundled Minor Planet Center table.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct CometQuery {
    /// Observation time. Defaults to the daemon clock.
    pub at: Option<Timestamp>,
    /// Optional case-insensitive substring of the name, id or packed designation.
    pub q: Option<String>,
    /// Only comets at least this bright (visual magnitude at or below the value).
    pub max_magnitude: Option<f64>,
    /// Maximum objects. Defaults to the whole table (1214 comets).
    pub limit: Option<usize>,
}

/// Physical classification of a solar-system body.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "kebab-case")]
pub enum SolarSystemBodyKind {
    /// A star.
    Star,
    /// A natural satellite.
    NaturalSatellite,
    /// A planet.
    Planet,
    /// A dwarf planet.
    DwarfPlanet,
}

/// Apparent coordinates and photometry of a solar-system body.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SolarSystemBodyDto {
    /// Stable searchable object identifier.
    pub id: String,
    /// Conventional English name.
    pub name: String,
    /// Physical classification.
    pub kind: SolarSystemBodyKind,
    /// Parent body name for a natural satellite.
    pub parent_body: Option<String>,
    /// Apparent topocentric J2000 coordinates.
    pub coordinates: Coordinates,
    /// Observer-to-body distance in astronomical units.
    pub distance_au: f64,
    /// Visual magnitude.
    pub magnitude: Option<f64>,
    /// Sunlit fraction in [0, 1], when available.
    pub phase_fraction: Option<f64>,
}

/// Solar-system bodies for one observation time.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct SolarSystemBodiesDto {
    /// Observation time.
    pub at: Timestamp,
    /// Supported bodies and Galilean moons.
    pub bodies: Vec<SolarSystemBodyDto>,
}

/// Perihelion elements and optional photometry for one caller-supplied comet.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CometElementsDto {
    /// Identifier echoed in the response.
    pub id: String,
    /// Perihelion in days since J2000 TT.
    pub perihelion_tt: f64,
    /// Positive perihelion distance in astronomical units.
    pub q_au: f64,
    /// Nonnegative orbital eccentricity.
    pub eccentricity: f64,
    /// Argument of perihelion, degrees.
    pub argument_perihelion_deg: f64,
    /// Longitude of ascending node, degrees.
    pub ascending_node_deg: f64,
    /// Orbital inclination, degrees.
    pub inclination_deg: f64,
    /// Absolute visual magnitude.
    pub absolute_magnitude: Option<f64>,
    /// Photometric slope used with absolute magnitude.
    pub slope: Option<f64>,
}

/// Evaluate caller-supplied comet elements at the active observing site.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CometEphemerisRequest {
    /// Observation time. Defaults to the daemon clock.
    pub at: Option<Timestamp>,
    /// Orbit elements in output order.
    pub orbits: Vec<CometElementsDto>,
}

/// Apparent coordinates and photometry of a comet.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CometPositionDto {
    /// Identifier supplied with the orbital elements.
    pub id: String,
    /// Display name when returned from a catalogue pack.
    pub name: Option<String>,
    /// Apparent topocentric J2000 coordinates.
    pub coordinates: Coordinates,
    /// Observer-to-comet distance in astronomical units.
    pub distance_au: f64,
    /// Sun-to-comet distance in astronomical units.
    pub heliocentric_distance_au: f64,
    /// Visual magnitude, when photometric parameters were supplied.
    pub magnitude: Option<f64>,
}

/// Calculated comet positions for one observation time.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct CometPositionsDto {
    /// Observation time.
    pub at: Timestamp,
    /// Comets in the request's order.
    pub comets: Vec<CometPositionDto>,
}
