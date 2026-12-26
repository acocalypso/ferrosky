// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2026 Christian Wöhrle
// Ported-From: celestia-atlas@679cb16d0e1d177ccf830db543d1245047f0674e src/core/catalog-identifiers.js

//! Catalogue designations are folded for tolerant search.

use std::collections::HashSet;

use serde_json::Value;
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

use crate::jsval::{first, items, js_string};

/// Port of `normalizeCatalogIdentifier`: NFKD, accents removed, lower case, and only letters
/// and digits kept, so `Sh2-101`, `Sh 2 101` and `sh2 101` share one key.
#[must_use]
pub fn normalize_catalog_identifier(input: &str) -> String {
    input
        .nfkd()
        .filter(|&value| !is_combining_mark(value))
        .flat_map(char::to_lowercase)
        .filter(|value| value.is_alphanumeric())
        .collect()
}

/// [`normalize_catalog_identifier`] for a loose JSON value; null and missing values give `""`.
#[must_use]
pub fn normalize_catalog_value(value: Option<&Value>) -> String {
    normalize_catalog_identifier(&js_string(value))
}

/// Port of `messierDesignation`: the canonical `M1`..`M110` designation carried by a record,
/// or an empty string.
#[must_use]
pub fn messier_designation(item: &Value) -> String {
    let values = [
        item.get("id"),
        item.get("primaryName"),
        item.get("catalogId"),
        item.get("properties")
            .and_then(|props| props.get("catalogId")),
    ]
    .into_iter()
    .chain(items(item.get("aliases")).iter().map(Some));
    for value in values {
        let key = normalize_catalog_value(value);
        let Some(digits) = key.strip_prefix('m') else {
            continue;
        };
        let digits = digits.trim_start_matches('0');
        if digits.is_empty() || digits.len() > 3 || !digits.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        if let Ok(number @ 1..=110) = digits.parse::<u32>() {
            return format!("M{number}");
        }
    }
    String::new()
}

/// Port of `deepSkyObjectLabel`: a map/detail label that never hides a Messier designation.
#[must_use]
pub fn deep_sky_object_label(item: &Value) -> String {
    let designation = messier_designation(item);
    let preferred = js_string(first(item, &["commonName", "name", "primaryName", "id"]));
    let preferred = preferred.trim();
    if designation.is_empty() {
        return preferred.to_owned();
    }
    if preferred.is_empty()
        || normalize_catalog_identifier(preferred) == normalize_catalog_identifier(&designation)
    {
        return designation;
    }
    format!("{designation} · {preferred}")
}

/// One catalogue record with its precomputed normalized search terms.
#[derive(Clone, Debug, PartialEq)]
pub struct SearchEntry {
    /// The indexed record.
    pub item: Value,
    /// Distinct normalized terms, in field order.
    pub terms: Vec<String>,
}

/// Port of `createCatalogSearchIndex`. Catalogue order is the stable tie-breaker.
#[must_use]
pub fn create_catalog_search_index(records: &[Value]) -> Vec<SearchEntry> {
    records
        .iter()
        .map(|item| {
            let values = [
                item.get("primaryName"),
                item.get("name"),
                item.get("id"),
                item.get("uid"),
                item.get("catalogId"),
                item.get("alias"),
            ]
            .into_iter()
            .chain(items(item.get("aliases")).iter().map(Some));
            let mut seen = HashSet::new();
            let mut terms = Vec::new();
            for value in values {
                let key = normalize_catalog_value(value);
                if !key.is_empty() && seen.insert(key.clone()) {
                    terms.push(key);
                }
            }
            SearchEntry {
                item: item.clone(),
                terms,
            }
        })
        .collect()
}

/// Port of `searchCatalogIndex`: exact matches first, then prefixes, then substrings, each
/// bucket in catalogue order, every record at most once.
#[must_use]
pub fn search_catalog_index<'a>(
    index: &'a [SearchEntry],
    query: &str,
    limit: usize,
) -> Vec<&'a Value> {
    let needle = normalize_catalog_identifier(query);
    if needle.is_empty() || limit == 0 {
        return Vec::new();
    }
    let mut buckets: [Vec<&Value>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    for entry in index {
        let mut rank = 3;
        for term in &entry.terms {
            if *term == needle {
                rank = 0;
                break;
            }
            if rank > 1 && term.starts_with(&needle) {
                rank = 1;
            } else if rank > 2 && term.contains(&needle) {
                rank = 2;
            }
        }
        if rank < 3 {
            buckets[rank].push(&entry.item);
        }
    }
    buckets.into_iter().flatten().take(limit).collect()
}

/// Normalize a designation for the pack alias index. Beyond
/// [`normalize_catalog_identifier`], leading zeros of the common numbered catalogues are
/// dropped, so `Messier 0031`, `M31` and `NGC00224` match `M 31` and `NGC 224`.
#[must_use]
pub fn normalize_identifier(input: &str) -> String {
    let key = normalize_catalog_identifier(input);
    for prefix in [
        "messier", "m", "ngc", "ic", "hd", "hip", "sao", "a66", "wr", "gcvs",
    ] {
        if let Some(number) = key
            .strip_prefix(prefix)
            .filter(|n| !n.is_empty() && n.bytes().all(|value| value.is_ascii_digit()))
        {
            let canonical = if prefix == "messier" { "m" } else { prefix };
            let number = number.trim_start_matches('0');
            return format!(
                "{canonical}{}",
                if number.is_empty() { "0" } else { number }
            );
        }
    }
    key
}
