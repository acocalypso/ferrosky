// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Pack interoperability between the normalized JSON builder and the runtime index.

use std::fs;

use ferrosky_catalog::{Catalog, Cone, Filters, PackManifest, SkyBox, build_pack};
use serde_json::json;

#[test]
fn lookup_ranks_exact_then_prefix_and_substring_and_applies_filters() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("atlas.json");
    fs::write(
        &source,
        json!({
            "meta": {"name":"Example", "license":"CC0-1.0", "attribution":"Test fixtures"},
            "objects":[
                {"uid":"deep:foo", "commonName":"Beyond Galaxíes", "primaryName":"NGC 3", "type":"Galaxy", "coordinates":{"raDeg":350.0,"decDeg":30.0}, "properties":{"constellation":"And"}},
                {"id":"M31", "aliases":["NGC 224", "Messier 31"], "name":"Galáxy", "type":"Galaxy", "raDeg":4.0,"decDeg":30.0,"mag":4.2,"major":24.0,"con":"And"},
                {"id":"NGC 1237", "name":"Galaxy pair", "type":"Galaxy", "raDeg":9,"decDeg":34,"mag":8.1}
            ]
        })
        .to_string(),
    )
    .unwrap();
    let expected = build_pack(
        &source,
        &dir.path().join("atlas.fskpack"),
        &PackManifest {
            id: "deep".into(),
            ..PackManifest::default()
        },
    )
    .unwrap();
    assert_eq!(expected.object_count, 3);
    assert_eq!(expected.source_sha256.len(), 64);
    assert!(!expected.local_only);
    let catalog = Catalog::open_dir(dir.path()).unwrap();
    assert_eq!(catalog.packs().next(), Some(&expected));
    let default = Filters::default();
    let find = |query| catalog.search(query, &default, 8).unwrap();
    let matches = find("g a l a x y");
    assert_eq!(
        matches
            .iter()
            .map(|item| item.id.as_str())
            .collect::<Vec<_>>(),
        ["M31", "NGC 1237"]
    );
    assert_eq!(find("ga-lax")[2].id, "NGC 3");
    assert_eq!(catalog.object("messier 0031").unwrap().unwrap().id, "M31");
    assert_eq!(catalog.object("ngc00224").unwrap().unwrap().id, "M31");
    assert_eq!(catalog.object("deep:foo").unwrap().unwrap().id, "NGC 3");
    let selected = catalog
        .query(
            &Filters {
                min_size_arcmin: Some(20.0),
                max_magnitude: Some(5.0),
                cone: Some(Cone {
                    ra_deg: 0.0,
                    dec_deg: 30.0,
                    radius_deg: 6.0,
                }),
                sky_box: Some(SkyBox {
                    min_ra_deg: 345.0,
                    max_ra_deg: 5.0,
                    min_dec_deg: 20.0,
                    max_dec_deg: 40.0,
                }),
                ..Filters::default()
            },
            8,
        )
        .unwrap();
    assert_eq!(selected.len(), 1);
    assert_eq!(selected[0].id, "M31");
    assert_eq!(
        catalog.export("deep").unwrap().unwrap()[0]["uid"],
        "deep:foo"
    );
}

#[test]
fn compact_rows_and_unknown_rights_round_trip_and_truncation_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("variable.json");
    fs::write(&source, r#"{"columns":["gcvsNumber","name","raDeg","decDeg","aliases"],"rows":[["00012","Example variable",33.0,12.0,["HD 155"]]]}"#).unwrap();
    let target = dir.path().join("variable.fskpack");
    let manifest = build_pack(
        &source,
        &target,
        &PackManifest {
            id: "variable".into(),
            ..PackManifest::default()
        },
    )
    .unwrap();
    assert!(manifest.local_only);
    assert_eq!(manifest.license, None);
    let catalog = Catalog::open_dir(dir.path()).unwrap();
    let item = catalog.object("HD155").unwrap().unwrap();
    assert_eq!(item.id, "GCVS 00012");
    assert_eq!(item.object_type, "Variable star");
    drop(catalog);
    let length = fs::metadata(&target).unwrap().len();
    fs::OpenOptions::new()
        .write(true)
        .open(&target)
        .unwrap()
        .set_len(length - 1)
        .unwrap();
    assert!(Catalog::open_dir(dir.path()).is_err());
}
