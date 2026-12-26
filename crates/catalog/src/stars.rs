// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2026 Christian Wöhrle
// Ported-From: celestia-atlas@679cb16d0e1d177ccf830db543d1245047f0674e src/core/star-catalog-layers.js

//! Compose stellar catalogue layers and their cross-identifiers without relicensing inputs.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt;

use serde_json::{Map, Value, json};

use crate::identifiers::normalize_catalog_identifier;
use crate::jsval::{finite, first, js_string, truthy};

/// Catalogue membership bits reported by [`star_catalogue_mask`].
pub mod bits {
    /// Curated bright-star list.
    pub const CURATED: u32 = 1;
    /// HYG (also HIP identities).
    pub const HYG: u32 = 2;
    /// Henry Draper identities.
    pub const HD: u32 = 4;
    /// SAO identities.
    pub const SAO: u32 = 8;
    /// Wolf-Rayet identities.
    pub const WR: u32 = 16;
}

/// A malformed input layer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StarLayerError(String);

impl fmt::Display for StarLayerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for StarLayerError {}

/// Separately licensed stellar input layers; every record is a JSON star object.
#[derive(Clone, Debug, Default)]
pub struct StarCatalogInput {
    /// Curated bright stars.
    pub curated: Vec<Value>,
    /// HYG stars.
    pub hyg: Vec<Value>,
    /// Curated-name to HYG cross-identifiers.
    pub curated_cross_ids: Vec<Value>,
    /// Search-only HYG stars.
    pub hyg_search: Vec<Value>,
    /// HD to SAO cross-identifiers.
    pub sao: Vec<Value>,
    /// Wolf-Rayet search records.
    pub wr: Vec<Value>,
}

/// Distinct non-empty strings, compared ignoring case, in first-seen order.
fn unique(parts: impl IntoIterator<Item = Vec<String>>) -> Vec<String> {
    let mut seen = HashSet::new();
    parts
        .into_iter()
        .flatten()
        .filter(|value| !value.is_empty() && seen.insert(value.to_lowercase()))
        .collect()
}

/// A string, or the truthy members of an array, as strings.
fn strings_of(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::Array(list)) => list
            .iter()
            .filter(|item| truthy(item))
            .map(|item| js_string(Some(item)))
            .collect(),
        Some(other) if truthy(other) => vec![js_string(Some(other))],
        _ => Vec::new(),
    }
}

fn positive_integer(value: Option<&Value>) -> Option<i64> {
    value?
        .as_i64()
        .filter(|number| *number > 0 && *number < (1_i64 << 53))
}

fn designations(star: &Value) -> Vec<String> {
    let numbered = ["hd", "hip", "hyg"].map(|key| {
        positive_integer(star.get(key))
            .map(|number| format!("{} {number}", key.to_uppercase()))
            .into_iter()
            .collect::<Vec<_>>()
    });
    unique(
        [
            strings_of(star.get("id")),
            strings_of(star.get("name")),
            strings_of(star.get("alias")),
            strings_of(star.get("aliases")),
        ]
        .into_iter()
        .chain(numbered),
    )
}

fn is_hd_key(key: &str) -> bool {
    key.strip_prefix("hd").is_some_and(|rest| {
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        digits > 0 && rest[digits..].bytes().all(|b| b.is_ascii_lowercase())
    })
}

fn is_hip_or_hyg_key(key: &str) -> bool {
    key.strip_prefix("hip")
        .or_else(|| key.strip_prefix("hyg"))
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
}

fn is_wr_key(key: &str) -> bool {
    key.strip_prefix("wr").is_some_and(|rest| {
        rest.bytes().next().is_some_and(|b| b.is_ascii_digit())
            && rest
                .bytes()
                .all(|b| b.is_ascii_digit() || b.is_ascii_lowercase() || b == b'-')
    })
}

/// Identity keys: WR component separators carry identity (`WR 20-1` is not `WR 201`), so
/// tolerant search normalization is deliberately not used here.
fn identity_keys(star: &Value) -> Vec<String> {
    designations(star)
        .into_iter()
        .map(|value| value.to_lowercase().split_whitespace().collect::<String>())
        .filter(|key| is_hd_key(key) || is_hip_or_hyg_key(key) || is_wr_key(key))
        .collect()
}

fn is_sao_designation(value: &str) -> bool {
    let lower = value.to_lowercase();
    lower
        .strip_prefix("sao")
        .map(str::trim_start)
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
}

/// Catalogue membership bits for one star; catalogue visibility is then a bit test.
#[must_use]
pub fn star_catalogue_mask(star: &Value) -> u32 {
    let keys = identity_keys(star);
    let uid = js_string(star.get("uid"));
    let mut mask =
        if !uid.starts_with("hyg:") && star.get("catalogSource") != Some(&json!("SIMBAD WR")) {
            bits::CURATED
        } else {
            0
        };
    if keys.iter().any(|key| is_hip_or_hyg_key(key)) {
        mask |= bits::HYG;
    }
    if keys
        .iter()
        .any(|key| key.starts_with("hd") && is_hd_key(key))
    {
        mask |= bits::HD;
    }
    if designations(star)
        .iter()
        .any(|value| is_sao_designation(value))
    {
        mask |= bits::SAO;
    }
    if keys.iter().any(|key| is_wr_key(key)) {
        mask |= bits::WR;
    }
    mask
}

fn string_array(values: Vec<String>) -> Value {
    Value::Array(values.into_iter().map(Value::String).collect())
}

fn set_object_field(star: &mut Value, key: &str, value: Value) {
    if let Some(map) = star.as_object_mut() {
        map.insert(key.to_owned(), value);
    }
}

fn append_strings(star: &mut Value, key: &str, extra: Vec<String>) {
    let merged = unique([strings_of(star.get(key)), extra]);
    set_object_field(star, key, string_array(merged));
}

struct Index {
    keys: HashMap<String, BTreeSet<usize>>,
}

impl Index {
    fn add(&mut self, star: &Value, position: usize) {
        for key in identity_keys(star) {
            self.keys.entry(key).or_default().insert(position);
        }
    }
}

fn or_chain(star: &Value, names: &[&str]) -> Value {
    names
        .iter()
        .filter_map(|name| star.get(name))
        .find(|value| truthy(value))
        .cloned()
        .unwrap_or(Value::Null)
}

fn normalized_star(star: &Value) -> Value {
    let mut map: Map<String, Value> = star.as_object().cloned().unwrap_or_default();
    map.insert("id".into(), or_chain(star, &["id", "name", "uid"]));
    map.insert("name".into(), or_chain(star, &["name", "id", "uid"]));
    map.insert("aliases".into(), string_array(designations(star)));
    let ra = finite(star.get("raDeg")).or_else(|| finite(star.get("ra")).map(|hours| hours * 15.0));
    let dec = finite(star.get("decDeg")).or_else(|| finite(star.get("dec")));
    map.insert("raDeg".into(), ra.map_or(Value::Null, |value| json!(value)));
    map.insert(
        "decDeg".into(),
        dec.map_or(Value::Null, |value| json!(value)),
    );
    let frame = or_chain(star, &["frame"]);
    map.insert(
        "frame".into(),
        if frame.is_null() {
            json!("ICRS")
        } else {
            frame
        },
    );
    let kind = or_chain(star, &["type"]);
    map.insert(
        "type".into(),
        if kind.is_null() { json!("Star") } else { kind },
    );
    Value::Object(map)
}

/// Compose search metadata once, without modifying separately licensed inputs.
///
/// Curated stars gain HYG cross-identifiers by unique name; a Wolf-Rayet record attaches
/// only to a unique exact HD/HIP/HYG/WR identity and positions never create a match; SAO
/// numbers attach only when the source HD and the target star are unambiguous.
pub fn compose_star_catalog(input: &StarCatalogInput) -> Result<Vec<Value>, StarLayerError> {
    for (label, records) in [
        ("curated", &input.curated),
        ("hyg", &input.hyg),
        ("curatedCrossIds", &input.curated_cross_ids),
        ("hygSearch", &input.hyg_search),
        ("sao", &input.sao),
        ("wr", &input.wr),
    ] {
        if let Some(index) = records.iter().position(|record| !record.is_object()) {
            return Err(StarLayerError(format!(
                "{label}[{index}] must be a star record"
            )));
        }
    }

    let mut by_name: HashMap<String, Option<&Value>> = HashMap::new();
    for entry in &input.curated_cross_ids {
        let Some(name) = entry.get("curatedName").filter(|name| truthy(name)) else {
            continue;
        };
        let key = normalize_catalog_identifier(&js_string(Some(name)));
        // Duplicate mapping keys are ambiguous; never let array order choose one.
        let ambiguous = by_name.contains_key(&key);
        by_name.insert(key, if ambiguous { None } else { Some(entry) });
    }
    let mut name_counts: HashMap<String, usize> = HashMap::new();
    for star in &input.curated {
        *name_counts
            .entry(normalize_catalog_identifier(&js_string(star.get("name"))))
            .or_default() += 1;
    }

    let curated = input.curated.iter().map(|star| {
        let key = normalize_catalog_identifier(&js_string(star.get("name")));
        let cross_ids = if name_counts.get(&key) == Some(&1) {
            by_name.get(&key).copied().flatten()
        } else {
            None
        };
        let mut merged = star.clone();
        let aliases = unique([
            designations(star),
            strings_of(cross_ids.and_then(|entry| entry.get("aliases"))),
        ]);
        set_object_field(&mut merged, "aliases", string_array(aliases));
        if cross_ids.is_some() {
            append_strings(&mut merged, "crossIdSources", vec!["HYG".into()]);
        }
        merged
    });
    let mut stars: Vec<Value> = curated
        .chain(input.hyg.iter().cloned())
        .chain(input.hyg_search.iter().cloned())
        .map(|star| normalized_star(&star))
        .collect();

    let mut index = Index {
        keys: HashMap::new(),
    };
    for (position, star) in stars.iter().enumerate() {
        index.add(star, position);
    }
    attach_wr(&mut stars, &mut index, &input.wr);
    attach_sao(&mut stars, &index, &input.sao);
    Ok(stars)
}

/// A Wolf-Rayet record merges only into a unique exact identity that no other record claims;
/// positions never create a match. Everything else stays a separate search-only star.
fn attach_wr(stars: &mut Vec<Value>, index: &mut Index, wr: &[Value]) {
    let wr_matches: Vec<BTreeSet<usize>> = wr
        .iter()
        .map(|record| {
            identity_keys(record)
                .iter()
                .filter_map(|key| index.keys.get(key))
                .flatten()
                .copied()
                .collect()
        })
        .collect();
    let mut attachments: HashMap<usize, usize> = HashMap::new();
    for target in wr_matches.iter().flatten() {
        *attachments.entry(*target).or_default() += 1;
    }
    for (record, matches) in wr.iter().zip(&wr_matches) {
        let single = (matches.len() == 1)
            .then(|| matches.first().copied())
            .flatten()
            .filter(|target| attachments.get(target) == Some(&1));
        if let Some(target) = single {
            append_strings(&mut stars[target], "aliases", designations(record));
            append_strings(
                &mut stars[target],
                "crossIdSources",
                vec!["SIMBAD WR".into()],
            );
            let snapshot = stars[target].clone();
            index.add(&snapshot, target);
        } else {
            let mut star = record.clone();
            set_object_field(&mut star, "aliases", string_array(designations(record)));
            let search_only = record.get("searchOnly") == Some(&json!(true))
                || finite(first(record, &["mag", "magnitude"])).is_none();
            set_object_field(&mut star, "searchOnly", json!(search_only));
            stars.push(star);
            let position = stars.len() - 1;
            let snapshot = stars[position].clone();
            index.add(&snapshot, position);
        }
    }
}

/// Preserve every published pair. Attach only when the source and target identities are
/// unambiguous, including reverse SAO-to-HD collisions.
fn attach_sao(stars: &mut [Value], index: &Index, entries: &[Value]) {
    let mut by_hd: Vec<(String, Vec<i64>)> = Vec::new();
    let mut hd_position: HashMap<String, usize> = HashMap::new();
    let mut blocked: HashSet<String> = HashSet::new();
    for entry in entries {
        let key = positive_integer(entry.get("hd")).map_or_else(
            || {
                js_string(entry.get("hdDesignation"))
                    .to_lowercase()
                    .split_whitespace()
                    .collect()
            },
            |hd| format!("hd{hd}"),
        );
        if !is_hd_key(&key) || !index.keys.contains_key(&key) {
            continue;
        }
        if entry.get("ambiguous").is_some_and(truthy) {
            blocked.insert(key.clone());
        }
        let slot = *hd_position.entry(key.clone()).or_insert_with(|| {
            by_hd.push((key.clone(), Vec::new()));
            by_hd.len() - 1
        });
        let saos: Vec<&Value> = match entry.get("saos").filter(|value| !value.is_null()) {
            Some(Value::Array(list)) => list.iter().collect(),
            _ => entry.get("sao").into_iter().collect(),
        };
        for value in saos {
            if let Some(sao) = positive_integer(Some(value))
                && !by_hd[slot].1.contains(&sao)
            {
                by_hd[slot].1.push(sao);
            }
        }
    }
    let mut targets: Vec<(i64, BTreeSet<Option<usize>>)> = Vec::new();
    let mut sao_position: HashMap<i64, usize> = HashMap::new();
    for (hd, saos) in &by_hd {
        let Some(matches) = index.keys.get(hd) else {
            continue;
        };
        for &sao in saos {
            let slot = *sao_position.entry(sao).or_insert_with(|| {
                targets.push((sao, BTreeSet::new()));
                targets.len() - 1
            });
            if blocked.contains(hd) || matches.len() > 1 {
                targets[slot].1.insert(None);
            }
            targets[slot]
                .1
                .extend(matches.iter().map(|&star| Some(star)));
        }
    }
    for (sao, set) in targets {
        if set.len() != 1 {
            continue;
        }
        let Some(Some(star)) = set.first().copied() else {
            continue;
        };
        append_strings(&mut stars[star], "aliases", vec![format!("SAO {sao}")]);
        append_strings(
            &mut stars[star],
            "crossIdSources",
            vec!["SIMBAD SAO".into()],
        );
    }
}
