// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Catalogue file formats: one `plugins/<id>.toml` entry per plugin and the generated
//! `index.json`. See the [crate documentation](crate) for examples.

use std::collections::BTreeSet;

use semver::Version;
use serde::{Deserialize, Serialize};

use crate::manifest::{ManifestError, check_https, check_id, check_license, check_range, invalid};

/// The `schema` number of the index format this crate reads and writes.
pub const INDEX_SCHEMA: u32 = 1;

/// Largest archive the daemon downloads or accepts (256 MiB).
pub const MAX_ARCHIVE_SIZE: u64 = 256 * 1024 * 1024;

/// One downloadable archive of a release, for one target triple.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CatalogAsset {
    /// Target triple the archive is built for.
    pub target: String,
    /// https URL of the archive (or `http://127.0.0.1:<port>`); the signature is at `<url>.minisig`.
    pub url: String,
    /// Lowercase hex sha256 of the archive.
    pub sha256: String,
    /// Archive size in bytes.
    pub size: u64,
}

/// A released plugin version.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CatalogRelease {
    /// Plugin version (semver).
    pub version: String,
    /// Semver range of Ferrosky versions the release supports.
    pub ferrosky: String,
    /// Plugin protocol version.
    pub protocol: u32,
    /// Archives, one per target.
    pub assets: Vec<CatalogAsset>,
}

/// A catalogue entry (`plugins/<id>.toml`).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CatalogEntry {
    /// Plugin id.
    pub id: String,
    /// Source repository (https URL).
    pub repository: String,
    /// GitHub handle of the plugin's owner.
    pub owner: String,
    /// One-line description.
    pub description: String,
    /// Free-form categories.
    #[serde(default)]
    pub categories: Vec<String>,
    /// SPDX licence expression.
    pub license: String,
    /// The author's minisign public key (base64 line).
    pub public_key: String,
    /// Official plugin (may use the `ferrosky-` prefix and the `admin` scope).
    #[serde(default)]
    pub official: bool,
    /// Releases, in any order.
    #[serde(default)]
    pub releases: Vec<CatalogRelease>,
}

impl CatalogEntry {
    /// Parses a `plugins/<id>.toml` text. Does not validate.
    ///
    /// # Errors
    /// [`ManifestError::Parse`] on malformed text.
    pub fn parse(text: &str) -> Result<Self, ManifestError> {
        toml::from_str(text).map_err(|e| ManifestError::Parse(e.to_string()))
    }

    /// Checks every field of the entry.
    ///
    /// # Errors
    /// The first rule that fails, naming the field.
    pub fn validate(&self) -> Result<(), ManifestError> {
        check_id("id", &self.id, self.official)?;
        check_https("repository", &self.repository)?;
        let handle_ok = (1..=39).contains(&self.owner.len())
            && self
                .owner
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-');
        if !handle_ok {
            return Err(invalid("owner", "must be a GitHub handle"));
        }
        if self.description.trim().is_empty() || self.description.len() > 300 {
            return Err(invalid("description", "must be 1 to 300 characters"));
        }
        for (i, c) in self.categories.iter().enumerate() {
            if c.trim().is_empty() {
                return Err(invalid(format!("categories[{i}]"), "must not be empty"));
            }
        }
        check_license("license", &self.license)?;
        minisign_verify::PublicKey::from_base64(&self.public_key)
            .map_err(|e| invalid("publicKey", format!("not a minisign public key: {e}")))?;
        let mut versions = BTreeSet::new();
        for (i, r) in self.releases.iter().enumerate() {
            let base = format!("releases[{i}]");
            let v = Version::parse(&r.version)
                .map_err(|e| invalid(format!("{base}.version"), e.to_string()))?;
            if !versions.insert(v) {
                return Err(invalid(format!("{base}.version"), "duplicate version"));
            }
            check_range(&format!("{base}.ferrosky"), &r.ferrosky)?;
            if r.protocol == 0 {
                return Err(invalid(format!("{base}.protocol"), "must be at least 1"));
            }
            if r.assets.is_empty() {
                return Err(invalid(
                    format!("{base}.assets"),
                    "needs at least one asset",
                ));
            }
            let mut targets = BTreeSet::new();
            for (j, a) in r.assets.iter().enumerate() {
                let ab = format!("{base}.assets[{j}]");
                if a.target.is_empty() || !targets.insert(a.target.as_str()) {
                    return Err(invalid(format!("{ab}.target"), "empty or duplicate target"));
                }
                check_download(&format!("{ab}.url"), &a.url)?;
                if a.sha256.len() != 64
                    || !a
                        .sha256
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                {
                    return Err(invalid(
                        format!("{ab}.sha256"),
                        "must be 64 lowercase hex digits",
                    ));
                }
                if a.size == 0 || a.size > MAX_ARCHIVE_SIZE {
                    return Err(invalid(
                        format!("{ab}.size"),
                        "must be between 1 byte and 256 MiB",
                    ));
                }
            }
        }
        Ok(())
    }

    /// The release with exactly this version string, if any.
    #[must_use]
    pub fn release(&self, version: &str) -> Option<&CatalogRelease> {
        self.releases.iter().find(|r| r.version == version)
    }
}

impl CatalogRelease {
    /// The asset for a target triple, if the release has one.
    #[must_use]
    pub fn asset_for(&self, target: &str) -> Option<&CatalogAsset> {
        self.assets.iter().find(|a| a.target == target)
    }
}

/// The generated catalogue index (`index.json`).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CatalogIndex {
    /// Format version, currently [`INDEX_SCHEMA`].
    pub schema: u32,
    /// When the index was generated: `YYYY-MM-DDTHH:MM:SSZ`.
    pub generated_at: String,
    /// All catalogue entries.
    pub entries: Vec<CatalogEntry>,
}

impl CatalogIndex {
    /// Parses an `index.json` text. Does not validate.
    ///
    /// # Errors
    /// [`ManifestError::Parse`] on malformed JSON.
    pub fn parse(text: &str) -> Result<Self, ManifestError> {
        serde_json::from_str(text).map_err(|e| ManifestError::Parse(e.to_string()))
    }

    /// Checks the schema number, the timestamp, unique ids and every entry.
    ///
    /// # Errors
    /// The first rule that fails, naming the field.
    pub fn validate(&self) -> Result<(), ManifestError> {
        if self.schema != INDEX_SCHEMA {
            return Err(invalid(
                "schema",
                format!(
                    "unsupported schema {} (expected {INDEX_SCHEMA})",
                    self.schema
                ),
            ));
        }
        if !is_utc_time(&self.generated_at) {
            return Err(invalid(
                "generatedAt",
                "must look like 2026-12-22T20:15:00Z",
            ));
        }
        let mut ids = BTreeSet::new();
        for (i, e) in self.entries.iter().enumerate() {
            e.validate().map_err(|err| match err {
                ManifestError::Invalid { field, reason } => {
                    invalid(format!("entries[{i}].{field}"), reason)
                }
                other @ ManifestError::Parse(_) => other,
            })?;
            if !ids.insert(e.id.as_str()) {
                return Err(invalid(format!("entries[{i}].id"), "duplicate id"));
            }
        }
        Ok(())
    }

    /// Whether this index was made after `other`.
    #[must_use]
    pub fn is_newer_than(&self, other: &Self) -> bool {
        // Both have the same form, so the order of the text is the order of time.
        self.generated_at > other.generated_at
    }

    /// The entry with this id.
    #[must_use]
    pub fn entry(&self, id: &str) -> Option<&CatalogEntry> {
        self.entries.iter().find(|e| e.id == id)
    }
}

/// An https URL, or http on this computer for trying out a catalogue.
fn check_download(field: &str, url: &str) -> Result<(), ManifestError> {
    let local = url
        .strip_prefix("http://127.0.0.1:")
        .map(|rest| format!("https://127.0.0.1:{rest}"));
    check_https(field, local.as_deref().unwrap_or(url))
}

/// `YYYY-MM-DDTHH:MM:SSZ`.
fn is_utc_time(text: &str) -> bool {
    text.len() == 20
        && text.bytes().zip(*b"0000-00-00T00:00:00Z").all(|(c, form)| {
            if form == b'0' {
                c.is_ascii_digit()
            } else {
                c == form
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "RWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3";

    fn text() -> String {
        format!(
            r#"
id = "lucky-capture"
repository = "https://github.com/jane/lucky-capture"
owner = "jane"
description = "Lossless planetary video capture."
categories = ["capture"]
license = "MPL-2.0"
publicKey = "{KEY}"

[[releases]]
version = "0.1.0"
ferrosky = ">=0.1, <0.2"
protocol = 1

[[releases.assets]]
target = "x86_64-pc-windows-msvc"
url = "https://github.com/jane/lucky-capture/releases/download/v0.1.0/a.zip"
sha256 = "{}"
size = 1048576
"#,
            "ab".repeat(32)
        )
    }

    fn entry() -> CatalogEntry {
        CatalogEntry::parse(&text()).expect("parse")
    }

    fn field_of(e: &CatalogEntry) -> String {
        e.validate()
            .expect_err("must fail")
            .field()
            .unwrap_or("")
            .to_owned()
    }

    #[test]
    fn entry_validates_and_round_trips() {
        let e = entry();
        e.validate().expect("valid");
        assert!(!e.official);
        assert!(
            e.release("0.1.0")
                .and_then(|r| r.asset_for("x86_64-pc-windows-msvc"))
                .is_some()
        );
        let t = toml::to_string(&e).expect("toml");
        assert_eq!(CatalogEntry::parse(&t).expect("reparse"), e);
    }

    #[test]
    fn entry_rules() {
        type Case = (&'static str, Box<dyn Fn(&mut CatalogEntry)>);
        let cases: Vec<Case> = vec![
            ("id", Box::new(|e| e.id = "X".into())),
            ("id", Box::new(|e| e.id = "ferrosky-foo".into())),
            ("repository", Box::new(|e| e.repository = "ftp://x".into())),
            ("owner", Box::new(|e| e.owner = "bad owner".into())),
            ("description", Box::new(|e| e.description.clear())),
            (
                "categories[0]",
                Box::new(|e| e.categories = vec![String::new()]),
            ),
            ("license", Box::new(|e| e.license = "(".into())),
            ("publicKey", Box::new(|e| e.public_key = "nope".into())),
            (
                "releases[0].version",
                Box::new(|e| e.releases[0].version = "x".into()),
            ),
            (
                "releases[0].ferrosky",
                Box::new(|e| e.releases[0].ferrosky = "??".into()),
            ),
            (
                "releases[0].protocol",
                Box::new(|e| e.releases[0].protocol = 0),
            ),
            (
                "releases[0].assets",
                Box::new(|e| e.releases[0].assets.clear()),
            ),
            (
                "releases[0].assets[0].url",
                Box::new(|e| e.releases[0].assets[0].url = "http://x".into()),
            ),
            (
                "releases[0].assets[0].sha256",
                Box::new(|e| e.releases[0].assets[0].sha256 = "AB".into()),
            ),
            (
                "releases[0].assets[0].size",
                Box::new(|e| e.releases[0].assets[0].size = 0),
            ),
            (
                "releases[0].assets[0].size",
                Box::new(|e| e.releases[0].assets[0].size = u64::MAX),
            ),
            (
                "releases[1].version",
                Box::new(|e| {
                    let r = e.releases[0].clone();
                    e.releases.push(r);
                }),
            ),
            (
                "releases[0].assets[1].target",
                Box::new(|e| {
                    let a = e.releases[0].assets[0].clone();
                    e.releases[0].assets.push(a);
                }),
            ),
        ];
        for (field, f) in cases {
            let mut e = entry();
            f(&mut e);
            assert_eq!(field_of(&e), field);
        }
        let mut e = entry();
        e.id = "ferrosky-foo".into();
        e.official = true;
        e.validate().expect("official prefix");
    }

    #[test]
    fn index_round_trip_and_rules() {
        let idx = CatalogIndex {
            schema: INDEX_SCHEMA,
            generated_at: "2026-12-22T12:00:00Z".into(),
            entries: vec![entry()],
        };
        idx.validate().expect("valid");
        let json = serde_json::to_string(&idx).expect("json");
        assert!(json.contains("\"generatedAt\""));
        assert!(json.contains("\"publicKey\""));
        let back = CatalogIndex::parse(&json).expect("parse");
        assert_eq!(back, idx);
        assert!(back.entry("lucky-capture").is_some());

        let mut bad = idx.clone();
        bad.schema = 2;
        assert_eq!(bad.validate().expect_err("schema").field(), Some("schema"));
        let mut bad = idx.clone();
        bad.entries.push(entry());
        assert_eq!(
            bad.validate().expect_err("dup").field(),
            Some("entries[1].id")
        );
        let mut bad = idx;
        bad.entries[0].owner.clear();
        assert_eq!(
            bad.validate().expect_err("owner").field(),
            Some("entries[0].owner")
        );
        assert!(matches!(
            CatalogIndex::parse("{"),
            Err(ManifestError::Parse(_))
        ));
    }
}
