// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2026 Christian Wöhrle
// Ported-From: celestia-atlas@679cb16d0e1d177ccf830db543d1245047f0674e tests/abell-pn-catalog.test.js

//! Port of the Atlas Abell planetary-nebula layer tests.

mod common;

use std::collections::HashSet;

use ferrosky_catalog::{combine_catalog_layers, normalize_catalog_identifier};
use serde_json::{Value, json};

fn objects(payload: &Value) -> &[Value] {
    payload["objects"].as_array().unwrap()
}

fn exact_search<'a>(objects: &'a [Value], query: &str) -> Vec<&'a Value> {
    let key = normalize_catalog_identifier(query);
    objects
        .iter()
        .filter(|object| {
            let mut values = vec![object["id"].clone(), object["name"].clone()];
            values.extend(object["aliases"].as_array().cloned().unwrap_or_default());
            values.iter().any(|value| {
                normalize_catalog_identifier(value.as_str().unwrap_or_default()) == key
            })
        })
        .collect()
}

fn has(list: &Value, text: &str) -> bool {
    list.as_array().unwrap().contains(&json!(text))
}

#[test]
fn generated_a66_layer_is_complete_pinned_and_independently_licensed() {
    let (payload,) = require_data!("abell-pn-catalog");
    let meta = &payload["meta"];
    assert_eq!(meta["version"], "2026-07-15");
    assert_eq!(meta["versionLabel"], "SIMBAD A66");
    assert_eq!(meta["serviceRelease"], "SIMBAD4 1.8 - 2026-06");
    assert_eq!(meta["retrievedAt"], "2026-07-15");
    assert_eq!(meta["license"], "ODbL-1.0");
    assert_eq!(
        meta["sourceSha256"],
        "1aac0fb91c4ae39581b86a6bf1e8cc2fbdeaa93d0460762f73df59dd7e501348"
    );
    assert_eq!(
        meta["querySha256"],
        "ab2fe86d5c84e6d027bcb363c9d775b428d11eb003ec3fbf426331b64751e639"
    );
    assert_eq!(meta["sourceRecordCount"], 1_152);
    assert_eq!(meta["sourceIdentifierCount"], 1_152);
    assert_eq!(meta["objectCount"], 86);
    assert_eq!(meta["mergeKeyCount"], 4);
    assert_eq!(
        meta["simbadObjectTypeCounts"],
        json!({"?": 1, "AG?": 1, "EmG": 1, "G": 1, "HII": 1, "PN": 78, "PN?": 2, "SNR": 1})
    );
    assert_eq!(objects(&payload).len(), 86);

    let mut uids = HashSet::new();
    for number in 1..=86 {
        let object = &objects(&payload)[number - 1];
        assert_eq!(object["uid"], format!("simbad-a66:{number}"));
        assert_eq!(object["id"], format!("Abell PN {number}"));
        assert_eq!(object["catalogueGroups"], json!(["abell-pn"]));
        assert_eq!(object["catalogSource"], "SIMBAD A66");
        assert_eq!(object["frame"], "ICRS");
        assert!((0.0..360.0).contains(&object["raDeg"].as_f64().unwrap()));
        assert!((-90.0..=90.0).contains(&object["decDeg"].as_f64().unwrap()));
        for alias in [
            format!("Abell {number}"),
            format!("Abell{number}"),
            format!("A66 {number}"),
            format!("A66-{number}"),
            format!("PN A66 {number}"),
        ] {
            assert!(
                has(&object["aliases"], &alias),
                "{} lacks {alias}",
                object["id"]
            );
        }
        assert!(has(
            &object["crossIdentifiers"],
            &format!("PN A66 {number}")
        ));
        assert_eq!(
            object["properties"]["simbadIdentifierCount"],
            object["crossIdentifiers"].as_array().unwrap().len()
        );
        assert_ne!(object["properties"]["simbadMainId"].as_str().unwrap(), "");
        assert_ne!(object["properties"]["simbadOtype"].as_str().unwrap(), "");
        assert!(uids.insert(object["uid"].as_str().unwrap().to_owned()));
    }

    let abell39 = objects(&payload)
        .iter()
        .find(|object| object["id"] == "Abell PN 39")
        .unwrap();
    assert_eq!(abell39["typeCode"], "PN");
    assert_eq!(abell39["properties"]["simbadMainId"], "PN A66 39");
    assert_eq!(abell39["properties"]["simbadOtype"], "PN");
    assert!((abell39["raDeg"].as_f64().unwrap() - 246.890_499_676_319_96).abs() < 1e-12);
    assert!((abell39["decDeg"].as_f64().unwrap() - 27.909_297_605_660_004).abs() < 1e-12);
    assert!(has(&abell39["crossIdentifiers"], "PK 047+42 1"));
    assert!(has(&abell39["crossIdentifiers"], "PN G047.0+42.4"));
    assert_eq!(exact_search(objects(&payload), "Abell 1656").len(), 0);

    let merge_keys: Vec<(Value, Value)> = objects(&payload)
        .iter()
        .filter(|object| object.get("mergeKeys").is_some())
        .map(|object| (object["id"].clone(), object["mergeKeys"].clone()))
        .collect();
    assert_eq!(
        merge_keys,
        [
            (json!("Abell PN 37"), json!(["ic:972"])),
            (json!("Abell PN 50"), json!(["ngc:6742"])),
            (json!("Abell PN 75"), json!(["ngc:7076"])),
            (json!("Abell PN 81"), json!(["ic:1454"])),
        ]
    );
}

#[test]
fn a66_before_stellarium_layering_resolves_the_two_abell_namespaces() {
    let (base, a66, stellarium) = require_data!(
        "openngc-viewer-catalog",
        "abell-pn-catalog",
        "stellarium-dso-supplement"
    );
    let with_a66 =
        combine_catalog_layers(objects(&base), objects(&a66), &base["meta"], &a66["meta"]).unwrap();
    assert_eq!(with_a66.objects.len(), 12_660);
    assert_eq!(with_a66.meta["supplementAttachmentPositionConflicts"], 0);
    assert_eq!(
        with_a66
            .objects
            .iter()
            .filter(|object| {
                object["catalogueGroups"]
                    .as_array()
                    .is_some_and(|groups| groups.contains(&json!("abell-pn")))
            })
            .count(),
        86
    );

    let layered = combine_catalog_layers(
        &with_a66.objects,
        objects(&stellarium),
        &with_a66.meta,
        &stellarium["meta"],
    )
    .unwrap();
    assert_eq!(layered.objects.len(), 21_190);
    assert_eq!(layered.meta["supplementAttachmentPositionConflicts"], 4);
    assert!(has(&layered.meta["catalogueGroups"], "abell-pn"));
    assert!(has(&layered.meta["catalogueGroups"], "abell"));

    let abell39 = exact_search(&layered.objects, "Abell 39");
    assert!(
        abell39.len() >= 2,
        "A66 PN and ACO cluster should both remain searchable"
    );
    assert_eq!(abell39[0]["id"], "Abell PN 39");
    assert_eq!(abell39[0]["typeCode"], "PN");
    assert!(has(&abell39[0]["catalogueGroups"], "abell-pn"));

    let abell1656 = exact_search(&layered.objects, "Abell 1656");
    assert_eq!(abell1656.len(), 1);
    assert_eq!(abell1656[0]["typeCode"], "GCluster");
    assert!(has(&abell1656[0]["catalogueGroups"], "abell"));
    assert!(!has(&abell1656[0]["catalogueGroups"], "abell-pn"));
}
