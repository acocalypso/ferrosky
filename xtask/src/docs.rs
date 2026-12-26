// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Export the same API documents and UI that the daemon serves.

use std::{fs, path::Path};

use ferrosky_api::docs::{REFERENCE_ASSETS, asyncapi, openapi, reference_html};

/// Write the `OpenAPI`, `AsyncAPI` and rendered reference bundle under `target/api-docs`.
pub fn run() -> Result<(), String> {
    let dir = crate::headers::workspace_root()?.join("target/api-docs");
    fs::create_dir_all(&dir).map_err(|err| format!("{}: {err}", dir.display()))?;
    let spec = serde_json::to_string_pretty(&openapi()).map_err(|err| err.to_string())?;
    write(&dir.join("openapi.json"), format!("{spec}\n"))?;
    write_json(&dir.join("asyncapi.json"), &asyncapi())?;
    write(&dir.join("index.html"), reference_html(&spec))?;
    let assets = dir.join("docs-assets");
    fs::create_dir_all(&assets).map_err(|err| format!("{}: {err}", assets.display()))?;
    for &(path, _, bytes) in REFERENCE_ASSETS {
        write(&dir.join(path.trim_start_matches('/')), bytes)?;
    }
    println!("API documentation written to {}", dir.display());
    Ok(())
}

fn write_json(path: &Path, doc: &impl serde::Serialize) -> Result<(), String> {
    let mut json =
        serde_json::to_vec_pretty(doc).map_err(|err| format!("{}: {err}", path.display()))?;
    json.push(b'\n');
    write(path, json)
}

fn write(path: &Path, content: impl AsRef<[u8]>) -> Result<(), String> {
    fs::write(path, content).map_err(|err| format!("{}: {err}", path.display()))
}
