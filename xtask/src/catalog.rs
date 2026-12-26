// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Build versioned catalogue packs from an existing Celestia Atlas data checkout.
//!
//! Every pack keeps the licence of its data (ARCHITECTURE 1.3). Packs whose licence allows
//! the default bundle are written to the output directory; `ODbL` and GPL packs are optional
//! installs and go to `optional/` so a default install never loads them. Packs with no known
//! licence are marked local-build only.

use ferrosky_catalog::{Distribution, PackManifest, build_pack};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

/// One normalized dataset and the provenance the source file does not carry itself.
struct Dataset {
    id: &'static str,
    source: &'static str,
    name: Option<&'static str>,
    license: Option<&'static str>,
    license_url: Option<&'static str>,
    attribution: Option<&'static str>,
    /// What Ferrosky changed, when it is more than the indexing.
    modifications: Option<&'static str>,
}

const fn dataset(id: &'static str, source: &'static str) -> Dataset {
    Dataset {
        id,
        source,
        name: None,
        license: None,
        license_url: None,
        attribution: None,
        modifications: None,
    }
}

fn datasets() -> Vec<Dataset> {
    vec![
        Dataset {
            name: Some("OpenNGC deep-sky objects (with Messier completion)"),
            license: Some("CC-BY-SA-4.0"),
            license_url: Some("https://creativecommons.org/licenses/by-sa/4.0/"),
            attribution: Some(
                "OpenNGC by Mattia Verga and contributors (CC BY-SA 4.0); Messier 40 from SIMBAD, CDS Strasbourg",
            ),
            modifications: Some(
                "Normalized by Celestia Atlas with Messier completion. Ferrosky added the surface brightness from the full OpenNGC records and indexed the result as a data pack.",
            ),
            ..dataset("dso", "dso-viewer-catalog")
        },
        Dataset {
            attribution: Some(
                "HYG Database by David Nash (Astronomy Nexus); the brightest stars as listed by Celestia Atlas (MIT)",
            ),
            modifications: Some(
                "Selected by Celestia Atlas: stars to magnitude 6.5, with the names, positions and magnitudes of its own list for the brightest ones. Ferrosky joined both lists and indexed the result as a data pack.",
            ),
            ..dataset("hyg", "hyg-star-catalog")
        },
        Dataset {
            name: Some("General Catalogue of Variable Stars 5.1"),
            license: Some("LicenseRef-GCVS-5.1-cleared"),
            license_url: Some("http://www.sai.msu.su/gcvs/gcvs/"),
            attribution: Some(
                "GCVS 5.1, Samus et al. (2017), Astronomy Reports 61, 80-88; cleared for distribution by the Ferrosky project owner on 2026-11-19",
            ),
            ..dataset("gcvs", "gcvs-variable-stars")
        },
        Dataset {
            name: Some("IAU Minor Planet Center comet elements"),
            license: Some("LicenseRef-MPC-CometEls"),
            license_url: Some("https://minorplanetcenter.net/iau/lists/CometResolution.html"),
            attribution: Some(
                "IAU Minor Planet Center, MPC Ephemerides and Orbital Elements (CometEls)",
            ),
            ..dataset("comets", "comets")
        },
        // ODbL (SIMBAD) and GPL-2.0-or-later (Stellarium) data: optional packs.
        dataset("abell-pn", "abell-pn-catalog"),
        dataset("sao", "sao-star-crossids"),
        dataset("wr", "wr-star-catalog"),
        dataset("stellarium", "stellarium-dso-supplement"),
        dataset("western-constellations", "western-constellations"),
    ]
}

/// The deep-sky objects of the viewer catalogue with the surface brightness of the full one, which
/// lists the same objects. The viewer catalogue leaves the value out.
fn with_surface_brightness(sources: &Path) -> Result<Value, String> {
    let read = |name: &str| -> Result<Value, String> {
        let path = sources.join(name);
        let bytes = fs::read(&path).map_err(|error| format!("{}: {error}", path.display()))?;
        serde_json::from_slice(&bytes).map_err(|error| format!("{}: {error}", path.display()))
    };
    let full = read("dso-catalog.json")?;
    let known: HashMap<&str, &Value> = full["objects"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|object| {
            let value = object["properties"].get("surfaceBrightness")?;
            Some((object["primaryName"].as_str()?, value))
        })
        .collect();
    let mut viewer = read("dso-viewer-catalog.json")?;
    let mut added = 0;
    for object in viewer["objects"].as_array_mut().into_iter().flatten() {
        let value = object["id"].as_str().and_then(|id| known.get(id));
        if let Some(value) = value {
            object["properties"] = json!({"surfaceBrightness": value});
            added += 1;
        }
    }
    if added != known.len() || added == 0 {
        return Err(format!(
            "surface brightness fits {added} of {} objects",
            known.len()
        ));
    }
    Ok(viewer)
}

/// The stars of the HYG file with the brightest ones, which it leaves to the list of Celestia Atlas.
fn with_brightest_stars(sources: &Path) -> Result<Value, String> {
    let read = |path: &Path| -> Result<Value, String> {
        let bytes = fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
        serde_json::from_slice(&bytes).map_err(|error| format!("{}: {error}", path.display()))
    };
    let mut hyg = read(&sources.join("hyg-star-catalog.json"))?;
    let list = read(Path::new(
        "crates/catalog/tests/fixtures/curated-star-data.json",
    ))?;
    let ids: HashMap<&str, &Value> = hyg["curatedCrossIds"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| Some((entry["curatedName"].as_str()?, &entry["aliases"])))
        .collect();
    let mut bright = Vec::new();
    for star in list.as_array().into_iter().flatten() {
        let name = star["name"].as_str().unwrap_or_default();
        let known: Vec<&str> = ids
            .get(name)
            .and_then(|aliases| aliases.as_array())
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        let find = |prefix: &str| known.iter().find(|alias| alias.starts_with(prefix));
        let hyg_id = find("HYG ").ok_or_else(|| format!("{name} has no HYG number"))?;
        let mut aliases: Vec<&str> = star["alias"].as_str().into_iter().collect();
        aliases.extend(known.iter().filter(|alias| !alias.starts_with("HYG ")));
        bright.push(json!({
            "id": find("HIP ").unwrap_or(hyg_id),
            "uid": hyg_id.replace("HYG ", "hyg:"),
            "name": name,
            "named": true,
            "ra": star["ra"],
            "dec": star["dec"],
            "mag": star["mag"],
            "bv": star["bv"],
            "con": star["con"],
            "aliases": aliases,
            "catalogSource": "Celestia Atlas",
        }));
    }
    if bright.len() != ids.len() || bright.is_empty() {
        return Err(format!(
            "{} bright stars for {} numbers",
            bright.len(),
            ids.len()
        ));
    }
    if let Some(stars) = hyg["stars"].as_array_mut() {
        stars.extend(bright);
    }
    Ok(hyg)
}

pub fn run(mut args: impl Iterator<Item = String>) -> Result<(), String> {
    let mut sources = PathBuf::from("reference/celestia_atlas/data");
    let mut output = PathBuf::from("target/catalog-packs");
    let mut flat = false;
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--source-dir" => {
                sources = PathBuf::from(args.next().ok_or("missing --source-dir path")?);
            }
            "--out" => {
                output = PathBuf::from(args.next().ok_or("missing --out path")?);
            }
            "--flat" => flat = true,
            _ => {
                return Err(
                    "usage: cargo xtask catalog-packs [--source-dir DIR] [--out DIR] [--flat]\n  \
                     optional (ODbL/GPL) packs go to DIR/optional unless --flat puts every pack in DIR"
                        .into(),
                );
            }
        }
    }
    for set in datasets() {
        let mut source = sources.join(format!("{}.json", set.source));
        let merged = match set.id {
            "dso" => Some(with_surface_brightness(&sources)?),
            "hyg" => Some(with_brightest_stars(&sources)?),
            _ => None,
        };
        if let Some(merged) = &merged {
            fs::create_dir_all(&output).map_err(|error| error.to_string())?;
            source = output.join(format!("{}-source.json", set.id));
            fs::write(&source, merged.to_string()).map_err(|error| error.to_string())?;
        }
        let manifest = PackManifest {
            id: set.id.to_owned(),
            name: set.name.map_or_else(String::new, str::to_owned),
            source: set.source.to_owned(),
            license: set.license.map(str::to_owned),
            license_url: set.license_url.map(str::to_owned),
            attribution: set.attribution.map_or_else(String::new, str::to_owned),
            modifications: set.modifications.map(str::to_owned),
            ..PackManifest::default()
        };
        // The tier depends on the licence in the source metadata, so build to a scratch name
        // first and place the pack by the resulting manifest.
        let staging = output.join(format!("{}.fskpack", set.id));
        let pack = build_pack(&source, &staging, &manifest)
            .map_err(|error| format!("{}: {error}", source.display()))?;
        if merged.is_some() {
            fs::remove_file(&source).map_err(|error| error.to_string())?;
        }
        let directory = if pack.distribution == Distribution::Bundled || flat {
            output.clone()
        } else {
            output.join("optional")
        };
        let path = directory.join(format!("{}.fskpack", set.id));
        if path != staging {
            fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
            fs::rename(&staging, &path).map_err(|error| format!("{}: {error}", path.display()))?;
        }
        let manifest_json =
            serde_json::to_string_pretty(&pack).map_err(|error| error.to_string())?;
        fs::write(path.with_extension("manifest.json"), manifest_json + "\n")
            .map_err(|error| error.to_string())?;
        println!(
            "{}: {} entries, {} ({:?}){}",
            path.display(),
            pack.object_count,
            pack.license.as_deref().unwrap_or("no licence"),
            pack.distribution,
            if pack.local_only {
                ", local build only"
            } else {
                ""
            },
        );
    }
    Ok(())
}
