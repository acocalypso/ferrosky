// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Shared loaders for the ported Celestia Atlas tests.
//!
//! The Atlas catalogue data keeps its own licences (CC-BY-SA, `ODbL`, GPL) and is large, so
//! only the MIT-licensed curated star list ships as a fixture. The data-driven tests read
//! the normalized JSON from `$FERROSKY_ATLAS_DIR/data` or `reference/celestia_atlas/data`
//! and report a skip when that checkout is absent.

#![allow(dead_code)]

pub mod perf;

use std::path::PathBuf;

use serde_json::Value;

fn atlas_root() -> PathBuf {
    std::env::var_os("FERROSKY_ATLAS_DIR").map_or_else(
        || PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../reference/celestia_atlas"),
        PathBuf::from,
    )
}

/// A committed fixture under `tests/fixtures`.
pub fn fixture(name: &str) -> Value {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    let text = std::fs::read_to_string(&path).expect("fixture is readable");
    serde_json::from_str(&text).expect("fixture is JSON")
}

/// A normalized Atlas dataset (`data/<name>.json`), or `None` when the checkout is absent.
pub fn atlas_data(name: &str) -> Option<Value> {
    let path = atlas_root().join("data").join(format!("{name}.json"));
    let Ok(text) = std::fs::read_to_string(&path) else {
        eprintln!("SKIP: {} is not available", path.display());
        return None;
    };
    Some(serde_json::from_str(&text).expect("Atlas data is valid JSON"))
}

/// Load datasets or return from the test when any is missing.
#[macro_export]
macro_rules! require_data {
    ($($name:literal),+ $(,)?) => {
        ($(match $crate::common::atlas_data($name) { Some(data) => data, None => return },)+)
    };
}
