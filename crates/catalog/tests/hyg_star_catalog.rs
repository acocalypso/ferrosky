// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2026 Christian Wöhrle
// Ported-From: celestia-atlas@679cb16d0e1d177ccf830db543d1245047f0674e tests/hyg-star-catalog.test.js

//! Port of the Atlas HYG layer tests.

mod common;

use std::collections::HashSet;

use serde_json::Value;

fn angular_dot(left: (f64, f64), right: (f64, f64)) -> f64 {
    let (left_ra, left_dec) = ((left.0 * 15.0).to_radians(), left.1.to_radians());
    let (right_ra, right_dec) = ((right.0 * 15.0).to_radians(), right.1.to_radians());
    left_dec.sin() * right_dec.sin() + left_dec.cos() * right_dec.cos() * (left_ra - right_ra).cos()
}

fn position(star: &Value) -> (f64, f64) {
    (star["ra"].as_f64().unwrap(), star["dec"].as_f64().unwrap())
}

#[test]
fn generated_hyg_layer_is_complete_compact_and_independently_licensed() {
    let (payload,) = require_data!("hyg-star-catalog");
    let meta = &payload["meta"];
    assert_eq!(meta["version"], "v4.1");
    assert_eq!(meta["license"], "CC-BY-SA-4.0");
    assert_eq!(
        meta["sourceSha256"],
        "d9f69fd86bbf90a4e4d52b4c5c53eacfa6dfc0bfdef85bfd94f095e0bebe4ebd"
    );
    assert_eq!(meta["sourceRecordCount"], 119_626);
    assert_eq!(meta["eligibleRecordCount"], 8_920);
    assert_eq!(meta["curatedExcludedCount"], 140);
    assert_eq!(meta["objectCount"], 8_780);
    let stars = payload["stars"].as_array().unwrap();
    assert_eq!(stars.len(), 8_780);

    let mut uids = HashSet::new();
    let mut ids = HashSet::new();
    for star in stars {
        let uid = star["uid"].as_str().unwrap();
        assert!(
            uid.strip_prefix("hyg:")
                .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
        );
        assert_eq!(star["catalogSource"], "HYG");
        let (ra, dec) = position(star);
        assert!((0.0..24.0).contains(&ra));
        assert!((-90.0..=90.0).contains(&dec));
        assert!(star["mag"].as_f64().unwrap() <= 6.5);
        if let Some(bv) = star.get("bv") {
            assert!(bv.is_number());
        }
        if star.get("named") == Some(&Value::Bool(true)) {
            assert_ne!(star["name"], star["id"]);
        } else {
            assert_eq!(star["name"], star["id"]);
            assert!(star.get("named").is_none());
        }
        assert!(uids.insert(uid.to_owned()), "duplicate UID {uid}");
        let id = star["id"].as_str().unwrap().to_owned();
        assert!(ids.insert(id.clone()), "duplicate identifier {id}");
    }
    assert!(
        stars
            .iter()
            .any(|star| star["name"] == "Larawag" && star["named"] == true && star["mag"] == 2.29),
        "bright non-curated proper-named star is missing"
    );
}

#[test]
fn generated_hyg_layer_has_no_positional_duplicates_of_curated_stars() {
    let (payload,) = require_data!("hyg-star-catalog");
    let curated = common::fixture("curated-star-data.json");
    let threshold = (2.0_f64 / 60.0).to_radians().cos();
    for star in payload["stars"].as_array().unwrap() {
        for reference in curated.as_array().unwrap() {
            assert!(
                angular_dot(position(star), position(reference)) < threshold,
                "{} overlaps curated star {}",
                star["uid"],
                reference["name"]
            );
        }
    }
}
