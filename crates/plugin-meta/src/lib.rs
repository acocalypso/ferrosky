// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Plugin metadata for Ferrosky: the `plugin.toml` manifest, the catalogue file formats and the
//! verification and unpacking of release archives.
//!
//! The crate has no async runtime. It only reads files with `std::fs` (and writes while
//! unpacking an archive).
//!
//! # File formats
//!
//! All field names are camelCase in TOML and JSON alike. Unknown fields are ignored, so later waves can add optional fields.
//!
//! ## `plugin.toml`
//!
//! ```toml
//! id = "lucky-capture"                       # [a-z0-9-]{3,40}; "ferrosky-" prefix is official only
//! name = "Lucky Capture"
//! version = "0.1.0"                          # semver
//! license = "MPL-2.0"                        # SPDX expression
//! authors = ["Jane Doe <jane@example.org>"]
//! repository = "https://github.com/jane/lucky-capture"
//! ferrosky = ">=0.1, <0.2"                   # semver range of supported daemons
//! protocol = 1                               # plugin protocol version
//! scope = "control"                          # read | control | admin
//!
//! # Executable per target triple, relative to the package root.
//! [entry]
//! x86_64-pc-windows-msvc = "bin/lucky-capture.exe"
//! x86_64-unknown-linux-gnu = "bin/lucky-capture"
//! aarch64-unknown-linux-gnu = "bin/lucky-capture"
//! aarch64-apple-darwin = "bin/lucky-capture"
//!
//! [permissions]
//! network = false
//! frameStream = true
//! devices = ["camera", "filterWheel"]        # camera mount focuser filterWheel rotator guider
//!                                            # dome switch weather flatPanel safety
//! routes = [{ path = "/api/v1/captures", scope = "control" }]
//!
//! [[extensions.instructions]]
//! kind = "lucky.record"
//! name = "Record video"
//! description = "Records a SER video of the current target."
//! settings = { type = "object", properties = { seconds = { type = "number", minimum = 1 } } }
//!
//! [[extensions.triggers]]
//! kind = "lucky.seeing"
//! name = "Seeing drops"
//! description = "Fires when the seeing estimate falls below a limit."
//!
//! [extensions.settings]
//! title = "Lucky Capture"
//! schema = { type = "object", properties = { outputDir = { type = "string" } } }
//!
//! # Schemas use the subset in the `schema` module. `x-ferrosky-secret = true` marks a write-only
//! # string of the settings section.
//!
//! # A panel lists items that every client draws in its own style, see the `panel` module.
//! [[extensions.panels]]
//! id = "main"
//! title = "Lucky Capture"
//! placement = "toolsPage"                    # or rigTab, imagingSide
//! items = [
//!   { type = "value", label = "Seeing", unit = "arcsec", decimals = 1, source = { route = "/status", pointer = "/seeing" } },
//!   { type = "button", label = "Stop", route = "/stop", confirm = "Stop the recording?" },
//! ]
//! ```
//!
//! ## `plugins/<id>.toml` (catalogue entry)
//!
//! ```toml
//! id = "lucky-capture"
//! repository = "https://github.com/jane/lucky-capture"
//! owner = "jane"                             # GitHub handle
//! description = "Lossless planetary video capture."
//! categories = ["capture", "planetary"]
//! license = "MPL-2.0"
//! publicKey = "RWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3"  # minisign, base64
//! official = false
//!
//! [[releases]]
//! version = "0.1.0"
//! ferrosky = ">=0.1, <0.2"
//! protocol = 1
//!
//! [[releases.assets]]
//! target = "x86_64-pc-windows-msvc"
//! url = "https://github.com/jane/lucky-capture/releases/download/v0.1.0/lucky-capture-0.1.0-x86_64-pc-windows-msvc.zip"
//! sha256 = "0000000000000000000000000000000000000000000000000000000000000000"
//! size = 1048576
//! ```
//!
//! The archive's minisign signature is the file `<url>.minisig`.
//!
//! ## `index.json` (catalogue index)
//!
//! ```json
//! { "schema": 1, "generatedAt": "2026-12-22T12:00:00Z", "entries": [ /* catalogue entries */ ] }
//! ```

pub mod catalog;
pub mod manifest;
pub mod package;
pub mod panel;
pub mod schema;
mod target;

pub use catalog::{
    CatalogAsset, CatalogEntry, CatalogIndex, CatalogRelease, INDEX_SCHEMA, MAX_ARCHIVE_SIZE,
};
pub use manifest::{
    DEVICE_KINDS, Extensions, InstructionDecl, ManifestError, Permissions, PluginManifest,
    PluginScope, RoutePermission, SettingsSection, TriggerDecl,
};
pub use package::{
    PackageError, PackageExpectation, VerifiedPackage, check_compat, check_public_key, file_sha256,
    read_manifest, unpack, verify_archive, verify_index, verify_signature,
};
pub use target::current_target;

#[cfg(test)]
mod doc_examples {
    use super::{CatalogEntry, PluginManifest};

    /// The `n`th ```` ```toml ```` block of this file's crate documentation.
    fn toml_block(n: usize) -> String {
        let src = include_str!("lib.rs");
        let mut blocks = Vec::new();
        let mut cur: Option<String> = None;
        for line in src.lines() {
            let Some(doc) = line.strip_prefix("//!") else {
                continue;
            };
            let doc = doc.strip_prefix(' ').unwrap_or(doc);
            match (&mut cur, doc.trim_end()) {
                (None, "```toml") => cur = Some(String::new()),
                (Some(_), "```") => blocks.extend(cur.take()),
                (Some(b), _) => {
                    b.push_str(doc);
                    b.push('\n');
                }
                _ => {}
            }
        }
        blocks.swap_remove(n)
    }

    #[test]
    fn documented_manifest_is_valid() {
        PluginManifest::parse_validated(&toml_block(0)).expect("documented plugin.toml");
    }

    #[test]
    fn documented_catalogue_entry_is_valid() {
        let e = CatalogEntry::parse(&toml_block(1)).expect("parse");
        e.validate().expect("documented catalogue entry");
    }
}
