// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2026 Christian Wöhrle
// Ported-From: celestia-atlas@679cb16d0e1d177ccf830db543d1245047f0674e tests/variable-stars.test.js

//! Port of the Atlas GCVS variable-star tests.

mod common;

use ferrosky_catalog::{create_catalog_search_index, decode_variable_stars, search_catalog_index};
use serde_json::{Value, json};

#[test]
fn the_pinned_gcvs_catalogue_has_one_positioned_searchable_row_per_designation() {
    let (data,) = require_data!("gcvs-variable-stars");
    let stars = decode_variable_stars(&data).unwrap();
    assert_eq!(data["meta"]["sourceRows"], 63_473);
    assert_eq!(stars.len(), 63_291);
    let ids: std::collections::HashSet<_> = stars.iter().map(|star| star["id"].as_str()).collect();
    assert_eq!(ids.len(), stars.len());
    assert!(
        stars
            .iter()
            .all(|star| star["searchOnly"] == true && star["frame"] == "J2000")
    );
    assert!(
        stars
            .iter()
            .all(|star| star["raDeg"].is_f64() && star["decDeg"].is_f64())
    );
}

#[test]
fn variable_designations_gcvs_ids_and_matched_proper_names_lead_to_gcvs_metadata() {
    let (data,) = require_data!("gcvs-variable-stars");
    let stars = decode_variable_stars(&data).unwrap();
    let index = create_catalog_search_index(&stars);
    let search = |query: &str| search_catalog_index(&index, query, 20);
    for (query, expected) in [
        ("RR Lyr", "RR Lyr"),
        ("GCVS 219015", "omi Cet"),
        ("Mira", "omi Cet"),
        ("Algol", "bet Per"),
        ("Betelgeuse", "alf Ori"),
        ("V663 Car", "V663 Car"),
    ] {
        assert_eq!(search(query)[0]["name"], expected, "{query}");
    }
    let mira = search("Mira")[0];
    assert_eq!(mira["variabilityType"], "M");
    assert_eq!(mira["periodDays"], 328.8);
    assert_eq!(mira["maxMagnitude"], 1.9);
    assert_eq!(mira["minMagnitude"], 10.4);
    assert_eq!(mira["catalogueId"], "GCVS 219015");
}

#[test]
fn the_compact_decoder_rejects_malformed_coordinates() {
    assert!(decode_variable_stars(&json!({"rows": [["123456", "X", 360, 0]]})).is_err());
    assert_eq!(
        decode_variable_stars(&Value::Null).unwrap(),
        Vec::<Value>::new()
    );
}

#[test]
fn gcvs_parenthesized_amplitudes_are_not_reported_as_minimum_magnitudes() {
    let stars = decode_variable_stars(
        &json!({"rows": [["123456", "Example", 10, 20, "EA", 16.04, "(  0.026   )", "r'"]]}),
    )
    .unwrap();
    let star = &stars[0];
    assert_eq!(star["maxMagnitude"], 16.04);
    assert_eq!(star["magnitudeAmplitude"], 0.026);
    assert!(star.get("minMagnitude").is_none());
    assert!(star.get("minMagnitudeText").is_none());
}
