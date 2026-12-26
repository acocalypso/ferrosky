// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! `cargo xtask i18n-status`: how many texts each language still lacks, per area. English is the
//! source. See `docs/TRANSLATING.md`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// An area: its name, the folder with one folder per language, the extension of its files.
struct Area {
    name: &'static str,
    folder: &'static str,
    extension: &'static str,
    /// Only the daemon's error file (`Some(true)`), everything but it (`Some(false)`).
    errors: Option<bool>,
}

const fn area(
    name: &'static str,
    folder: &'static str,
    extension: &'static str,
    errors: Option<bool>,
) -> Area {
    Area {
        name,
        folder,
        extension,
        errors,
    }
}

const DESKTOP: &str = "bins/ferrosky-gui/locales";
const AREAS: [Area; 4] = [
    area("desktop app", DESKTOP, "ftl", Some(false)),
    area("daemon errors", DESKTOP, "ftl", Some(true)),
    area("command line", "bins/ferrosky/locales", "ftl", None),
    area("web interface", "web/src/locales", "json", None),
];

/// The message ids of one catalogue file.
fn ids(path: &Path) -> Result<BTreeSet<String>, String> {
    let text =
        std::fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))?;
    if path.extension().is_some_and(|e| e == "json") {
        let table: BTreeMap<String, serde_json::Value> =
            serde_json::from_str(&text).map_err(|error| format!("{}: {error}", path.display()))?;
        return Ok(table.into_keys().collect());
    }
    Ok(text
        .lines()
        .filter(|line| line.starts_with(|c: char| c.is_ascii_alphabetic()))
        .filter_map(|line| line.split_once('='))
        .map(|(id, _)| id.trim().to_owned())
        .collect())
}

fn entries(folder: &Path) -> Result<Vec<PathBuf>, String> {
    let mut all: Vec<PathBuf> = std::fs::read_dir(folder)
        .map_err(|error| format!("{}: {error}", folder.display()))?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .collect();
    all.sort();
    Ok(all)
}

fn name(path: &Path) -> String {
    path.file_name()
        .map_or_else(String::new, |name| name.to_string_lossy().into_owned())
}

/// Every id of one area in one language, prefixed with its file.
fn texts(folder: &Path, area: &Area) -> Result<BTreeSet<String>, String> {
    let mut all = BTreeSet::new();
    if !folder.is_dir() {
        return Ok(all);
    }
    for path in entries(folder)? {
        let file = name(&path);
        let wanted = path.extension().is_some_and(|e| e == area.extension)
            && area
                .errors
                .is_none_or(|only| only == (file == "errors.ftl"));
        if wanted {
            all.extend(ids(&path)?.into_iter().map(|id| format!("{file}: {id}")));
        }
    }
    Ok(all)
}

pub(crate) fn run() -> Result<(), String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut languages = BTreeSet::new();
    for area in &AREAS {
        let folders = entries(&root.join(area.folder))?;
        languages.extend(folders.iter().filter(|p| p.is_dir()).map(|p| name(p)));
    }
    languages.remove("en");
    for language in languages {
        println!("{language}");
        for area in &AREAS {
            let folder = root.join(area.folder);
            let english = texts(&folder.join("en"), area)?;
            let translated = texts(&folder.join(&language), area)?;
            let missing: Vec<&String> = english.difference(&translated).collect();
            println!(
                "  {:<14} {:>5} of {} missing",
                area.name,
                missing.len(),
                english.len()
            );
            for id in missing.iter().take(10) {
                println!("      {id}");
            }
        }
    }
    Ok(())
}
