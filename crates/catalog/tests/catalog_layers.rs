// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2026 Christian Wöhrle
// Ported-From: celestia-atlas@679cb16d0e1d177ccf830db543d1245047f0674e tests/catalog-layers.test.js

//! Port of the Atlas catalogue layer-combination tests.

use ferrosky_catalog::combine_catalog_layers;
use serde_json::{Value, json};

fn combine(base: &[Value], supplement: &[Value]) -> ferrosky_catalog::CombinedLayers {
    combine_catalog_layers(base, supplement, &json!({}), &json!({})).unwrap()
}

#[test]
fn reciprocal_ngc_ic_matches_enrich_the_base_identity_without_replacing_it() {
    let base_meta = json!({"name": "OpenNGC", "version": "v1", "catalogueGroups": ["openngc"]});
    let supplement_meta = json!({
        "name": "Stellarium supplement",
        "version": "v26.2",
        "catalogueGroups": ["LDN", "Barnard"],
    });
    let base = json!({
        "uid": "openngc:ngc-1976",
        "id": "NGC 1976",
        "name": "Orion Nebula",
        "aliases": ["M 42"],
        "raDeg": 83.822,
        "decDeg": -5.391,
        "frame": "ICRS",
        "type": "H II region",
        "typeCode": "HII",
        "catalogSource": "OpenNGC",
        "properties": {"authority": "base", "shared": "base"},
    });
    let supplement = json!({
        "uid": "stellarium:42",
        "id": "LDN 1641",
        "aliases": ["NGC1976", "M42"],
        "raDeg": 83.9,
        "decDeg": -5.4,
        "frame": "ICRS",
        "type": "Dark nebula",
        "typeCode": "DrkN",
        "mag": 8.5,
        "shape": {"majorArcmin": 60},
        "catalogueGroups": ["LDN"],
        "catalogSource": "LDN via Stellarium",
        "sources": [{"catalogue": "LDN via Stellarium", "identifier": "LDN 1641"}],
        "properties": {"supplementOnly": true, "shared": "supplement"},
        "mergeKeys": ["ngc:1976", "ldn:1641"],
    });

    let result = combine_catalog_layers(
        std::slice::from_ref(&base),
        std::slice::from_ref(&supplement),
        &base_meta,
        &supplement_meta,
    )
    .unwrap();

    assert_eq!(result.objects.len(), 1);
    let merged = &result.objects[0];
    for key in ["uid", "id", "raDeg", "decDeg", "type", "typeCode"] {
        assert_eq!(merged[key], base[key], "{key}");
    }
    assert_eq!(merged["aliases"], json!(["M 42", "LDN 1641", "NGC1976"]));
    assert_eq!(merged["catalogueGroups"], json!(["openngc", "LDN"]));
    assert_eq!(merged["catalogSource"], "OpenNGC + LDN via Stellarium");
    assert_eq!(
        merged["sources"],
        json!([
            {"catalogue": "OpenNGC", "identifier": "NGC 1976"},
            {"catalogue": "LDN via Stellarium", "identifier": "LDN 1641"},
        ])
    );
    assert_eq!(merged["shape"], json!({"majorArcmin": 60}));
    assert_eq!(merged["mag"], 8.5);
    assert_eq!(
        merged["properties"],
        json!({"supplementOnly": true, "shared": "base", "authority": "base"})
    );
    assert!(merged.get("mergeKeys").is_none());
    assert_eq!(
        base["aliases"].as_array().unwrap().len(),
        1,
        "inputs remain untouched"
    );
    assert_eq!(
        result.meta,
        json!({
            "name": "Celestia Atlas offline DSO catalogue",
            "version": "v1 + Stellarium v26.2",
            "catalogueGroups": ["Barnard", "LDN", "openngc"],
            "objectCount": 1,
            "supplements": [supplement_meta],
            "supplementAttachmentPositionConflicts": 0,
        })
    );
}

#[test]
fn normalized_primary_name_values_participate_in_exact_catalogue_attachments() {
    let result = combine(
        &[json!({
            "uid": "openngc:ic-972",
            "primaryName": "IC 972",
            "coordinates": {"raDeg": 220.9, "decDeg": 29.3},
        })],
        &[json!({
            "uid": "simbad:a66-37",
            "id": "Abell PN 37",
            "mergeKeys": ["ic:972"],
            "raDeg": 220.9,
            "decDeg": 29.3,
        })],
    );
    assert_eq!(result.objects.len(), 1);
    assert_eq!(result.objects[0]["primaryName"], "IC 972");
    assert!(
        result.objects[0]["aliases"]
            .as_array()
            .unwrap()
            .contains(&json!("Abell PN 37"))
    );
}

#[test]
fn a_base_key_collision_is_ambiguous_and_leaves_the_supplement_independent() {
    let result = combine(
        &[
            json!({"id": "NGC 1", "raDeg": 0, "decDeg": 0}),
            json!({"id": "other", "aliases": ["NGC0001"], "raDeg": 1, "decDeg": 1}),
        ],
        &[json!({"id": "LDN 1", "mergeKeys": ["ngc:1"], "raDeg": 2, "decDeg": 2})],
    );
    assert_eq!(result.objects.len(), 3);
    assert_eq!(result.objects[2]["id"], "LDN 1");
    assert!(result.objects[2].get("mergeKeys").is_none());
}

#[test]
fn two_supplement_rows_targeting_one_base_row_are_both_preserved() {
    let result = combine(
        &[json!({"id": "IC 434", "aliases": ["Horsehead region"]})],
        &[
            json!({"uid": "stellarium:a", "id": "LDN 1630", "mergeKeys": ["ic:434"]}),
            json!({"uid": "stellarium:b", "id": "Barnard 33", "mergeKeys": ["IC 0434"]}),
        ],
    );
    let names: Vec<_> = result
        .objects
        .iter()
        .map(|object| object.get("uid").unwrap_or(&object["id"]).clone())
        .collect();
    assert_eq!(names, ["IC 434", "stellarium:a", "stellarium:b"]);
}

#[test]
fn repeated_historical_designations_remain_separate_source_rows() {
    let supplement = [
        json!({"uid": "stellarium:10", "id": "LDN 1730", "raDeg": 10, "decDeg": 20}),
        json!({"uid": "stellarium:11", "id": "LDN 1730", "raDeg": 11, "decDeg": 21}),
    ];
    let result = combine(&[], &supplement);
    assert_eq!(result.objects.len(), 2);
    assert_eq!(result.objects[0]["uid"], "stellarium:10");
    assert_eq!(result.objects[1]["uid"], "stellarium:11");
}

#[test]
fn nearby_positions_and_supplement_identifiers_without_merge_keys_never_merge() {
    let base = [json!({"id": "NGC 7000", "raDeg": 314, "decDeg": 44})];
    let supplement = [
        json!({
            "id": "NGC7000",
            "aliases": ["North America Nebula"],
            "raDeg": 314.000_001,
            "decDeg": 44.000_001,
        }),
        json!({"id": "LDN 935", "raDeg": 314, "decDeg": 44, "mergeKeys": ["ldn:935"]}),
    ];
    let result = combine(&base, &supplement);
    let ids: Vec<_> = result
        .objects
        .iter()
        .map(|object| object["id"].clone())
        .collect();
    assert_eq!(ids, ["NGC 7000", "NGC7000", "LDN 935"]);
}

#[test]
fn existing_base_shape_and_magnitude_win_during_a_valid_merge() {
    let result = combine(
        &[json!({"id": "IC 1", "major": 2, "mag": 11, "shape": {"majorArcmin": 2}})],
        &[json!({
            "id": "LDN 2",
            "mergeKeys": ["ic:1"],
            "mag": 4,
            "shape": {"majorArcmin": 99},
        })],
    );
    assert_eq!(result.objects[0]["mag"], 11);
    assert_eq!(result.objects[0]["shape"], json!({"majorArcmin": 2}));
}

#[test]
fn a_gross_position_conflict_vetoes_an_otherwise_exact_attachment() {
    let result = combine(
        &[json!({"id": "NGC 1", "raDeg": 0, "decDeg": 0, "major": 10})],
        &[json!({
            "id": "LDN 1",
            "raDeg": 1,
            "decDeg": 0,
            "shape": {"majorArcmin": 10},
            "mergeKeys": ["ngc:1"],
        })],
    );
    assert_eq!(result.objects.len(), 2);
    assert_eq!(result.objects[1]["id"], "LDN 1");
    assert_eq!(result.meta["supplementAttachmentPositionConflicts"], 1);
}

#[test]
fn overlapping_published_footprints_permit_an_exact_attachment() {
    let result = combine(
        &[json!({"id": "IC 1", "raDeg": 0, "decDeg": 0, "major": 60})],
        &[json!({
            "id": "LBN 1",
            "raDeg": 1,
            "decDeg": 0,
            "shape": {"majorArcmin": 60},
            "mergeKeys": ["ic:1"],
        })],
    );
    assert_eq!(result.objects.len(), 1);
    assert!(
        result.objects[0]["aliases"]
            .as_array()
            .unwrap()
            .contains(&json!("LBN 1"))
    );
    assert_eq!(result.meta["supplementAttachmentPositionConflicts"], 0);
}

#[test]
fn untouched_base_rows_retain_their_contents() {
    let base = json!({"id": "NGC 1", "raDeg": 0, "decDeg": 0});
    let result = combine(std::slice::from_ref(&base), &[]);
    assert_eq!(result.objects[0], base);
}

#[test]
fn sequential_layers_keep_explicit_version_labels_and_accumulated_conflicts() {
    let first = combine_catalog_layers(
        &[json!({"id": "NGC 1", "raDeg": 0, "decDeg": 0})],
        &[json!({"id": "Abell PN 1", "mergeKeys": ["NGC 1"], "raDeg": 90, "decDeg": 0})],
        &json!({"version": "base", "catalogueGroups": ["openngc"]}),
        &json!({
            "name": "Abell planetary nebulae",
            "versionLabel": "SIMBAD A66",
            "version": "2026-07-15",
            "catalogueGroups": ["abell-pn"],
        }),
    )
    .unwrap();
    let second = combine_catalog_layers(
        &first.objects,
        &[],
        &first.meta,
        &json!({"name": "Stellarium supplement", "version": "v26.2", "catalogueGroups": ["ldn"]}),
    )
    .unwrap();

    assert_eq!(
        second.meta["version"],
        "base + SIMBAD A66 2026-07-15 + Stellarium v26.2"
    );
    assert_eq!(second.meta["supplementAttachmentPositionConflicts"], 1);
    assert_eq!(
        second.meta["catalogueGroups"],
        json!(["abell-pn", "ldn", "openngc"])
    );
    assert_eq!(second.meta["supplements"].as_array().unwrap().len(), 2);
}

#[test]
fn rejects_layers_that_are_not_objects() {
    let error = combine_catalog_layers(&[json!(1)], &[], &json!({}), &json!({})).unwrap_err();
    assert!(error.to_string().contains("Base catalogue row 0"));
}
