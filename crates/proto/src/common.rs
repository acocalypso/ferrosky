// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Shared primitives: coordinates, pagination, timestamps, scopes.

use serde::{Deserialize, Serialize};
use utoipa::openapi::{KnownFormat, ObjectBuilder, RefOr, Schema, SchemaFormat, Type};
use utoipa::{PartialSchema, ToSchema};

/// Equatorial epoch.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub enum EpochDto {
    /// J2000 mean equator.
    #[default]
    J2000,
    /// Equator of date.
    Jnow,
}

/// Equatorial coordinates (degrees).
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Coordinates {
    /// Right ascension, degrees in [0, 360).
    pub ra_deg: f64,
    /// Declination, degrees.
    pub dec_deg: f64,
    /// Epoch (defaults to `j2000` in requests).
    #[serde(default)]
    pub epoch: EpochDto,
}

/// Horizontal coordinates (degrees).
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AltAzDto {
    /// Altitude, degrees.
    pub alt_deg: f64,
    /// Azimuth, degrees.
    pub az_deg: f64,
}

/// A page of a list endpoint.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Page<T> {
    /// Items of this page.
    pub items: Vec<T>,
    /// Opaque cursor of the next page, `null` at the end.
    pub next_cursor: Option<String>,
}

impl<T> Page<T> {
    /// A single, final page.
    #[must_use]
    pub fn all(items: Vec<T>) -> Self {
        Self {
            items,
            next_cursor: None,
        }
    }
}

/// Common list query parameters.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct PageQuery {
    /// Page size (default 50, max 500).
    pub limit: Option<u32>,
    /// Cursor from a previous page.
    pub cursor: Option<String>,
}

impl PageQuery {
    /// Effective limit: default 50, clamped to 1..=500.
    #[must_use]
    pub fn effective_limit(&self) -> u32 {
        self.limit.unwrap_or(50).clamp(1, 500)
    }
}

/// RFC 3339 UTC timestamp with millisecond precision (`2026-11-19T20:31:07.412Z`).
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Timestamp(pub jiff::Timestamp);

impl Timestamp {
    /// Current time.
    #[must_use]
    pub fn now() -> Self {
        Self(jiff::Timestamp::now())
    }
    /// Wire representation.
    #[must_use]
    pub fn to_rfc3339(&self) -> String {
        self.0.strftime("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
    }
}

impl From<jiff::Timestamp> for Timestamp {
    fn from(t: jiff::Timestamp) -> Self {
        Self(t)
    }
}

impl Serialize for Timestamp {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_rfc3339())
    }
}

impl<'de> Deserialize<'de> for Timestamp {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        s.parse::<jiff::Timestamp>()
            .map(Self)
            .map_err(serde::de::Error::custom)
    }
}

impl PartialSchema for Timestamp {
    fn schema() -> RefOr<Schema> {
        ObjectBuilder::new()
            .schema_type(Type::String)
            .format(Some(SchemaFormat::KnownFormat(KnownFormat::DateTime)))
            .description(Some("RFC 3339 UTC, millisecond precision"))
            .examples(["2026-11-19T20:31:07.412Z"])
            .into()
    }
}
impl ToSchema for Timestamp {}

/// Arbitrary JSON value (device-specific or schema-less payloads).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(transparent)]
pub struct AnyJson(pub serde_json::Value);

impl PartialSchema for AnyJson {
    fn schema() -> RefOr<Schema> {
        ObjectBuilder::new()
            .description(Some("Arbitrary JSON value"))
            .into()
    }
}
impl ToSchema for AnyJson {}

/// Token / route scope. Ordered: `Admin` includes `Control` includes `Read`.
#[derive(
    Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash,
)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    /// All GET, WS events, previews and files.
    Read,
    /// Device actions, captures, jobs, prompts.
    Control,
    /// Settings writes, profiles, tokens, shutdown.
    Admin,
}

impl Scope {
    /// Wire name.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Control => "control",
            Self::Admin => "admin",
        }
    }
    /// Parse the wire name.
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "read" => Some(Self::Read),
            "control" => Some(Self::Control),
            "admin" => Some(Self::Admin),
            _ => None,
        }
    }
    /// True when this scope grants `required`.
    #[must_use]
    pub fn grants(self, required: Scope) -> bool {
        self >= required
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamp_ms_precision() {
        let t: Timestamp = serde_json::from_str("\"2026-11-19T20:31:07.412345Z\"").unwrap();
        let s = serde_json::to_string(&t).unwrap();
        assert_eq!(s, "\"2026-11-19T20:31:07.412Z\"");
    }

    #[test]
    fn scope_order() {
        assert!(Scope::Admin.grants(Scope::Control));
        assert!(Scope::Control.grants(Scope::Read));
        assert!(!Scope::Read.grants(Scope::Control));
        assert_eq!(serde_json::to_string(&Scope::Admin).unwrap(), "\"admin\"");
    }

    #[test]
    fn epoch_and_coords() {
        let c: Coordinates = serde_json::from_str(r#"{"raDeg":1.0,"decDeg":2.0}"#).unwrap();
        assert_eq!(c.epoch, EpochDto::J2000);
        assert_eq!(
            serde_json::to_value(EpochDto::Jnow).unwrap(),
            serde_json::json!("jnow")
        );
    }

    #[test]
    fn page_limit() {
        assert_eq!(PageQuery::default().effective_limit(), 50);
        assert_eq!(
            PageQuery {
                limit: Some(9999),
                cursor: None
            }
            .effective_limit(),
            500
        );
    }
}
