// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Package acquisition for install and update jobs: catalogue release selection, capped
//! downloads, and verification against the catalogue or an uploader's key.

use std::path::{Path, PathBuf};

use ferrosky_core::CancellationToken;
use ferrosky_plugin_meta::{
    CatalogAsset, CatalogEntry, CatalogIndex, MAX_ARCHIVE_SIZE, PackageError, PackageExpectation,
    VerifiedPackage, check_compat, current_target, file_sha256, read_manifest, verify_archive,
};
use ferrosky_proto::plugin::PLUGIN_PROTOCOL;
use semver::{Version, VersionReq};
use tokio::io::AsyncWriteExt;

use super::PluginError;
use super::store::TrustLevel;

/// Largest signature file accepted.
const MAX_SIGNATURE_SIZE: u64 = 16 * 1024;

/// An archive that passed verification, with its trust level.
pub(crate) struct Prepared {
    pub verified: VerifiedPackage,
    pub trust: TrustLevel,
    /// The key that signed it, see [`key_line`].
    pub key: String,
    /// Downloaded files to delete after unpacking.
    pub temp_files: Vec<PathBuf>,
}

impl Drop for Prepared {
    fn drop(&mut self) {
        for f in &self.temp_files {
            let _ = std::fs::remove_file(f);
        }
    }
}

/// The key itself of a public key text, which may be a whole key file with its comment line.
fn key_line(key: &str) -> &str {
    key.lines()
        .map(str::trim)
        .rfind(|line| !line.is_empty())
        .unwrap_or_default()
}

/// The daemon's own version.
pub(crate) fn daemon_version() -> Version {
    Version::parse(env!("CARGO_PKG_VERSION")).unwrap_or_else(|_| Version::new(0, 0, 0))
}

pub(crate) fn release_compatible(
    release: &ferrosky_plugin_meta::CatalogRelease,
    daemon: &Version,
) -> bool {
    let plain = Version::new(daemon.major, daemon.minor, daemon.patch);
    release.protocol == PLUGIN_PROTOCOL
        && VersionReq::parse(&release.ferrosky).is_ok_and(|r| r.matches(&plain))
        && release.assets.iter().any(|a| a.target == current_target())
}

/// Pick a catalogue release: the given version, or the newest compatible one for this daemon
/// and target.
pub(crate) fn select_release<'a>(
    entry: &'a CatalogEntry,
    version: Option<&str>,
) -> Result<(&'a ferrosky_plugin_meta::CatalogRelease, &'a CatalogAsset), PluginError> {
    let daemon = daemon_version();
    let release = match version {
        Some(v) => entry.release(v).ok_or_else(|| {
            PluginError::Unknown(format!("{} has no release {v} in the catalogue", entry.id))
        })?,
        None => entry
            .releases
            .iter()
            .filter(|r| release_compatible(r, &daemon))
            .filter_map(|r| Version::parse(&r.version).ok().map(|v| (v, r)))
            .max_by(|a, b| a.0.cmp(&b.0))
            .map(|(_, r)| r)
            .ok_or_else(|| {
                PluginError::Incompatible(format!(
                    "{} has no release for Ferrosky {daemon} on {}",
                    entry.id,
                    current_target()
                ))
            })?,
    };
    let asset = release.asset_for(current_target()).ok_or_else(|| {
        PluginError::Incompatible(format!(
            "{} {} has no archive for {}",
            entry.id,
            release.version,
            current_target()
        ))
    })?;
    Ok((release, asset))
}

/// Download `url` to `dest` (through `<dest>.part`), refusing more than `max` bytes. No resume.
pub(crate) async fn download(
    http: &reqwest::Client,
    url: &str,
    dest: &Path,
    max: u64,
    cancel: &CancellationToken,
) -> Result<u64, PluginError> {
    let fail = |e: String| PluginError::Download(format!("{url}: {e}"));
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err(fail("only http(s) URLs are allowed".into()));
    }
    let mut resp = tokio::select! {
        r = http.get(url).send() => r.map_err(|e| fail(e.to_string()))?,
        () = cancel.cancelled() => return Err(PluginError::Cancelled),
    };
    if !resp.status().is_success() {
        return Err(fail(format!("HTTP {}", resp.status())));
    }
    if resp.content_length().is_some_and(|n| n > max) {
        return Err(fail(format!("larger than {max} bytes")));
    }
    if let Some(parent) = dest.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| PluginError::Io(e.to_string()))?;
    }
    let mut part = dest.as_os_str().to_owned();
    part.push(".part");
    let part = PathBuf::from(part);
    let result = async {
        let mut file = tokio::fs::File::create(&part)
            .await
            .map_err(|e| PluginError::Io(e.to_string()))?;
        let mut total = 0u64;
        loop {
            let chunk = tokio::select! {
                c = resp.chunk() => c.map_err(|e| fail(e.to_string()))?,
                () = cancel.cancelled() => return Err(PluginError::Cancelled),
            };
            let Some(chunk) = chunk else { break };
            total += chunk.len() as u64;
            if total > max {
                return Err(fail(format!("larger than {max} bytes")));
            }
            file.write_all(&chunk)
                .await
                .map_err(|e| PluginError::Io(e.to_string()))?;
        }
        file.flush()
            .await
            .map_err(|e| PluginError::Io(e.to_string()))?;
        drop(file);
        tokio::fs::rename(&part, dest)
            .await
            .map_err(|e| PluginError::Io(e.to_string()))?;
        Ok(total)
    }
    .await;
    if result.is_err() {
        let _ = tokio::fs::remove_file(&part).await;
    }
    result
}

/// Download and verify a catalogue release.
pub(crate) async fn prepare_catalog(
    http: &reqwest::Client,
    downloads: &Path,
    entry: &CatalogEntry,
    version: Option<&str>,
    cancel: &CancellationToken,
) -> Result<Prepared, PluginError> {
    let (release, asset) = select_release(entry, version)?;
    let name = format!(
        "{}-{}-{}.{}",
        entry.id,
        release.version,
        uuid::Uuid::new_v4().simple(),
        "archive"
    );
    let archive = downloads.join(&name);
    let sig = downloads.join(format!("{name}.minisig"));
    let mut prepared_files = vec![archive.clone(), sig.clone()];
    let res = async {
        download(http, &asset.url, &archive, MAX_ARCHIVE_SIZE, cancel).await?;
        download(
            http,
            &format!("{}.minisig", asset.url),
            &sig,
            MAX_SIGNATURE_SIZE,
            cancel,
        )
        .await?;
        Ok::<(), PluginError>(())
    }
    .await;
    if let Err(e) = res {
        for f in &prepared_files {
            let _ = tokio::fs::remove_file(f).await;
        }
        return Err(e);
    }
    let entry = entry.clone();
    let release_version = release.version.clone();
    let sha = asset.sha256.clone();
    let path = archive.clone();
    let verified = tokio::task::spawn_blocking(move || {
        let expect = PackageExpectation {
            target: current_target(),
            id: Some(&entry.id),
            version: Some(&release_version),
            official: entry.official,
        };
        let v = verify_archive(&path, &sha, &entry.public_key, &expect)?;
        check_compat(&v.manifest, &daemon_version(), PLUGIN_PROTOCOL)?;
        Ok::<_, PackageError>((v, entry))
    })
    .await
    .map_err(|e| PluginError::Io(e.to_string()))?;
    match verified {
        Ok((verified, entry)) => Ok(Prepared {
            verified,
            key: key_line(&entry.public_key).to_owned(),
            trust: if entry.official {
                TrustLevel::Official
            } else {
                TrustLevel::Catalog
            },
            temp_files: std::mem::take(&mut prepared_files),
        }),
        Err(e) => {
            for f in &prepared_files {
                let _ = tokio::fs::remove_file(f).await;
            }
            Err(e.into())
        }
    }
}

/// Verify an uploaded archive (blocking). A listed id is checked against the catalogue key (and
/// the listed sha256 when this version is listed); an unlisted id needs the author's key from
/// the uploader. `installed_key` signed the installed version of an update: without a catalogue
/// entry only that key is accepted, and the uploader need not give it again.
pub(crate) fn prepare_archive(
    path: &Path,
    public_key: Option<&str>,
    installed_key: Option<&str>,
    catalog: Option<&CatalogIndex>,
) -> Result<Prepared, PluginError> {
    let peek = read_manifest(path)?;
    let sha_actual = file_sha256(path)?;
    let listed = catalog.and_then(|c| c.entry(&peek.id));
    let (key, sha, expect_id, expect_version, official, trust) = if let Some(entry) = listed {
        let asset = entry
            .release(&peek.version)
            .and_then(|r| r.asset_for(current_target()));
        let (sha, trust) = match asset {
            Some(a) => (
                a.sha256.clone(),
                if entry.official {
                    TrustLevel::Official
                } else {
                    TrustLevel::Catalog
                },
            ),
            None => (sha_actual, TrustLevel::Unlisted),
        };
        (
            entry.public_key.clone(),
            sha,
            Some(entry.id.clone()),
            Some(peek.version.clone()),
            entry.official,
            trust,
        )
    } else {
        if let (Some(given), Some(installed)) = (public_key, installed_key)
            && key_line(given) != key_line(installed)
        {
            return Err(PluginError::SignatureInvalid(format!(
                "{} was installed with another author key; remove it first if the new key is right",
                peek.id
            )));
        }
        let key = installed_key.or(public_key).ok_or_else(|| {
            PluginError::SignatureInvalid(format!(
                "{} is not in the catalogue; an uploaded archive needs the author's public key",
                peek.id
            ))
        })?;
        (
            key.to_owned(),
            sha_actual,
            None,
            None,
            false,
            TrustLevel::Unlisted,
        )
    };
    let expect = PackageExpectation {
        target: current_target(),
        id: expect_id.as_deref(),
        version: expect_version.as_deref(),
        official,
    };
    let verified = verify_archive(path, &sha, &key, &expect)?;
    check_compat(&verified.manifest, &daemon_version(), PLUGIN_PROTOCOL)?;
    Ok(Prepared {
        verified,
        trust,
        key: key_line(&key).to_owned(),
        temp_files: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrosky_plugin_meta::CatalogRelease;

    fn entry(releases: &[(&str, &str, u32)]) -> CatalogEntry {
        CatalogEntry {
            id: "demo-plugin".into(),
            repository: "https://example.org/demo".into(),
            owner: "demo".into(),
            description: String::new(),
            categories: Vec::new(),
            license: "MIT".into(),
            public_key: String::new(),
            official: false,
            releases: releases
                .iter()
                .map(|(v, range, protocol)| CatalogRelease {
                    version: (*v).into(),
                    ferrosky: (*range).into(),
                    protocol: *protocol,
                    assets: vec![CatalogAsset {
                        target: current_target().into(),
                        url: "https://example.org/a.tar.gz".into(),
                        sha256: "0".repeat(64),
                        size: 1,
                    }],
                })
                .collect(),
        }
    }

    #[test]
    fn newest_compatible_release_wins() {
        let d = daemon_version();
        let ok = format!(">={}.{}, <{}.{}", d.major, d.minor, d.major, d.minor + 1);
        let e = entry(&[
            ("1.0.0", &ok, PLUGIN_PROTOCOL),
            ("1.2.0", &ok, PLUGIN_PROTOCOL),
            ("2.0.0", ">=99.0", PLUGIN_PROTOCOL),
            ("1.5.0", &ok, PLUGIN_PROTOCOL + 1),
        ]);
        let (r, _) = select_release(&e, None).unwrap();
        assert_eq!(r.version, "1.2.0");
        let (r, _) = select_release(&e, Some("1.0.0")).unwrap();
        assert_eq!(r.version, "1.0.0");
        assert!(matches!(
            select_release(&e, Some("9.9.9")),
            Err(PluginError::Unknown(_))
        ));
        let none = entry(&[("2.0.0", ">=99.0", PLUGIN_PROTOCOL)]);
        assert!(matches!(
            select_release(&none, None),
            Err(PluginError::Incompatible(_))
        ));
    }
}
