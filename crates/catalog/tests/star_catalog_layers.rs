// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2026 Christian Wöhrle
// Ported-From: celestia-atlas@679cb16d0e1d177ccf830db543d1245047f0674e tests/star-catalog-layers.test.js

//! Port of the Atlas stellar layer composition tests.

mod common;

use ferrosky_catalog::{
    StarCatalogInput, compose_star_catalog, create_catalog_search_index, search_catalog_index,
    star_catalogue_bits as bits, star_catalogue_mask,
};
use serde_json::{Value, json};

fn sirius() -> Value {
    json!({"name": "Sirius", "ra": 6.7525, "dec": -16.7161, "mag": -1.46})
}

fn cross_ids() -> Value {
    json!({"curatedName": "Sirius", "aliases": ["HD 48915", "HIP 32349", "HYG 32263"]})
}

fn wr() -> Value {
    json!({
        "uid": "simbad-wr:42", "id": "WR 104", "name": "WR 104", "aliases": ["HD 164270"],
        "raDeg": 273, "decDeg": -23, "frame": "ICRS", "searchOnly": true,
    })
}

fn with(base: &Value, overrides: &Value) -> Value {
    let mut merged = base.clone();
    for (key, value) in overrides.as_object().unwrap() {
        merged[key] = value.clone();
    }
    merged
}

fn names(stars: &[Value], query: &str) -> Vec<String> {
    let index = create_catalog_search_index(stars);
    search_catalog_index(&index, query, 20)
        .iter()
        .map(|star| star["name"].as_str().unwrap_or_default().to_owned())
        .collect()
}

fn compose(input: &StarCatalogInput) -> Vec<Value> {
    compose_star_catalog(input).unwrap()
}

#[test]
fn stellar_visibility_groups_retain_overlapping_catalogue_identities() {
    let stars = compose(&StarCatalogInput {
        curated: vec![sirius()],
        curated_cross_ids: vec![cross_ids()],
        sao: vec![json!({"hd": 48915, "saos": [151_881]})],
        ..StarCatalogInput::default()
    });
    assert_eq!(
        star_catalogue_mask(&stars[0]),
        bits::CURATED | bits::HYG | bits::HD | bits::SAO
    );
    assert_eq!(
        star_catalogue_mask(&json!({"uid": "hyg:1", "id": "HIP 1", "hd": 2})),
        bits::HYG | bits::HD
    );
    let wr_record = with(&wr(), &json!({"catalogSource": "SIMBAD WR"}));
    assert_eq!(star_catalogue_mask(&wr_record), bits::WR | bits::HD);
    let wr_only = with(&wr_record, &json!({"aliases": []}));
    assert_eq!(star_catalogue_mask(&wr_only), bits::WR);
}

#[test]
fn cross_identifiers_find_one_curated_target_after_reordering_without_mutating_source_layers() {
    let options = StarCatalogInput {
        curated: vec![json!({"name": "Other", "ra": 0, "dec": 0}), sirius()],
        curated_cross_ids: vec![cross_ids()],
        sao: vec![json!({"hd": 48915, "saos": [151_881, 151_882]})],
        wr: vec![wr()],
        ..StarCatalogInput::default()
    };
    let before = options.clone();
    let stars = compose(&options);
    for query in [
        "HD 48915",
        "HD48915",
        "hd-48915",
        "SAO 151881",
        "SAO151881",
        "sao.151881",
        "SAO 151882",
        "HIP 32349",
        "HIP32349",
        "Sirius",
    ] {
        assert_eq!(names(&stars, query), ["Sirius"], "{query}");
    }
    let index = create_catalog_search_index(&stars);
    let found = search_catalog_index(&index, "WR 104", 20);
    let target = found[0];
    assert_eq!(target["id"], "WR 104");
    assert_eq!(search_catalog_index(&index, "wr-104", 20)[0], target);
    assert!(target["raDeg"].is_number() && target["decDeg"].is_number());
    assert_eq!(target["searchOnly"], true);
    assert!(target.get("mag").is_none());
    assert_eq!(options.curated, before.curated);
    assert_eq!(options.wr, before.wr);
    assert_eq!(options.sao, before.sao);
}

#[test]
fn wr_merges_only_a_unique_exact_catalogue_identity_positions_never_create_a_match() {
    let hyg =
        json!({"id": "HIP 1", "name": "Example", "hd": 164_270, "ra": 18.2, "dec": -23, "mag": 5});
    let compose_hyg = |hyg: Vec<Value>, wr: Vec<Value>| {
        compose(&StarCatalogInput {
            hyg,
            wr,
            ..StarCatalogInput::default()
        })
    };
    let stars = compose_hyg(vec![hyg.clone()], vec![wr()]);
    assert_eq!(stars.len(), 1);
    let index = create_catalog_search_index(&stars);
    assert_eq!(search_catalog_index(&index, "WR104", 20)[0]["mag"], 5);
    assert_eq!(stars[0]["crossIdSources"], json!(["SIMBAD WR"]));
    assert_eq!(
        compose_hyg(vec![with(&hyg, &json!({"hd": 99}))], vec![wr()]).len(),
        2
    );
    assert_eq!(
        compose_hyg(
            vec![hyg.clone(), with(&hyg, &json!({"id": "HIP 2"}))],
            vec![wr()]
        )
        .len(),
        3
    );
    let second = with(&wr(), &json!({"uid": "simbad-wr:43", "id": "WR 105"}));
    assert_eq!(compose_hyg(vec![hyg], vec![wr(), second]).len(), 3);
    let component = with(
        &wr(),
        &json!({"id": "WR 20-1", "name": "WR 20-1", "aliases": []}),
    );
    let look_alike = json!({"id": "WR 201", "hd": 99});
    assert_eq!(compose_hyg(vec![look_alike], vec![component]).len(), 2);
}

#[test]
fn sao_preserves_multiple_aliases_but_refuses_conflicting_source_and_target_identities() {
    let mut options = StarCatalogInput {
        hyg: vec![
            json!({"id": "HIP 1", "hd": 1}),
            json!({"id": "HIP 2", "hd": 2}),
        ],
        sao: vec![
            json!({"hd": 1, "saos": [10, 11]}),
            json!({"hd": 2, "saos": [10]}),
        ],
        ..StarCatalogInput::default()
    };
    let count = |options: &StarCatalogInput, query: &str| {
        let stars = compose(options);
        search_catalog_index(&create_catalog_search_index(&stars), query, 20).len()
    };
    assert_eq!(count(&options, "SAO10"), 0);
    assert_eq!(count(&options, "SAO11"), 1);
    options.sao[0]["ambiguous"] = json!(true);
    assert_eq!(count(&options, "SAO11"), 0);
}

#[test]
fn rejects_layers_with_non_object_records() {
    let error = compose_star_catalog(&StarCatalogInput {
        hyg: vec![json!(null)],
        ..StarCatalogInput::default()
    })
    .unwrap_err();
    assert!(error.to_string().contains("hyg[0] must be a star record"));
}

#[test]
fn shipped_stellar_layers_preserve_existing_hip_proper_name_and_generic_dso_lookup() {
    let (hyg, sao, wr_data, dso) = require_data!(
        "hyg-star-catalog",
        "sao-star-crossids",
        "wr-star-catalog",
        "dso-catalog"
    );
    let list = |value: &Value, key: &str| value[key].as_array().unwrap().clone();
    let stars = compose(&StarCatalogInput {
        curated: common::fixture("curated-star-data.json")
            .as_array()
            .unwrap()
            .clone(),
        hyg: list(&hyg, "stars"),
        curated_cross_ids: list(&hyg, "curatedCrossIds"),
        hyg_search: list(&hyg, "searchStars"),
        sao: list(&sao, "crossIds"),
        wr: list(&wr_data, "stars"),
    });
    assert_eq!(names(&stars, "Sirius")[0], "Sirius");
    let first_hip = hyg["stars"]
        .as_array()
        .unwrap()
        .iter()
        .find(|star| star["id"].as_str().is_some_and(|id| id.starts_with("HIP ")))
        .unwrap();
    let hip = first_hip["id"].as_str().unwrap();
    let index = create_catalog_search_index(&stars);
    assert_eq!(
        search_catalog_index(&index, &hip.replace(' ', ""), 20)[0]["id"],
        hip
    );
    let mut everything = stars;
    everything.extend(list(&dso, "objects"));
    let index = create_catalog_search_index(&everything);
    for query in ["M31", "M 31", "NGC224", "NGC 224"] {
        assert!(
            !search_catalog_index(&index, query, 20).is_empty(),
            "{query}"
        );
    }
    assert_eq!(sao["meta"]["objectCount"], list(&sao, "crossIds").len());
    assert_eq!(
        wr_data["meta"]["objectCount"],
        list(&wr_data, "stars").len()
    );
}
