// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2026 Christian Wöhrle
// Ported-From: celestia-atlas@679cb16d0e1d177ccf830db543d1245047f0674e tests/catalog.test.js

//! Port of the Atlas catalogue packaging tests that run on the normalized JSON data.
//!
//! The browser-bundle cases (`catalog.js`/`dso-catalog.js` evaluated in a VM, and the
//! curated-description check) test JavaScript assets that Ferrosky does not ship; their data
//! assertions are covered here against the normalized JSON they are generated from.

mod common;

use ferrosky_catalog::{combine_catalog_layers, create_catalog_search_index, search_catalog_index};
use serde_json::{Value, json};

fn objects(payload: &Value) -> &[Value] {
    payload["objects"].as_array().unwrap()
}

fn has_group(object: &Value, group: &str) -> bool {
    object["catalogueGroups"]
        .as_array()
        .is_some_and(|groups| groups.contains(&json!(group)))
}

fn find<'a>(payload: &'a Value, id: &str) -> &'a Value {
    objects(payload)
        .iter()
        .find(|object| object["id"] == id)
        .unwrap()
}

#[test]
fn packages_matching_rich_compact_legacy_and_source_manifest_catalogues() {
    let (rich, viewer, legacy, legacy_viewer, sources) = require_data!(
        "dso-catalog",
        "dso-viewer-catalog",
        "openngc-catalog",
        "openngc-viewer-catalog",
        "catalog-sources"
    );
    for payload in [&rich, &viewer] {
        assert_eq!(payload["meta"]["objectCount"], 12_579);
        assert_eq!(objects(payload).len(), 12_579);
        assert!(
            payload["meta"]["catalogueGroups"]
                .as_array()
                .unwrap()
                .contains(&json!("messier"))
        );
        let messier: Vec<_> = objects(payload)
            .iter()
            .filter(|object| has_group(object, "messier"))
            .collect();
        assert_eq!(messier.len(), 110);
        let mut numbers: Vec<u32> = messier
            .iter()
            .flat_map(|object| {
                let mut names = vec![object["id"].clone(), object["primaryName"].clone()];
                names.extend(object["aliases"].as_array().cloned().unwrap_or_default());
                names
            })
            .filter_map(|value| {
                let text = value.as_str()?.to_owned();
                let digits = text.strip_prefix(['M', 'm'])?.trim_start();
                digits.trim_start_matches('0').parse().ok()
            })
            .collect();
        numbers.sort_unstable();
        numbers.dedup();
        assert_eq!(numbers, (1..=110).collect::<Vec<u32>>());
    }
    for payload in [&legacy, &legacy_viewer] {
        assert_eq!(payload["meta"]["objectCount"], 12_578);
        assert_eq!(objects(payload).len(), 12_578);
        assert_eq!(payload["meta"]["coordinateFrame"], "ICRS");
        assert_eq!(payload["meta"]["rightAscensionUnit"], "degrees");
    }
    assert_eq!(rich["meta"]["version"], "v20260501");
    let catalogues = sources["catalogues"].as_object().unwrap();
    assert_eq!(catalogues.keys().collect::<Vec<_>>(), ["openngc"]);
    assert_eq!(
        catalogues["openngc"]["rightsStatus"],
        "redistribution-permitted-with-attribution-and-share-alike"
    );
    assert_eq!(sources["messierCompletion"]["catalogueSize"], 110);
    assert_eq!(
        sources["messierCompletion"]["addedObject"],
        "M40 / Winnecke 4"
    );
    let source_url = |key: &str, needle: &str| {
        sources["messierCompletion"][key]
            .as_str()
            .unwrap()
            .to_lowercase()
            .contains(needle)
    };
    assert!(source_url("m40Source", "simbad"));
    assert!(source_url("m102ConventionSource", "nasa.gov"));
    assert!(viewer.to_string().len() < rich.to_string().len());

    assert!(objects(&rich).iter().all(|object| {
        object["coordinates"]["raDeg"].is_number()
            && object["coordinates"]["decDeg"].is_number()
            && object["coordinates"]["frame"] == "ICRS"
            && object["sources"]
                .as_array()
                .is_some_and(|list| !list.is_empty())
    }));
    assert!(objects(&viewer).iter().all(|object| {
        object["raDeg"].is_number()
            && object["decDeg"].is_number()
            && object["frame"] == "ICRS"
            && ["OpenNGC", "SIMBAD"].contains(&object["catalogSource"].as_str().unwrap_or(""))
            && object.get("ra").is_none()
            && object.get("dec").is_none()
    }));

    let andromeda = find(&viewer, "M31");
    assert_eq!(andromeda["name"], "Andromeda Galaxy");
    assert!((andromeda["raDeg"].as_f64().unwrap() - 10.684_791_666_666_664).abs() < 1e-10);
    assert!((andromeda["decDeg"].as_f64().unwrap() - 41.269_055_555_555_55).abs() < 1e-10);
    let m40 = find(&viewer, "M40");
    assert_eq!(m40["name"], "Winnecke 4");
    assert_eq!(m40["type"], "Double star");
    assert_eq!(m40["catalogueGroups"], json!(["messier"]));
    let m102 = find(&viewer, "M102");
    assert_eq!(m102["name"], "Spindle Galaxy");
    assert!(
        m102["aliases"]
            .as_array()
            .unwrap()
            .contains(&json!("NGC 5866"))
    );
}

#[test]
fn public_stellarium_layer_exposes_searchable_ldn_and_abell_records_without_mixing_assets() {
    let (base, supplement, metadata) = require_data!(
        "dso-viewer-catalog",
        "stellarium-dso-supplement",
        "stellarium-supplement-meta"
    );
    assert_eq!(objects(&supplement).len(), 8_658);
    assert_eq!(supplement["meta"]["objectCount"], 8_658);
    assert_eq!(supplement["meta"], metadata);
    assert_eq!(metadata["license"], "GPL-2.0-or-later");
    assert_eq!(
        metadata["catalogueGroups"],
        json!(["abell", "barnard", "lbn", "ldn", "rcw", "sharpless", "vdb"])
    );
    assert_eq!(objects(&base).len(), 12_579);

    let layered = combine_catalog_layers(
        objects(&base),
        objects(&supplement),
        &base["meta"],
        &supplement["meta"],
    )
    .unwrap();
    assert_eq!(
        objects(&base).len(),
        12_579,
        "the OpenNGC layer is not rewritten"
    );
    assert_eq!(layered.objects.len(), 21_109);
    let m8 = layered
        .objects
        .iter()
        .filter(|object| {
            object["id"] == "M8"
                || object["aliases"]
                    .as_array()
                    .is_some_and(|aliases| aliases.contains(&json!("M8")))
        })
        .count();
    assert_eq!(m8, 1);
    assert_eq!(layered.meta["objectCount"], 21_109);
    assert_eq!(layered.meta["supplementAttachmentPositionConflicts"], 4);
    assert_eq!(
        layered.meta["catalogueGroups"],
        json!([
            "abell",
            "barnard",
            "lbn",
            "ldn",
            "messier",
            "openngc",
            "rcw",
            "sharpless",
            "vdb"
        ])
    );

    let index = create_catalog_search_index(&layered.objects);
    let results = search_catalog_index(&index, "LDN 1", 5);
    let ldn = results[0];
    assert_eq!(ldn["id"], "LDN 1");
    assert_eq!(ldn["catalogSource"], "LDN via Stellarium");
    assert!(ldn.get("mag").is_none());
    assert_eq!(ldn["properties"]["opacityClass"], 3);
    assert_eq!(ldn["properties"]["stellariumType"], "DN");
    assert!(ldn["raDeg"].is_number() && ldn["decDeg"].is_number());

    let abell = search_catalog_index(&index, "ACO S1", 5);
    assert_eq!(abell[0]["id"], "Abell S1");
    assert_eq!(abell[0]["catalogSource"], "Abell via Stellarium");
    assert_eq!(abell[0]["typeCode"], "GCluster");
    assert_eq!(abell[0]["type"], "Galaxy cluster");
}

#[test]
fn standalone_curation_preserves_distinct_named_nebulae_and_catalogue_photometry() {
    let (viewer,) = require_data!("dso-viewer-catalog");
    let rows = objects(&viewer);
    assert_eq!(
        rows.iter().filter(|object| object["id"] == "M16").count(),
        1
    );
    assert!(rows.iter().any(|object| object["id"] == "IC 4703"));
    for id in ["M20", "M22", "NGC 253"] {
        let source = rows
            .iter()
            .find(|object| {
                object["id"] == id
                    || object["aliases"]
                        .as_array()
                        .is_some_and(|aliases| aliases.contains(&json!(id)))
            })
            .unwrap();
        assert!(
            source["mag"].is_number(),
            "{id} keeps its catalogue magnitude"
        );
    }
}
