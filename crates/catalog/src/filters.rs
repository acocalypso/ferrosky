// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2026 Christian Wöhrle
// Ported-From: celestia-atlas@679cb16d0e1d177ccf830db543d1245047f0674e src/core/catalog-filters.js

//! Deep-sky type, catalogue-group and magnitude filters over normalized Atlas records.

use std::collections::HashSet;
use std::fmt;

use serde_json::Value;

use crate::jsval::{finite, first, js_string, truthy};

/// A malformed filter argument.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FilterError(String);

impl fmt::Display for FilterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for FilterError {}

fn limiting_magnitude(value: f64, name: &str) -> Result<f64, FilterError> {
    if value.is_finite() && (-2.0..=30.0).contains(&value) {
        Ok(value)
    } else {
        Err(FilterError(format!("Invalid {name} magnitude limit")))
    }
}

/// `String(value ?? "").trim().toLowerCase()`.
fn facet(value: Option<&Value>) -> String {
    js_string(value).trim().to_lowercase()
}

fn allowlist(value: Option<&Value>, name: &str) -> Result<Option<HashSet<String>>, FilterError> {
    let Some(value) = value.filter(|value| !value.is_null()) else {
        return Ok(None);
    };
    let Some(list) = value.as_array() else {
        return Err(FilterError(format!("{name} must be an array or null")));
    };
    let mut result = HashSet::new();
    for entry in list {
        match entry.as_str() {
            Some(text) if !text.trim().is_empty() => {
                result.insert(facet(Some(entry)));
            }
            _ => {
                return Err(FilterError(format!(
                    "{name} entries must be non-empty strings"
                )));
            }
        }
    }
    Ok(Some(result))
}

/// The preferred type facet: `typeCode`, then `type`, then `objectType`.
#[must_use]
pub fn deep_sky_object_type_key(object: &Value) -> String {
    facet(first(object, &["typeCode", "type", "objectType"]))
}

/// Normalized source/group facets, including the legacy source fields.
#[must_use]
pub fn deep_sky_catalogue_group_keys(object: &Value) -> Vec<String> {
    let explicit = first(object, &["catalogueGroups", "catalogGroups"]);
    let values: Vec<&Value> = match explicit.and_then(Value::as_array) {
        Some(list) => list.iter().collect(),
        None => first(object, &["catalogSource", "catalogueSource"])
            .into_iter()
            .collect(),
    };
    let mut seen = HashSet::new();
    values
        .into_iter()
        .map(|value| facet(Some(value)))
        .filter(|key| !key.is_empty() && seen.insert(key.clone()))
        .collect()
}

/// True for galaxies, galaxy pairs/groups and galaxy clusters.
#[must_use]
pub fn is_galaxy_object(object: &Value) -> bool {
    let code = facet(object.get("typeCode"));
    if ["g", "gpair", "gtrpl", "ggroup", "gcluster"].contains(&code.as_str()) {
        return true;
    }
    facet(first(object, &["type", "objectType"])).contains("galaxy")
}

/// Classify a record into a renderer-level marker family. The type code is authoritative
/// when present; human labels keep older host-supplied records working.
#[must_use]
pub fn classify_deep_sky_object(object: &Value) -> &'static str {
    let code = facet(object.get("typeCode"));
    match code.as_str() {
        "cl+n" => return "nebula",
        "drkn" => return "dark-nebula",
        "rfn" => return "reflection-nebula",
        "emn" | "hii" => return "emission-nebula",
        _ => {}
    }
    if is_galaxy_object(object) {
        return "galaxy";
    }
    match code.as_str() {
        "gcl" => return "globular-cluster",
        "ocl" | "*ass" => return "open-cluster",
        _ => {}
    }
    let kind = facet(first(object, &["type", "objectType"]));
    if kind.contains("dark nebula") || kind.contains("dark cloud") {
        "dark-nebula"
    } else if kind.contains("reflection") {
        "reflection-nebula"
    } else if kind.contains("emission") || kind.contains("h ii") || kind.contains("hii") {
        "emission-nebula"
    } else if kind.contains("globular") {
        "globular-cluster"
    } else if kind.contains("open cluster") || kind.contains("association") {
        "open-cluster"
    } else if kind.contains("nebula") || kind.contains("nebulosity") || kind.contains("remnant") {
        "nebula"
    } else {
        "other"
    }
}

/// True when the supplied marker dimensions were derived or approximated.
#[must_use]
pub fn has_approximate_catalog_shape(object: &Value) -> bool {
    let shape = object.get("shape");
    let properties = object.get("properties");
    [
        shape.and_then(|shape| shape.get("approximate")),
        shape.and_then(|shape| shape.get("isApproximate")),
        shape.and_then(|shape| shape.get("derivedFromArea")),
        object.get("approximateShape"),
        properties.and_then(|props| props.get("shapeApproximate")),
        properties.and_then(|props| props.get("approximateShape")),
    ]
    .into_iter()
    .flatten()
    .find(|value| !value.is_null())
    .is_some_and(truthy)
}

/// The widest field of view (degrees) at which an object without a published magnitude
/// stays useful.
#[must_use]
pub fn deep_sky_unknown_magnitude_fov_limit(object: &Value) -> f64 {
    if deep_sky_catalogue_group_keys(object)
        .iter()
        .any(|key| key == "openngc")
    {
        return 18.0;
    }
    let shape = object.get("shape");
    let size = object.get("angularSizeArcMin");
    let extent = [
        shape.and_then(|shape| shape.get("majorArcmin")),
        shape.and_then(|shape| shape.get("minorArcmin")),
        shape.and_then(|shape| shape.get("diameterArcmin")),
        size.and_then(|size| size.get("major")),
        size.and_then(|size| size.get("minor")),
        object.get("major"),
        object.get("minor"),
    ]
    .into_iter()
    .filter_map(finite)
    .fold(0.0, f64::max);
    let approximate = has_approximate_catalog_shape(object);
    if approximate && extent >= 180.0 {
        70.0
    } else if approximate && extent >= 60.0 {
        45.0
    } else {
        25.0
    }
}

/// Apply type and catalogue-group allowlists. `None` or null means all; an empty list hides
/// every object in that facet.
pub fn passes_deep_sky_catalog_filter(
    object: &Value,
    object_types: Option<&Value>,
    catalogue_groups: Option<&Value>,
) -> Result<bool, FilterError> {
    let types = allowlist(object_types, "Deep-sky object types")?;
    let groups = allowlist(catalogue_groups, "Deep-sky catalogue groups")?;
    if types.is_some_and(|types| !types.contains(&deep_sky_object_type_key(object))) {
        return Ok(false);
    }
    if groups.is_some_and(|groups| {
        !deep_sky_catalogue_group_keys(object)
            .iter()
            .any(|group| groups.contains(group))
    }) {
        return Ok(false);
    }
    Ok(true)
}

/// Apply the user's limiting magnitude for the object's category. Objects without a
/// published magnitude stay eligible only when the category limit is the compatibility
/// value 30.
pub fn passes_deep_sky_magnitude_filter(
    object: &Value,
    galaxy_magnitude_limit: f64,
    deep_sky_magnitude_limit: f64,
) -> Result<bool, FilterError> {
    let galaxy = limiting_magnitude(galaxy_magnitude_limit, "galaxy")?;
    let deep_sky = limiting_magnitude(deep_sky_magnitude_limit, "deep-sky")?;
    let magnitude = finite(first(object, &["mag", "magnitude"]));
    let limit = if is_galaxy_object(object) {
        galaxy
    } else {
        deep_sky
    };
    Ok(magnitude.map_or((limit - 30.0).abs() < f64::EPSILON, |value| value <= limit))
}
