// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! `ferrosky plugin catalog-check|catalog-index`: what the workflows of the catalogue repository
//! run. They work on a checkout and need no daemon.

use super::{secret_key, signature_file};
use anyhow::{Context as _, bail, ensure};
use clap::Args;
use ferrosky_plugin_meta::{
    CatalogAsset, CatalogEntry, CatalogIndex, INDEX_SCHEMA, MAX_ARCHIVE_SIZE, PackageExpectation,
    check_public_key, verify_archive, verify_index,
};
use std::collections::BTreeMap;
use std::fs;
use std::io::{Cursor, Write as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

const MAX_SIGNATURE: u64 = 16 * 1024;

#[derive(Args)]
pub(crate) struct Check {
    /// Checkout of the catalogue with the folder `plugins`.
    dir: PathBuf,
    /// Checkout before the change. Only new releases are downloaded then, and a known plugin has to
    /// keep its repository, its key and its published releases.
    #[arg(long, value_name = "DIR")]
    base: Option<PathBuf>,
    /// Check the files only and download nothing.
    #[arg(long)]
    offline: bool,
}

#[derive(Args)]
pub(crate) struct Index {
    /// Checkout of the catalogue with the folder `plugins`.
    dir: PathBuf,
    /// The index to write; its signature goes to `<FILE>.minisig`.
    #[arg(long, value_name = "FILE", default_value = "index.json")]
    out: PathBuf,
    /// File with the private key of the catalogue (default: its content in `FERROSKY_PLUGIN_KEY`).
    #[arg(long, value_name = "FILE")]
    key: Option<PathBuf>,
}

/// All entries of a checkout by id, each valid on its own.
fn entries(dir: &Path) -> anyhow::Result<BTreeMap<String, CatalogEntry>> {
    let folder = dir.join("plugins");
    let mut found = BTreeMap::new();
    let files = fs::read_dir(&folder).with_context(|| format!("reading {}", folder.display()))?;
    for file in files {
        let path = file?.path();
        if path.file_name().is_some_and(|name| name == ".gitkeep") {
            continue;
        }
        let shown = path.display();
        ensure!(
            path.extension().is_some_and(|end| end == "toml"),
            "{shown} does not belong into the folder plugins"
        );
        let text = fs::read_to_string(&path).with_context(|| format!("reading {shown}"))?;
        let entry = CatalogEntry::parse(&text).with_context(|| format!("reading {shown}"))?;
        entry
            .validate()
            .with_context(|| format!("checking {shown}"))?;
        check_public_key(&entry.public_key).with_context(|| format!("checking {shown}"))?;
        ensure!(
            path.file_stem()
                .is_some_and(|name| name == entry.id.as_str()),
            "{shown} has the id {}; the file must be named {}.toml",
            entry.id,
            entry.id
        );
        found.insert(entry.id.clone(), entry);
    }
    Ok(found)
}

/// An id belongs to its first author, and a published release never changes.
fn check_history(old: &CatalogEntry, new: &CatalogEntry) -> anyhow::Result<()> {
    let id = &new.id;
    ensure!(
        old.repository == new.repository && old.owner == new.owner,
        "{id} belongs to {}; another repository needs another id",
        old.repository
    );
    ensure!(
        old.public_key == new.public_key,
        "{id} has another public key; installed copies would refuse the update"
    );
    for release in &old.releases {
        let version = &release.version;
        // Removing a bad release is allowed.
        if let Some(now) = new.release(version) {
            for asset in &release.assets {
                ensure!(
                    now.asset_for(&asset.target)
                        .is_none_or(|now| now.sha256 == asset.sha256),
                    "{id} {version} for {} was published with another content; raise the version",
                    asset.target
                );
            }
        }
    }
    Ok(())
}

pub(crate) fn check(args: &Check) -> anyhow::Result<String> {
    let new = entries(&args.dir)?;
    let old = match &args.base {
        Some(base) => entries(base)?,
        None => BTreeMap::new(),
    };
    if let Some(id) = old.keys().find(|id| !new.contains_key(*id)) {
        // Otherwise somebody else could take the id, and with it the users of the plugin.
        bail!("plugins/{id}.toml is missing; to withdraw the plugin, remove only its releases");
    }
    let mut wanted = Vec::new();
    for entry in new.values() {
        let before = old.get(&entry.id);
        ensure!(
            before.is_some() || !entry.releases.is_empty(),
            "{} lists no release",
            entry.id
        );
        if let Some(before) = before {
            check_history(before, entry)?;
        }
        for release in &entry.releases {
            for asset in &release.assets {
                let known = before
                    .and_then(|before| before.release(&release.version))
                    .and_then(|release| release.asset_for(&asset.target));
                if known != Some(asset) {
                    wanted.push((entry, release.version.as_str(), asset));
                }
            }
        }
    }
    if !args.offline {
        let temp = tempfile::tempdir()?;
        let http = reqwest::Client::builder()
            .user_agent("ferrosky-plugin-catalog")
            .timeout(Duration::from_secs(600))
            .build()?;
        for (entry, version, asset) in &wanted {
            crate::daemon::block_on(check_asset(&http, temp.path(), entry, version, asset))
                .with_context(|| format!("checking {}", asset.url))?;
            eprintln!("{} {version} for {} is fine", entry.id, asset.target);
        }
    }
    Ok(format!(
        "{} plugins are fine, {} new packages {}",
        new.len(),
        wanted.len(),
        if args.offline {
            "not downloaded"
        } else {
            "checked"
        }
    ))
}

async fn check_asset(
    http: &reqwest::Client,
    folder: &Path,
    entry: &CatalogEntry,
    version: &str,
    asset: &CatalogAsset,
) -> anyhow::Result<()> {
    let archive = folder.join("archive");
    let size = download(http, &asset.url, &archive, MAX_ARCHIVE_SIZE).await?;
    ensure!(
        size == asset.size,
        "it has {size} bytes, not {}",
        asset.size
    );
    let signature = format!("{}.minisig", asset.url);
    download(http, &signature, &signature_file(&archive), MAX_SIGNATURE)
        .await
        .context("its signature")?;
    let expectation = PackageExpectation {
        target: &asset.target,
        id: Some(&entry.id),
        version: Some(version),
        official: entry.official,
    };
    let package = verify_archive(&archive, &asset.sha256, &entry.public_key, &expectation)?;
    let manifest = package.manifest;
    let release = entry.release(version).context("no such release")?;
    for (what, listed, packed) in [
        ("licence", &entry.license, &manifest.license),
        ("repository", &entry.repository, &manifest.repository),
        ("Ferrosky range", &release.ferrosky, &manifest.ferrosky),
    ] {
        ensure!(
            listed.trim_end_matches('/') == packed.trim_end_matches('/'),
            "the {what} is {listed} in the catalogue and {packed} in the package"
        );
    }
    ensure!(
        release.protocol == manifest.protocol,
        "the protocol differs from the package"
    );
    Ok(())
}

async fn download(
    http: &reqwest::Client,
    url: &str,
    file: &Path,
    most: u64,
) -> anyhow::Result<u64> {
    let mut answer = http.get(url).send().await?.error_for_status()?;
    let mut out = fs::File::create(file)?;
    let mut size = 0;
    while let Some(part) = answer.chunk().await? {
        size += part.len() as u64;
        if size > most {
            bail!("larger than {most} bytes");
        }
        out.write_all(&part)?;
    }
    Ok(size)
}

pub(crate) fn index(args: &Index) -> anyhow::Result<String> {
    let mut entries = entries(&args.dir)?;
    // Withdrawn plugins.
    entries.retain(|_, entry| !entry.releases.is_empty());
    let index = CatalogIndex {
        schema: INDEX_SCHEMA,
        generated_at: jiff::Timestamp::now()
            .strftime("%Y-%m-%dT%H:%M:%SZ")
            .to_string(),
        entries: entries.into_values().collect(),
    };
    index.validate()?;
    let text = serde_json::to_string(&index)?;
    let secret = secret_key(args.key.as_deref())?;
    let name = args.out.file_name().unwrap_or_default().to_string_lossy();
    let signature = minisign::sign(None, &secret, Cursor::new(&text), Some(&name), None)?;
    let signature = signature.into_string();
    // As the daemon will do it.
    let public = minisign::PublicKey::from_secret_key(&secret)?.to_base64();
    verify_index(text.as_bytes(), &signature, &public)?;
    let file = signature_file(&args.out);
    fs::write(&args.out, &text).with_context(|| format!("writing {}", args.out.display()))?;
    fs::write(&file, signature).with_context(|| format!("writing {}", file.display()))?;
    Ok(format!(
        "Wrote {} with {} plugins, signed with {public}",
        args.out.display(),
        index.entries.len()
    ))
}

#[cfg(test)]
mod tests;
