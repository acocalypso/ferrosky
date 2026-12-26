// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Pack building and the realistic query mix shared by the benchmark and the measurement test.

#![allow(dead_code)]

use std::path::{Path, PathBuf};

use ferrosky_catalog::{PackManifest, build_pack};

/// Every Atlas dataset the daemon can load, as `(pack id, data file)`.
pub const ALL_PACKS: &[(&str, &str)] = &[
    ("dso", "dso-viewer-catalog"),
    ("hyg", "hyg-star-catalog"),
    ("gcvs", "gcvs-variable-stars"),
    ("comets", "comets"),
    ("abell-pn", "abell-pn-catalog"),
    ("sao", "sao-star-crossids"),
    ("wr", "wr-star-catalog"),
    ("stellarium", "stellarium-dso-supplement"),
    ("western-constellations", "western-constellations"),
];

/// The Atlas `data` directory, if a checkout is available.
pub fn atlas_data_dir() -> Option<PathBuf> {
    let root = std::env::var_os("FERROSKY_ATLAS_DIR").map_or_else(
        || PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../reference/celestia_atlas"),
        PathBuf::from,
    );
    let data = root.join("data");
    data.join("hyg-star-catalog.json").exists().then_some(data)
}

/// Build all packs into `target` (skipping ones already present) and return how many exist.
pub fn build_all_packs(target: &Path) -> Option<usize> {
    let complete = ALL_PACKS
        .iter()
        .all(|(id, _)| target.join(format!("{id}.fskpack")).exists());
    if complete {
        // Prebuilt packs (e.g. `cargo xtask catalog-packs --flat` copied to a Pi).
        return Some(ALL_PACKS.len());
    }
    let data = atlas_data_dir()?;
    std::fs::create_dir_all(target).ok()?;
    for (id, file) in ALL_PACKS {
        let path = target.join(format!("{id}.fskpack"));
        if path.exists() {
            continue;
        }
        let manifest = PackManifest {
            id: (*id).to_owned(),
            ..PackManifest::default()
        };
        build_pack(&data.join(format!("{file}.json")), &path, &manifest).ok()?;
    }
    Some(ALL_PACKS.len())
}

/// `FERROSKY_PACK_DIR` (prebuilt packs), else a scratch directory under the build target that
/// survives between runs.
pub fn cached_pack_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("FERROSKY_PACK_DIR") {
        return PathBuf::from(dir);
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target")
        .join("catalog-perf-packs")
}

/// Designations, names, partial typing and misses, as typed into a target search box.
pub fn query_mix() -> Vec<&'static str> {
    vec![
        // exact designations across the identifier families
        "M31",
        "M 42",
        "NGC 7000",
        "NGC224",
        "IC 434",
        "HD 48915",
        "HIP 32349",
        "SAO 151881",
        "GCVS 219015",
        "WR 104",
        "Abell 39",
        "Sh2-101",
        "LDN 1641",
        "B33",
        "RR Lyr",
        "V663 Car",
        // common names
        "Andromeda",
        "Orion Nebula",
        "Pleiades",
        "Sirius",
        "Betelgeuse",
        "Mira",
        "Horsehead",
        "Rosette",
        "Crab",
        "North America",
        "Whirlpool",
        // partial typing, short prefixes match many records
        "M3",
        "NGC 70",
        "And",
        "Orio",
        "Alp",
        "rr ly",
        "V66",
        "hd 4",
        "sao 15",
        "c",
        "m",
        // substring and miss paths scan every key
        "nebula",
        "galaxy",
        "cluster",
        "ring",
        "xyzzy",
        "qq77",
        "zeta 9",
    ]
}

/// The `p`-th percentile (0..=1) of a sorted slice.
pub fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let index = ((sorted.len() as f64 * p).ceil() as usize).clamp(1, sorted.len()) - 1;
    sorted[index]
}
