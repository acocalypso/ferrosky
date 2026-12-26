// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2026 Christian Wöhrle
// Ported-From: celestia-atlas@679cb16d0e1d177ccf830db543d1245047f0674e src/core/catalog-layers.js

//! Attach a separately licensed supplement to a base catalogue without merging by position.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt;

use serde_json::{Map, Value, json};
use unicode_normalization::UnicodeNormalization;

use crate::identifiers::normalize_catalog_value;
use crate::jsval::{finite, first, items, js_string, truthy};

/// A catalogue layer that is not an array of objects.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LayerError(String);

impl fmt::Display for LayerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for LayerError {}

/// The merged objects and the combined layer metadata.
#[derive(Clone, Debug, PartialEq)]
pub struct CombinedLayers {
    /// Base rows (possibly enriched) followed by the unattached supplement rows.
    pub objects: Vec<Value>,
    /// Combined metadata, including version labels and position-conflict counts.
    pub meta: Value,
}

/// Canonical `ngc:N`, `ic:N` or `m:N` merge key of a designation, or `None`.
fn canonical_ngc_ic_identity(value: Option<&Value>) -> Option<String> {
    let text: String = js_string(value).nfkc().collect();
    let text = text.trim();
    let split = text.find(|c: char| !c.is_ascii_alphabetic())?;
    let (prefix, rest) = text.split_at(split);
    let prefix = prefix.to_ascii_lowercase();
    if !["ngc", "ic", "m"].contains(&prefix.as_str()) {
        return None;
    }
    let rest = rest.trim_start();
    let rest = rest.strip_prefix(':').unwrap_or(rest).trim_start();
    let digits_end = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    let (digits, tail) = rest.split_at(digits_end);
    if digits.is_empty() {
        return None;
    }
    let mut tail = tail.trim_start().chars();
    let suffix = tail.next();
    if tail.next().is_some() || suffix.is_some_and(|c| !c.is_ascii_alphabetic()) {
        return None;
    }
    let number: u64 = digits.trim_start_matches('0').parse().unwrap_or(0);
    if !(1..=(1_u64 << 53)).contains(&number) {
        return None;
    }
    let suffix = suffix.map(|c| c.to_ascii_lowercase());
    Some(format!(
        "{prefix}:{number}{}",
        suffix.map_or_else(String::new, |c| c.to_string())
    ))
}

fn identity_values(item: &Value) -> Vec<Option<&Value>> {
    let mut values = vec![
        item.get("id"),
        item.get("catalogId"),
        item.get("name"),
        item.get("primaryName"),
    ];
    values.extend(items(item.get("aliases")).iter().map(Some));
    values
}

fn without_merge_keys(item: &Value) -> Value {
    let mut copy = item.clone();
    if let Some(map) = copy.as_object_mut() {
        map.remove("mergeKeys");
    }
    copy
}

fn equatorial_position(item: &Value) -> Option<(f64, f64)> {
    let ra = finite(first(item, &["raDeg"]).or_else(|| item.get("coordinates")?.get("raDeg")))?;
    let dec = finite(first(item, &["decDeg"]).or_else(|| item.get("coordinates")?.get("decDeg")))?;
    (-90.0..=90.0).contains(&dec).then_some((ra, dec))
}

fn great_circle_separation_arcmin(left: (f64, f64), right: (f64, f64)) -> f64 {
    let (left_ra, left_dec) = (left.0.to_radians(), left.1.to_radians());
    let (right_ra, right_dec) = (right.0.to_radians(), right.1.to_radians());
    let haversine = ((right_dec - left_dec) / 2.0).sin().powi(2)
        + left_dec.cos() * right_dec.cos() * ((right_ra - left_ra) / 2.0).sin().powi(2);
    (2.0 * haversine.max(0.0).sqrt().min(1.0).asin()).to_degrees() * 60.0
}

fn major_axis_arcmin(item: &Value) -> f64 {
    let value = finite(
        item.get("shape")
            .and_then(|shape| shape.get("majorArcmin"))
            .filter(|value| !value.is_null())
            .or_else(|| item.get("major")),
    );
    value.filter(|value| *value > 0.0).unwrap_or(0.0)
}

fn positions_permit_attachment(base: &Value, supplement: &Value) -> bool {
    let (Some(base_position), Some(supplement_position)) =
        (equatorial_position(base), equatorial_position(supplement))
    else {
        // Missing geometry cannot create or reject an identity relationship.
        return true;
    };
    let separation = great_circle_separation_arcmin(base_position, supplement_position);
    let allowance = 1.1 * (major_axis_arcmin(base) / 2.0 + major_axis_arcmin(supplement) / 2.0);
    separation <= allowance.max(30.0)
}

/// Keep the first value of each key, skipping null, missing and empty values.
fn unique_values<'a>(
    values: impl IntoIterator<Item = Option<&'a Value>>,
    key_for: impl Fn(&Value) -> String,
) -> Vec<Value> {
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    for value in values.into_iter().flatten() {
        if value.is_null() || value.as_str() == Some("") {
            continue;
        }
        let key = key_for(value);
        if key.is_empty() || !seen.insert(key) {
            continue;
        }
        result.push(value.clone());
    }
    result
}

fn lower_key(value: &Value) -> String {
    js_string(Some(value)).to_lowercase()
}

fn alias_key(value: &Value) -> String {
    normalize_catalog_value(Some(value))
}

fn source_key(source: &Value) -> String {
    match source {
        Value::Object(map) => {
            let ordered: BTreeMap<&String, &Value> = map.iter().collect();
            serde_json::to_string(&ordered.into_iter().collect::<Vec<_>>()).unwrap_or_default()
        }
        other => js_string(Some(other)),
    }
}

fn source_list(item: &Value) -> Vec<Value> {
    match item.get("sources") {
        Some(Value::Array(list)) => return list.clone(),
        Some(other) if truthy(other) => return vec![other.clone()],
        _ => {}
    }
    match item.get("catalogSource") {
        Some(source) if truthy(source) => {
            vec![
                json!({"catalogue": source, "identifier": item.get("id").cloned().unwrap_or(Value::Null)}),
            ]
        }
        _ => Vec::new(),
    }
}

fn catalogue_groups(item: &Value, fallback: &[&str]) -> Vec<Value> {
    match first(item, &["catalogueGroups", "catalogGroups"]).and_then(Value::as_array) {
        Some(groups) if !groups.is_empty() => groups.clone(),
        _ => fallback.iter().map(|name| json!(name)).collect(),
    }
}

fn properties_of(item: &Value) -> Map<String, Value> {
    item.get("properties")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default()
}

fn merge_catalogue_objects(base: &Value, supplement: &Value) -> Value {
    let mut merged = base.as_object().cloned().unwrap_or_default();

    let aliases = unique_values(
        items(base.get("aliases"))
            .iter()
            .map(Some)
            .chain([supplement.get("id")])
            .chain(items(supplement.get("aliases")).iter().map(Some)),
        alias_key,
    );
    if !aliases.is_empty() {
        merged.insert("aliases".into(), Value::Array(aliases));
    }

    let base_groups = catalogue_groups(base, &["openngc"]);
    let supplement_groups = catalogue_groups(supplement, &[]);
    let groups = unique_values(
        base_groups.iter().chain(&supplement_groups).map(Some),
        lower_key,
    );
    if !groups.is_empty() {
        merged.insert("catalogueGroups".into(), Value::Array(groups));
    }

    let sources = unique_values(
        [base.get("catalogSource"), supplement.get("catalogSource")],
        lower_key,
    );
    if !sources.is_empty() {
        let joined: Vec<String> = sources.iter().map(|value| js_string(Some(value))).collect();
        merged.insert("catalogSource".into(), Value::String(joined.join(" + ")));
    }

    let all_sources = [source_list(base), source_list(supplement)].concat();
    let all_sources = unique_values(all_sources.iter().map(Some), source_key);
    if !all_sources.is_empty() {
        merged.insert("sources".into(), Value::Array(all_sources));
    }

    let base_has_shape = base.get("shape").is_some_and(truthy);
    if !base_has_shape
        && finite(base.get("major")).is_none()
        && let Some(shape) = supplement.get("shape").filter(|shape| truthy(shape))
    {
        merged.insert("shape".into(), shape.clone());
    }
    if base.get("mag").is_none_or(Value::is_null)
        && let Some(mag) = supplement.get("mag").filter(|mag| !mag.is_null())
    {
        merged.insert("mag".into(), mag.clone());
    }

    let supplement_properties = properties_of(supplement);
    let base_properties = properties_of(base);
    if !supplement_properties.is_empty() || !base_properties.is_empty() {
        let mut properties = supplement_properties;
        properties.extend(base_properties);
        merged.insert("properties".into(), Value::Object(properties));
    }
    Value::Object(merged)
}

fn metadata_groups(base_meta: &Value, supplement_meta: &Value) -> Vec<Value> {
    let base = base_meta
        .get("catalogueGroups")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_else(|| vec![json!("openngc")]);
    let supplement = items(supplement_meta.get("catalogueGroups")).to_vec();
    let mut groups = unique_values(base.iter().chain(&supplement).map(Some), lower_key);
    groups.sort_by_key(lower_key);
    groups
}

fn metadata_version_label(metadata: &Value) -> String {
    let explicit = js_string(metadata.get("versionLabel"));
    if !explicit.trim().is_empty() {
        return explicit.trim().to_owned();
    }
    let name = js_string(metadata.get("name"));
    let name = name.trim();
    if name.to_lowercase().contains("stellarium") {
        "Stellarium".to_owned()
    } else if name.is_empty() {
        "Supplement".to_owned()
    } else {
        name.to_owned()
    }
}

fn check_rows(label: &str, rows: &[Value]) -> Result<(), LayerError> {
    for (index, row) in rows.iter().enumerate() {
        if !row.is_object() {
            return Err(LayerError(format!(
                "{label} catalogue row {index} must be an object"
            )));
        }
    }
    Ok(())
}

fn text_or(value: Option<&Value>, fallback: &str) -> String {
    value
        .filter(|value| truthy(value))
        .map_or_else(|| fallback.to_owned(), |value| js_string(Some(value)))
}

/// Combine a base catalogue with a separately distributed supplement.
///
/// A supplement row is attached only when its explicit NGC/IC/Messier merge key and the
/// base catalogue form a reciprocal one-to-one match. Ambiguous and unmatched rows remain
/// independent objects. Sky position is never identity evidence; after an exact reciprocal
/// match it can only veto an attachment whose published centres and footprints grossly
/// conflict. Inputs are not mutated.
pub fn combine_catalog_layers(
    base_objects: &[Value],
    supplement_objects: &[Value],
    base_meta: &Value,
    supplement_meta: &Value,
) -> Result<CombinedLayers, LayerError> {
    check_rows("Base", base_objects)?;
    check_rows("Supplement", supplement_objects)?;

    let mut base_indices: BTreeMap<String, BTreeSet<usize>> = BTreeMap::new();
    for (index, object) in base_objects.iter().enumerate() {
        for value in identity_values(object) {
            if let Some(key) = canonical_ngc_ic_identity(value) {
                base_indices.entry(key).or_default().insert(index);
            }
        }
    }

    let candidate_sets: Vec<BTreeSet<usize>> = supplement_objects
        .iter()
        .map(|record| {
            let mut candidates = BTreeSet::new();
            for value in items(record.get("mergeKeys")) {
                if let Some(key) = canonical_ngc_ic_identity(Some(value)) {
                    candidates.extend(base_indices.get(&key).into_iter().flatten());
                }
            }
            candidates
        })
        .collect();

    let mut supplement_per_base: BTreeMap<usize, usize> = BTreeMap::new();
    for candidates in &candidate_sets {
        if let (1, Some(&base_index)) = (candidates.len(), candidates.first()) {
            *supplement_per_base.entry(base_index).or_default() += 1;
        }
    }

    let mut objects: Vec<Value> = base_objects.iter().map(without_merge_keys).collect();
    let mut position_conflicts = 0_u64;
    for (index, supplement) in supplement_objects.iter().enumerate() {
        let clean = without_merge_keys(supplement);
        let candidates = &candidate_sets[index];
        let base_index = if candidates.len() == 1 {
            candidates.first().copied()
        } else {
            None
        };
        let reciprocal = base_index.filter(|base| supplement_per_base.get(base) == Some(&1));
        let attach = reciprocal.filter(|&base| {
            let permitted = positions_permit_attachment(&objects[base], &clean);
            position_conflicts += u64::from(!permitted);
            permitted
        });
        match attach {
            Some(base) => objects[base] = merge_catalogue_objects(&objects[base], &clean),
            None => objects.push(clean),
        }
    }

    let base_version = text_or(base_meta.get("version"), "OpenNGC");
    let supplement_version = text_or(supplement_meta.get("version"), "unknown");
    let label = metadata_version_label(supplement_meta);
    let mut supplements = items(base_meta.get("supplements")).to_vec();
    supplements.push(supplement_meta.clone());
    let existing_conflicts = base_meta
        .get("supplementAttachmentPositionConflicts")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let mut meta = base_meta.as_object().cloned().unwrap_or_default();
    meta.insert("name".into(), json!("Celestia Atlas offline DSO catalogue"));
    meta.insert(
        "version".into(),
        json!(format!("{base_version} + {label} {supplement_version}")),
    );
    meta.insert("objectCount".into(), json!(objects.len()));
    meta.insert(
        "catalogueGroups".into(),
        Value::Array(metadata_groups(base_meta, supplement_meta)),
    );
    meta.insert("supplements".into(), Value::Array(supplements));
    meta.insert(
        "supplementAttachmentPositionConflicts".into(),
        json!(existing_conflicts + position_conflicts),
    );
    Ok(CombinedLayers {
        objects,
        meta: Value::Object(meta),
    })
}
