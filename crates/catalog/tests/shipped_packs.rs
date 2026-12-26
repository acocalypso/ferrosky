// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The packs that ship with Ferrosky hold what the filters need.

use ferrosky_catalog::{Catalog, Filters};
use std::path::Path;

#[test]
fn galaxies_know_their_surface_brightness() {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/catalog");
    let catalog = Catalog::open_dir(&folder).unwrap();
    let andromeda = catalog.object("M31").unwrap().unwrap();
    let value = andromeda.surface_brightness().unwrap();
    assert!((23.0..24.5).contains(&value), "{value}");
    let filters = Filters {
        max_surface_brightness: Some(30.0),
        ..Filters::default()
    };
    assert_eq!(catalog.query(&filters, 20_000).unwrap().len(), 10_267);
}
