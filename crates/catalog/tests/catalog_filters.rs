// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2026 Christian Wöhrle
// Ported-From: celestia-atlas@679cb16d0e1d177ccf830db543d1245047f0674e tests/catalog-filters.test.js

//! Port of the Atlas catalogue filter tests.

use ferrosky_catalog::{
    classify_deep_sky_object, deep_sky_catalogue_group_keys, deep_sky_object_type_key,
    deep_sky_unknown_magnitude_fov_limit, has_approximate_catalog_shape, is_galaxy_object,
    passes_deep_sky_catalog_filter, passes_deep_sky_magnitude_filter,
};
use serde_json::{Value, json};

fn passes(object: &Value, types: Option<&Value>, groups: Option<&Value>) -> bool {
    passes_deep_sky_catalog_filter(object, types, groups).unwrap()
}

#[test]
fn classifies_galaxy_families_separately_from_other_deep_sky_objects() {
    assert!(is_galaxy_object(&json!({"type": "Galaxy"})));
    assert!(is_galaxy_object(&json!({"objectType": "Galaxy pair"})));
    assert!(is_galaxy_object(&json!({"type": "Galaxy cluster"})));
    assert!(!is_galaxy_object(&json!({"type": "Planetary nebula"})));
    assert!(is_galaxy_object(
        &json!({"typeCode": "GPair", "type": "Other"})
    ));
    assert!(is_galaxy_object(
        &json!({"typeCode": "GCluster", "type": "Other"})
    ));
    assert_eq!(
        classify_deep_sky_object(&json!({"typeCode": "GCluster"})),
        "galaxy"
    );
}

#[test]
fn applies_dso_type_and_catalogue_group_allowlists() {
    let object = json!({"typeCode": "DrkN", "catalogueGroups": ["LDN", "Barnard"]});
    assert_eq!(deep_sky_object_type_key(&object), "drkn");
    assert_eq!(deep_sky_catalogue_group_keys(&object), ["ldn", "barnard"]);
    assert!(passes(&object, None, None));
    assert!(passes(
        &object,
        Some(&json!(["DrkN"])),
        Some(&json!(["LDN"]))
    ));
    assert!(!passes(
        &object,
        Some(&json!(["EmN"])),
        Some(&json!(["LDN"]))
    ));
    assert!(!passes(
        &object,
        Some(&json!(["DrkN"])),
        Some(&json!(["RCW"]))
    ));
    assert!(!passes(&object, Some(&json!([])), None));
    assert!(passes(
        &json!({"type": "Galaxy", "catalogSource": "OpenNGC"}),
        Some(&json!(["Galaxy"])),
        Some(&json!(["openngc"])),
    ));
}

#[test]
fn rejects_malformed_dso_categorical_allowlists() {
    let error = passes_deep_sky_catalog_filter(&json!({}), Some(&json!("DrkN")), None).unwrap_err();
    assert!(error.to_string().contains("array or null"));
    let error = passes_deep_sky_catalog_filter(&json!({}), Some(&json!([""])), None).unwrap_err();
    assert!(error.to_string().contains("non-empty strings"));
}

#[test]
fn classifies_new_nebula_families_and_approximate_shapes() {
    assert_eq!(
        classify_deep_sky_object(&json!({"typeCode": "DrkN"})),
        "dark-nebula"
    );
    assert_eq!(
        classify_deep_sky_object(&json!({"type": "Reflection nebula"})),
        "reflection-nebula"
    );
    assert_eq!(
        classify_deep_sky_object(&json!({"typeCode": "HII"})),
        "emission-nebula"
    );
    assert_eq!(
        classify_deep_sky_object(&json!({"typeCode": "EmN"})),
        "emission-nebula"
    );
    assert!(has_approximate_catalog_shape(
        &json!({"shape": {"approximate": true}})
    ));
    assert!(!has_approximate_catalog_shape(
        &json!({"shape": {"approximate": false}})
    ));
}

#[test]
fn widens_unknown_magnitude_visibility_only_for_optional_and_large_approximate_objects() {
    let limit = |object: Value| deep_sky_unknown_magnitude_fov_limit(&object);
    assert!((limit(json!({"catalogueGroups": ["OpenNGC"]})) - 18.0).abs() < f64::EPSILON);
    assert!((limit(json!({"catalogueGroups": ["Sh2"]})) - 25.0).abs() < f64::EPSILON);
    let shape = |major: u32, approximate: bool| {
        limit(json!({
            "catalogueGroups": ["LDN"],
            "shape": {"majorArcmin": major, "approximate": approximate},
        }))
    };
    assert!((shape(90, true) - 45.0).abs() < f64::EPSILON);
    assert!((shape(240, true) - 70.0).abs() < f64::EPSILON);
    assert!((shape(240, false) - 25.0).abs() < f64::EPSILON);
}

#[test]
fn applies_independent_galaxy_and_other_dso_limiting_magnitudes() {
    let check = |object: Value, galaxy, deep_sky| {
        passes_deep_sky_magnitude_filter(&object, galaxy, deep_sky).unwrap()
    };
    assert!(!check(json!({"type": "Galaxy", "mag": 12.4}), 12.0, 15.0));
    assert!(check(
        json!({"type": "Planetary nebula", "mag": 12.4}),
        12.0,
        15.0
    ));
    assert!(check(
        json!({"type": "Galaxy", "magnitude": 11.8}),
        12.0,
        8.0
    ));
    assert!(check(json!({"type": "Galaxy"}), 30.0, 4.0));
    assert!(!check(json!({"type": "Galaxy"}), 12.0, 30.0));
}

#[test]
fn rejects_invalid_dso_limiting_magnitudes() {
    let galaxy =
        passes_deep_sky_magnitude_filter(&json!({"type": "Galaxy", "mag": 8}), f64::NAN, 12.0);
    assert!(
        galaxy
            .unwrap_err()
            .to_string()
            .contains("galaxy magnitude limit")
    );
    let deep_sky =
        passes_deep_sky_magnitude_filter(&json!({"type": "Nebula", "mag": 8}), 12.0, 31.0);
    assert!(
        deep_sky
            .unwrap_err()
            .to_string()
            .contains("deep-sky magnitude limit")
    );
}
