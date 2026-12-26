// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Pinned portable CLI packages from the Arcsec v0.7.1 release.

use flate2::read::GzDecoder;
use sha2::{Digest, Sha256};
use std::io::{self, Cursor};
use std::path::{Path, PathBuf};
use std::time::Duration;
use std::{env, fs};

struct Package {
    name: &'static str,
    hash: &'static str,
    size: usize,
}

fn package() -> Option<Package> {
    let (name, hash, size) = match (env::consts::OS, env::consts::ARCH) {
        ("windows", "x86_64") => (
            "x86_64-pc-windows-msvc.zip",
            "5412a050cc37895f58fcd7df6db19cfbbeefff6374d6b80de7ffe5190eb050c9",
            3_624_748,
        ),
        ("linux", "aarch64") if cfg!(target_env = "gnu") => (
            "aarch64-unknown-linux-gnu.tar.gz",
            "ca3b7f60c1bbb287c06d68830a298306d4f81cfd51859cc4155f6c718265762f",
            3_967_886,
        ),
        ("linux", "x86_64") if cfg!(target_env = "gnu") => (
            "x86_64-unknown-linux-gnu.tar.gz",
            "9b07c36d7f92054e74ef3eca4088f3a8b1827864523c85134e0a4b7723815ed8",
            4_157_539,
        ),
        ("macos", "aarch64") => (
            "aarch64-apple-darwin.tar.gz",
            "5a257fef036a48a1f1cc20480986624a64cba840a072414532c6e6fc55a94f24",
            3_685_898,
        ),
        _ => return None,
    };
    Some(Package { name, hash, size })
}

pub(super) fn supported() -> bool {
    package().is_some()
}

pub(super) async fn download(config: PathBuf) -> Result<PathBuf, String> {
    let package = package().ok_or("Unsupported Arcsec platform")?;
    let url = format!(
        "https://github.com/cruzzil/arcsec/releases/download/v0.7.1/arcsec-v0.7.1-{}",
        package.name
    );
    let mut response = reqwest::Client::builder()
        .https_only(true)
        .timeout(Duration::from_secs(90))
        .build()
        .map_err(|e| e.to_string())?
        .get(url)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|e| e.without_url().to_string())?;
    let mut bytes = Vec::with_capacity(package.size);
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| e.without_url().to_string())?
    {
        if chunk.len() > package.size - bytes.len() {
            return Err("Arcsec download too large".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    tokio::task::spawn_blocking(move || install(&config, &package, &bytes))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}

fn install(config: &Path, package: &Package, bytes: &[u8]) -> io::Result<PathBuf> {
    if bytes.len() != package.size || hex::encode(Sha256::digest(bytes)) != package.hash {
        return Err(io::Error::other("Arcsec SHA-256 mismatch"));
    }
    let dir = config
        .parent()
        .ok_or_else(|| io::Error::other("Missing config directory"))?
        .join("solvers/arcsec-0.7.1");
    let exe = format!("arcsec{}", env::consts::EXE_SUFFIX);
    let stage = dir.with_added_extension("part");
    if dir.try_exists()? {
        return Err(io::Error::other(format!(
            "{} already exists",
            dir.display()
        )));
    }
    fs::create_dir_all(
        stage
            .parent()
            .ok_or_else(|| io::Error::other("Missing installation folder"))?,
    )?;
    fs::create_dir(&stage)?;
    let result = (|| {
        let files = [exe.as_str(), "LICENSE", "README.md", "CHANGELOG.md"];
        if let Some(prefix) = package.name.strip_suffix(".zip") {
            let mut archive = zip::ZipArchive::new(Cursor::new(bytes))?;
            for name in files {
                let mut input = archive.by_name(&format!("arcsec-v0.7.1-{prefix}/{name}"))?;
                io::copy(&mut input, &mut fs::File::create_new(stage.join(name))?)?;
            }
        } else {
            let mut archive = tar::Archive::new(GzDecoder::new(bytes));
            for entry in archive.entries()? {
                let mut file = entry?;
                let path = file.path()?;
                if let Some(name) = path.file_name().and_then(|s| s.to_str())
                    && files.contains(&name)
                    && file.header().entry_type().is_file()
                {
                    let mut out = fs::File::create_new(stage.join(name))?;
                    io::copy(&mut file, &mut out)?;
                }
            }
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            fs::set_permissions(stage.join(&exe), fs::Permissions::from_mode(0o755))?;
        }
        if !stage.join("LICENSE").is_file() || !super::detect::program(&stage.join(&exe)) {
            return Err(io::Error::other("Incomplete Arcsec package"));
        }
        fs::rename(&stage, &dir)?;
        Ok(dir.join(exe))
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(&stage);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn corrupted_program_never_gets_installed() {
        let temp = tempfile::tempdir().unwrap();
        let package = Package {
            name: "test",
            size: 3,
            hash: "invalid",
        };
        assert!(install(&temp.path().join("config.toml"), &package, b"bad").is_err());
        assert!(!temp.path().join("solvers").exists());
    }
    #[tokio::test]
    #[ignore = "downloads the pinned Arcsec executable into an isolated folder"]
    async fn real_arcsec_download() {
        let temp = tempfile::tempdir().unwrap();
        let config = temp.path().join("ferroskyd.toml");
        let exe = download(config.clone()).await.unwrap();
        assert!(exe.is_file());
        assert!(exe.with_file_name("LICENSE").is_file());
        assert_eq!(
            super::super::detect::find(&config, &super::super::Draft::default()).arcsec,
            exe.display().to_string()
        );
    }
}
