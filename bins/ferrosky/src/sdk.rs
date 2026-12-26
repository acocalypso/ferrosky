// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Staged downloads of vendor SDK archives.

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, bail};
use clap::Args;
use reqwest::Url;
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;

const MAX_ARCHIVE_BYTES: u64 = 1024 * 1024 * 1024;

#[derive(Args)]
pub(super) struct Fetch {
    /// HTTPS release archive published by the SDK vendor.
    #[arg(long, value_parser = source)]
    url: Url,
    /// Expected SHA-256 digest from a trusted release record.
    #[arg(long, value_parser = checksum)]
    sha256: [u8; 32],
    /// New archive file to create after verification.
    #[arg(long)]
    output: PathBuf,
}

fn source(value: &str) -> Result<Url, String> {
    let url = Url::parse(value).map_err(|error| error.to_string())?;
    if url.scheme() != "https"
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err("SDK archives require an HTTPS URL without credentials or fragments".into());
    }
    Ok(url)
}

fn checksum(value: &str) -> Result<[u8; 32], String> {
    if value.len() != 64 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err("SHA-256 must contain exactly 64 hexadecimal digits".into());
    }
    let mut expected = [0; 32];
    for (index, byte) in expected.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&value[index * 2..index * 2 + 2], 16)
            .map_err(|error| error.to_string())?;
    }
    Ok(expected)
}

pub(super) fn fetch(args: &Fetch) -> anyhow::Result<String> {
    let parent = args
        .output
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| std::path::Path::new("."));
    if args.output.try_exists()? {
        bail!("output already exists");
    }
    let staged = tempfile::Builder::new()
        .prefix(".ferrosky-sdk-")
        .suffix(".part")
        .tempfile_in(parent)?;
    let file = staged.reopen()?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(download(args, tokio::fs::File::from_std(file)))?;
    staged
        .persist_noclobber(&args.output)
        .context("publishing verified SDK archive")?;
    Ok(format!(
        "Saved verified SDK archive to {}",
        args.output.display()
    ))
}

async fn download(args: &Fetch, mut output: tokio::fs::File) -> anyhow::Result<()> {
    let client = reqwest::Client::builder()
        .https_only(true)
        .timeout(Duration::from_secs(300))
        .redirect(reqwest::redirect::Policy::limited(5))
        .build()?;
    let mut response = client
        .get(args.url.clone())
        .send()
        .await
        .map_err(reqwest::Error::without_url)?
        .error_for_status()
        .map_err(reqwest::Error::without_url)?;
    check_size(response.content_length().unwrap_or_default())?;
    let mut hash = Sha256::new();
    let mut bytes = 0_u64;
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(reqwest::Error::without_url)?
    {
        bytes = bytes.saturating_add(chunk.len() as u64);
        check_size(bytes)?;
        hash.update(&chunk);
        output.write_all(&chunk).await?;
    }
    verify(hash, args.sha256)?;
    output.flush().await?;
    output.sync_all().await?;
    Ok(())
}

fn check_size(bytes: u64) -> anyhow::Result<()> {
    if bytes > MAX_ARCHIVE_BYTES {
        bail!("SDK archive exceeds the supported file size");
    }
    Ok(())
}

fn verify(hash: Sha256, expected: [u8; 32]) -> anyhow::Result<()> {
    let actual: [u8; 32] = hash.finalize().into();
    if actual != expected {
        bail!("SDK archive failed SHA-256 verification");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_source_and_checksum_without_downloading() {
        assert!(source("https://example.com/sdk.zip").is_ok());
        for bad in [
            "http://example.com/sdk.zip",
            "file:///tmp/sdk.zip",
            "https://user@example.com/sdk.zip#v",
        ] {
            assert!(source(bad).is_err());
        }
        assert!(checksum("invalid").is_err());
        let digest =
            checksum("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad").unwrap();
        let mut hash = Sha256::new();
        hash.update(b"abc");
        assert!(verify(hash.clone(), digest).is_ok());
        assert!(verify(hash, [0; 32]).is_err());
        assert!(check_size(MAX_ARCHIVE_BYTES + 1).is_err());
    }
}
