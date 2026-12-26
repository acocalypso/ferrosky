// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2026 Christian Wöhrle
// Ported-From: celestia-atlas@679cb16d0e1d177ccf830db543d1245047f0674e tests/catalog-identifiers.test.js

//! Port of the Atlas catalogue identifier tests.

use ferrosky_catalog::{
    create_catalog_search_index, deep_sky_object_label, messier_designation,
    normalize_catalog_identifier, normalize_catalog_value, search_catalog_index,
};
use serde_json::{Value, json};

#[test]
fn keeps_messier_designations_visible_beside_common_names() {
    assert_eq!(messier_designation(&json!({"id": "M081"})), "M81");
    assert_eq!(
        deep_sky_object_label(&json!({"id": "M81", "name": "Bode's Galaxy"})),
        "M81 · Bode's Galaxy"
    );
    assert_eq!(
        deep_sky_object_label(&json!({"primaryName": "M42", "commonName": "Great Orion Nebula"})),
        "M42 · Great Orion Nebula"
    );
    assert_eq!(
        deep_sky_object_label(&json!({"id": "NGC 7000", "name": "North America Nebula"})),
        "North America Nebula"
    );
}

#[test]
fn normalizes_case_compatibility_forms_accents_spaces_and_punctuation() {
    assert_eq!(normalize_catalog_identifier("Sh 2-101"), "sh2101");
    assert_eq!(normalize_catalog_identifier("ＣＡＦÉ 42"), "cafe42");
    assert_eq!(normalize_catalog_value(Some(&Value::Null)), "");
    assert_eq!(normalize_catalog_value(None), "");
}

#[test]
fn ranks_exact_prefix_and_substring_catalogue_matches() {
    let substring = json!({"id": "X", "aliases": ["Great Sh2-101 region"]});
    let prefix = json!({"id": "Sh2-101A"});
    let exact = json!({"id": "VII/20:101", "aliases": ["Sh 2 101"]});
    let index = create_catalog_search_index(&[substring.clone(), prefix.clone(), exact.clone()]);

    assert_eq!(
        search_catalog_index(&index, "sh2-101", 20),
        [&exact, &prefix, &substring]
    );
}

#[test]
fn indexes_primary_names_and_returns_each_object_only_once() {
    let object = json!({
        "id": "LDN 123",
        "primaryName": "LDN-123",
        "aliases": ["LDN 123", "Barnard 7"],
    });
    let index = create_catalog_search_index(std::slice::from_ref(&object));
    assert_eq!(search_catalog_index(&index, "ldn123", 20), [&object]);
    assert_eq!(search_catalog_index(&index, "barnard-7", 0).len(), 0);
}
