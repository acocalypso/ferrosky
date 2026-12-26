// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Verification and unpacking of plugin release archives (`.tar.gz` and `.zip`).
//!
//! A release archive has `plugin.toml`, the entry executable for the target and a `LICENSE`
//! file at its root. Its signature is the minisign file `<archive>.minisig` next to it.
//!
//! [`verify_archive`] checks, in this order: the size limit, the sha256, the minisign signature,
//! the layout (no absolute paths, `..`, symlinks, links or devices, at most 1 GiB unpacked, the
//! required files) and that the manifest matches the expected id and version. [`unpack`] then
//! extracts into `<dest>.part` and renames it into place.

use std::fs::{self, File};
use std::io::{self, BufReader, Read, Write};
use std::path::{Component, Path, PathBuf};

use semver::{Version, VersionReq};
use sha2::{Digest, Sha256};

use crate::catalog::{CatalogIndex, MAX_ARCHIVE_SIZE};
use crate::manifest::{ManifestError, PluginManifest};

/// Largest unpacked size of an archive (1 GiB).
pub const MAX_UNPACKED_SIZE: u64 = 1024 * 1024 * 1024;
/// Most entries an archive may hold.
pub const MAX_ENTRIES: usize = 20_000;
/// Largest `plugin.toml` accepted.
const MAX_MANIFEST_SIZE: u64 = 1024 * 1024;

/// Why a package was rejected or could not be unpacked.
#[derive(Debug, thiserror::Error)]
pub enum PackageError {
    /// A file system operation failed.
    #[error("i/o error: {0}")]
    Io(#[from] io::Error),
    /// The archive is larger than 256 MiB.
    #[error("archive is {size} bytes, the limit is {MAX_ARCHIVE_SIZE}")]
    TooLarge {
        /// Actual size.
        size: u64,
    },
    /// The sha256 differs from the expected one.
    #[error("sha256 mismatch: expected {expected}, got {actual}")]
    Sha256Mismatch {
        /// Expected lowercase hex digest.
        expected: String,
        /// Computed lowercase hex digest.
        actual: String,
    },
    /// The `.minisig` file is missing or malformed.
    #[error("signature file unusable: {0}")]
    SignatureFile(String),
    /// The public key is malformed.
    #[error("public key unusable: {0}")]
    PublicKey(String),
    /// The signature does not match the archive and key.
    #[error("signature verification failed: {0}")]
    BadSignature(String),
    /// The file is neither a gzip-compressed tar nor a zip archive.
    #[error("unknown archive format (expected .tar.gz or .zip)")]
    UnknownFormat,
    /// The archive is damaged.
    #[error("damaged archive: {0}")]
    Archive(String),
    /// An entry path is absolute, has `..`, a backslash, a drive or is otherwise unsafe.
    #[error("unsafe path in archive: `{0}`")]
    UnsafePath(String),
    /// An entry is a symlink, hard link, device, FIFO or another non-regular type.
    #[error("forbidden entry type in archive: `{path}` ({kind})")]
    ForbiddenEntry {
        /// Entry path.
        path: String,
        /// What it is.
        kind: String,
    },
    /// The same path appears twice.
    #[error("duplicate entry in archive: `{0}`")]
    DuplicateEntry(String),
    /// The archive unpacks to more than 1 GiB or holds too many entries.
    #[error(
        "archive is too large when unpacked (limit {MAX_UNPACKED_SIZE} bytes, {MAX_ENTRIES} entries)"
    )]
    TooLargeUnpacked,
    /// A required file is missing.
    #[error("required file missing from archive: `{0}`")]
    MissingFile(String),
    /// The manifest has no entry for this target.
    #[error("the manifest has no entry executable for target `{0}`")]
    NoEntryForTarget(String),
    /// `plugin.toml` is invalid.
    #[error("invalid plugin.toml: {0}")]
    Manifest(#[from] ManifestError),
    /// The manifest id is not the expected one.
    #[error("plugin id mismatch: expected `{expected}`, archive has `{actual}`")]
    IdMismatch {
        /// Id from the catalogue.
        expected: String,
        /// Id in `plugin.toml`.
        actual: String,
    },
    /// The manifest version is not the expected one.
    #[error("plugin version mismatch: expected `{expected}`, archive has `{actual}`")]
    VersionMismatch {
        /// Version from the catalogue.
        expected: String,
        /// Version in `plugin.toml`.
        actual: String,
    },
    /// The plugin does not support this Ferrosky version.
    #[error("plugin supports Ferrosky `{range}`, this is {version}")]
    IncompatibleFerrosky {
        /// The manifest's range.
        range: String,
        /// The daemon version.
        version: String,
    },
    /// The plugin speaks another protocol version.
    #[error("plugin speaks protocol {plugin}, this daemon speaks {daemon}")]
    ProtocolMismatch {
        /// Protocol in the manifest.
        plugin: u32,
        /// Protocol of the daemon.
        daemon: u32,
    },
    /// The unpack destination already exists.
    #[error("destination already exists: {0}")]
    DestinationExists(PathBuf),
    /// The archive changed between verification and unpacking.
    #[error("archive changed after verification")]
    ChangedAfterVerify,
}

/// What the caller expects the archive to contain.
#[derive(Clone, Copy, Debug)]
pub struct PackageExpectation<'a> {
    /// Target triple whose entry executable must exist (normally [`crate::current_target`]).
    pub target: &'a str,
    /// Expected plugin id (from the catalogue); `None` for an unlisted upload.
    pub id: Option<&'a str>,
    /// Expected plugin version (from the catalogue); `None` for an unlisted upload.
    pub version: Option<&'a str>,
    /// Official plugin: allows the `ferrosky-` id prefix and the `admin` scope.
    pub official: bool,
}

/// An archive that passed [`verify_archive`].
#[derive(Clone, Debug)]
pub struct VerifiedPackage {
    /// The archive file.
    pub archive: PathBuf,
    /// The validated manifest.
    pub manifest: PluginManifest,
    /// Lowercase hex sha256 of the archive.
    pub sha256: String,
    /// The target the layout was checked for.
    pub target: String,
    /// Total unpacked size in bytes.
    pub unpacked_size: u64,
    format: Format,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Format {
    TarGz,
    Zip,
}

struct EntryInfo {
    path: String,
    is_dir: bool,
    size: u64,
    exec: bool,
}

/// Verifies a release archive. See the [module documentation](self) for the order of checks.
///
/// `public_key` is the author's minisign key, either the base64 line or the two-line key file.
/// The signature is read from `<path>.minisig`.
///
/// # Errors
/// The first failed check, as a [`PackageError`].
pub fn verify_archive(
    path: &Path,
    expected_sha256: &str,
    public_key: &str,
    expect: &PackageExpectation<'_>,
) -> Result<VerifiedPackage, PackageError> {
    let size = fs::metadata(path)?.len();
    if size > MAX_ARCHIVE_SIZE {
        return Err(PackageError::TooLarge { size });
    }
    let key = parse_public_key(public_key)?;
    let sig = read_signature(path)?;

    let mut verifier = key
        .verify_stream(&sig)
        .map_err(|e| PackageError::BadSignature(e.to_string()))?;
    let mut hasher = Sha256::new();
    let mut file = File::open(path)?;
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        verifier.update(&buf[..n]);
    }
    let actual = hex::encode(hasher.finalize());
    if !actual.eq_ignore_ascii_case(expected_sha256.trim()) {
        return Err(PackageError::Sha256Mismatch {
            expected: expected_sha256.trim().to_ascii_lowercase(),
            actual,
        });
    }
    verifier
        .finalize()
        .map_err(|e| PackageError::BadSignature(e.to_string()))?;

    let format = detect_format(path)?;
    let mut manifest_text: Option<Vec<u8>> = None;
    let mut files: Vec<String> = Vec::new();
    let mut total = 0u64;
    walk(path, format, |info, reader| {
        total = total.saturating_add(info.size);
        if total > MAX_UNPACKED_SIZE {
            return Err(PackageError::TooLargeUnpacked);
        }
        if !info.is_dir {
            if info.path == "plugin.toml" {
                if info.size > MAX_MANIFEST_SIZE {
                    return Err(PackageError::Archive("plugin.toml is too large".into()));
                }
                let mut v = Vec::new();
                reader.take(MAX_MANIFEST_SIZE + 1).read_to_end(&mut v)?;
                manifest_text = Some(v);
            }
            files.push(info.path);
        }
        Ok(())
    })?;

    let text = manifest_text.ok_or_else(|| PackageError::MissingFile("plugin.toml".into()))?;
    let text = String::from_utf8(text)
        .map_err(|_| PackageError::Archive("plugin.toml is not UTF-8".into()))?;
    let manifest = PluginManifest::parse(&text)?;
    manifest.validate_for(expect.official)?;

    let entry = manifest
        .entry_for(expect.target)
        .ok_or_else(|| PackageError::NoEntryForTarget(expect.target.to_owned()))?;
    if !files.iter().any(|p| p == entry) {
        return Err(PackageError::MissingFile(entry.to_owned()));
    }
    if !["LICENSE", "LICENSE.md", "LICENSE.txt"]
        .iter()
        .any(|l| files.iter().any(|p| p == l))
    {
        return Err(PackageError::MissingFile("LICENSE".into()));
    }
    if let Some(id) = expect.id
        && manifest.id != id
    {
        return Err(PackageError::IdMismatch {
            expected: id.to_owned(),
            actual: manifest.id.clone(),
        });
    }
    if let Some(version) = expect.version
        && manifest.version != version
    {
        return Err(PackageError::VersionMismatch {
            expected: version.to_owned(),
            actual: manifest.version.clone(),
        });
    }
    Ok(VerifiedPackage {
        archive: path.to_owned(),
        manifest,
        sha256: actual,
        target: expect.target.to_owned(),
        unpacked_size: total,
        format,
    })
}

/// Checks that the plugin supports this daemon.
///
/// Pre-release and build parts of `ferrosky_version` are ignored for the range check, so a
/// `0.1.0-dev` build satisfies `>=0.1, <0.2`.
///
/// # Errors
/// [`PackageError::IncompatibleFerrosky`] or [`PackageError::ProtocolMismatch`].
pub fn check_compat(
    manifest: &PluginManifest,
    ferrosky_version: &Version,
    protocol: u32,
) -> Result<(), PackageError> {
    let req = VersionReq::parse(&manifest.ferrosky)
        .map_err(|e| ManifestError::Parse(format!("ferrosky: {e}")))?;
    let plain = Version::new(
        ferrosky_version.major,
        ferrosky_version.minor,
        ferrosky_version.patch,
    );
    if !req.matches(&plain) {
        return Err(PackageError::IncompatibleFerrosky {
            range: manifest.ferrosky.clone(),
            version: ferrosky_version.to_string(),
        });
    }
    if manifest.protocol != protocol {
        return Err(PackageError::ProtocolMismatch {
            plugin: manifest.protocol,
            daemon: protocol,
        });
    }
    Ok(())
}

/// Reads `plugin.toml` from an archive **without** verifying the archive.
///
/// The daemon uses it only to learn the plugin id of an uploaded archive, so it can look the
/// id up in the catalogue and pick the key for [`verify_archive`]. Never trust the result: the
/// manifest is parsed but not validated, and the archive is neither hashed nor signature-checked.
/// The entry paths are still checked for safety while walking.
///
/// # Errors
/// [`PackageError::TooLarge`], [`PackageError::UnknownFormat`], layout errors,
/// [`PackageError::MissingFile`] or [`PackageError::Manifest`].
pub fn read_manifest(path: &Path) -> Result<PluginManifest, PackageError> {
    let size = fs::metadata(path)?.len();
    if size > MAX_ARCHIVE_SIZE {
        return Err(PackageError::TooLarge { size });
    }
    let format = detect_format(path)?;
    let mut manifest_text: Option<Vec<u8>> = None;
    walk(path, format, |info, reader| {
        if !info.is_dir && info.path == "plugin.toml" {
            if info.size > MAX_MANIFEST_SIZE {
                return Err(PackageError::Archive("plugin.toml is too large".into()));
            }
            let mut v = Vec::new();
            reader.take(MAX_MANIFEST_SIZE + 1).read_to_end(&mut v)?;
            manifest_text = Some(v);
        }
        Ok(())
    })?;
    let text = manifest_text.ok_or_else(|| PackageError::MissingFile("plugin.toml".into()))?;
    let text = String::from_utf8(text)
        .map_err(|_| PackageError::Archive("plugin.toml is not UTF-8".into()))?;
    Ok(PluginManifest::parse(&text)?)
}

/// Lowercase hex sha256 of a file.
///
/// # Errors
/// [`PackageError::Io`] when the file cannot be read.
pub fn file_sha256(path: &Path) -> Result<String, PackageError> {
    sha256_file(path)
}

/// Unpacks a verified package into `dest` (which must not exist): files are written to
/// `<dest>.part`, which is renamed to `dest` when complete. On failure the `.part` directory is
/// removed. Returns `dest`.
///
/// The archive is hashed again first, so a file swapped after verification is rejected.
///
/// # Errors
/// [`PackageError::DestinationExists`], [`PackageError::ChangedAfterVerify`] or any layout/I/O
/// error.
pub fn unpack(verified: &VerifiedPackage, dest: &Path) -> Result<PathBuf, PackageError> {
    if dest.exists() {
        return Err(PackageError::DestinationExists(dest.to_owned()));
    }
    if sha256_file(&verified.archive)? != verified.sha256 {
        return Err(PackageError::ChangedAfterVerify);
    }
    let mut part_name = dest
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "destination has no name"))?
        .to_owned();
    part_name.push(".part");
    let part = dest.with_file_name(part_name);
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    if part.exists() {
        fs::remove_dir_all(&part)?;
    }
    fs::create_dir_all(&part)?;
    let entry = verified
        .manifest
        .entry_for(&verified.target)
        .map(str::to_owned);
    let result = extract(verified, &part, entry.as_deref())
        .and_then(|()| fs::rename(&part, dest).map_err(PackageError::from));
    if let Err(e) = result {
        let _ = fs::remove_dir_all(&part);
        return Err(e);
    }
    Ok(dest.to_owned())
}

fn extract(
    verified: &VerifiedPackage,
    part: &Path,
    entry: Option<&str>,
) -> Result<(), PackageError> {
    let mut written = 0u64;
    walk(&verified.archive, verified.format, |info, reader| {
        let out = part.join(&info.path);
        if info.is_dir {
            fs::create_dir_all(&out)?;
            return Ok(());
        }
        if let Some(parent) = out.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&out)?;
        let remaining = MAX_UNPACKED_SIZE.saturating_sub(written);
        let n = io::copy(&mut reader.take(remaining + 1), &mut f)?;
        written += n;
        if written > MAX_UNPACKED_SIZE {
            return Err(PackageError::TooLargeUnpacked);
        }
        f.flush()?;
        drop(f);
        set_mode(&out, info.exec || entry == Some(info.path.as_str()))?;
        Ok(())
    })
}

#[cfg(unix)]
fn set_mode(path: &Path, exec: bool) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(
        path,
        fs::Permissions::from_mode(if exec { 0o755 } else { 0o644 }),
    )
}

#[cfg(not(unix))]
#[allow(
    clippy::unnecessary_wraps,
    reason = "same signature as the Unix variant"
)]
fn set_mode(_path: &Path, _exec: bool) -> io::Result<()> {
    Ok(())
}

/// Checks the signature of a catalogue index, then its content.
///
/// # Errors
/// [`PackageError::PublicKey`], [`PackageError::SignatureFile`], [`PackageError::BadSignature`] or
/// [`PackageError::Manifest`] for an index that breaks the format.
pub fn verify_index(
    index: &[u8],
    signature: &str,
    public_key: &str,
) -> Result<CatalogIndex, PackageError> {
    verify_signature(index, signature, public_key)?;
    let text = std::str::from_utf8(index)
        .map_err(|_| ManifestError::Parse("the index is not UTF-8".into()))?;
    let index = CatalogIndex::parse(text)?;
    index.validate()?;
    Ok(index)
}

/// Checks the minisign signature of some bytes.
///
/// # Errors
/// The key or the signature file is damaged, or the signature does not match.
pub fn verify_signature(
    bytes: &[u8],
    signature: &str,
    public_key: &str,
) -> Result<(), PackageError> {
    let key = parse_public_key(public_key)?;
    let signature = minisign_verify::Signature::decode(signature)
        .map_err(|e| PackageError::SignatureFile(e.to_string()))?;
    key.verify(bytes, &signature, false)
        .map_err(|e| PackageError::BadSignature(e.to_string()))
}

/// Checks that a text is a minisign public key.
///
/// # Errors
/// [`PackageError::PublicKey`].
pub fn check_public_key(key: &str) -> Result<(), PackageError> {
    parse_public_key(key).map(drop)
}

fn parse_public_key(key: &str) -> Result<minisign_verify::PublicKey, PackageError> {
    let key = key.trim();
    let parsed = if key.contains('\n') {
        minisign_verify::PublicKey::decode(key)
    } else {
        minisign_verify::PublicKey::from_base64(key)
    };
    parsed.map_err(|e| PackageError::PublicKey(e.to_string()))
}

fn read_signature(archive: &Path) -> Result<minisign_verify::Signature, PackageError> {
    let mut name = archive.as_os_str().to_owned();
    name.push(".minisig");
    let text = fs::read_to_string(PathBuf::from(name))
        .map_err(|e| PackageError::SignatureFile(e.to_string()))?;
    minisign_verify::Signature::decode(&text)
        .map_err(|e| PackageError::SignatureFile(e.to_string()))
}

fn detect_format(path: &Path) -> Result<Format, PackageError> {
    let mut magic = [0u8; 4];
    let n = File::open(path)?.read(&mut magic)?;
    match &magic[..n] {
        [0x1f, 0x8b, ..] => Ok(Format::TarGz),
        [b'P', b'K', 3, 4] => Ok(Format::Zip),
        _ => Err(PackageError::UnknownFormat),
    }
}

fn sha256_file(path: &Path) -> Result<String, PackageError> {
    let mut h = Sha256::new();
    let mut f = File::open(path)?;
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex::encode(h.finalize()))
}

/// Normalises an archive path to `a/b/c` form, rejecting anything unsafe.
fn normalize(raw: &str) -> Result<String, PackageError> {
    let unsafe_path = || PackageError::UnsafePath(raw.to_owned());
    if raw.contains('\\') || raw.contains(':') || raw.contains('\0') || raw.starts_with('/') {
        return Err(unsafe_path());
    }
    let mut parts = Vec::new();
    for c in Path::new(raw).components() {
        match c {
            Component::Normal(s) => parts.push(s.to_str().ok_or_else(unsafe_path)?),
            Component::CurDir => {}
            _ => return Err(unsafe_path()),
        }
    }
    if parts.is_empty() {
        return Err(unsafe_path());
    }
    Ok(parts.join("/"))
}

type Visitor<'a> = dyn FnMut(EntryInfo, &mut dyn Read) -> Result<(), PackageError> + 'a;

/// Visits every file and directory entry after the safety checks.
fn walk(
    path: &Path,
    format: Format,
    mut visit: impl FnMut(EntryInfo, &mut dyn Read) -> Result<(), PackageError>,
) -> Result<(), PackageError> {
    let mut seen = std::collections::BTreeSet::new();
    let mut count = 0usize;
    let mut v: Box<Visitor<'_>> = Box::new(move |info, r| {
        count += 1;
        if count > MAX_ENTRIES {
            return Err(PackageError::TooLargeUnpacked);
        }
        if !seen.insert(info.path.clone()) {
            return Err(PackageError::DuplicateEntry(info.path));
        }
        visit(info, r)
    });
    match format {
        Format::TarGz => walk_tar(path, &mut *v),
        Format::Zip => walk_zip(path, &mut *v),
    }
}

fn walk_tar(path: &Path, visit: &mut Visitor<'_>) -> Result<(), PackageError> {
    let gz = flate2::read::GzDecoder::new(BufReader::new(File::open(path)?));
    let mut archive = tar::Archive::new(gz);
    let entries = archive
        .entries()
        .map_err(|e| PackageError::Archive(e.to_string()))?;
    for entry in entries {
        let mut entry = entry.map_err(|e| PackageError::Archive(e.to_string()))?;
        let kind = entry.header().entry_type();
        let raw = String::from_utf8_lossy(&entry.path_bytes()).into_owned();
        let is_dir = match kind {
            tar::EntryType::Regular | tar::EntryType::Continuous => false,
            tar::EntryType::Directory => true,
            tar::EntryType::XGlobalHeader => continue,
            other => {
                return Err(PackageError::ForbiddenEntry {
                    path: raw,
                    kind: format!("{other:?}"),
                });
            }
        };
        let info = EntryInfo {
            path: normalize(&raw)?,
            is_dir,
            size: if is_dir { 0 } else { entry.size() },
            exec: entry.header().mode().is_ok_and(|m| m & 0o111 != 0),
        };
        visit(info, &mut entry)?;
    }
    Ok(())
}

fn walk_zip(path: &Path, visit: &mut Visitor<'_>) -> Result<(), PackageError> {
    let mut archive = zip::ZipArchive::new(BufReader::new(File::open(path)?))
        .map_err(|e| PackageError::Archive(e.to_string()))?;
    for i in 0..archive.len() {
        let mut file = archive
            .by_index(i)
            .map_err(|e| PackageError::Archive(e.to_string()))?;
        let raw = file
            .name()
            .map_err(|e| PackageError::Archive(e.to_string()))?
            .into_owned();
        let mode = file.unix_mode();
        let is_dir = file.is_dir();
        if let Some(m) = mode {
            let ty = m & 0o170_000;
            let allowed = if is_dir {
                ty == 0o040_000 || ty == 0
            } else {
                ty == 0o100_000 || ty == 0
            };
            if !allowed {
                return Err(PackageError::ForbiddenEntry {
                    path: raw,
                    kind: format!("mode {m:o}"),
                });
            }
        }
        if file.is_symlink() {
            return Err(PackageError::ForbiddenEntry {
                path: raw,
                kind: "symlink".into(),
            });
        }
        let info = EntryInfo {
            path: normalize(raw.trim_end_matches('/'))?,
            is_dir,
            size: if is_dir { 0 } else { file.size() },
            exec: mode.is_some_and(|m| m & 0o111 != 0),
        };
        visit(info, &mut file)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    const TARGET: &str = "x86_64-unknown-linux-gnu";

    fn manifest_text(ferrosky: &str, protocol: u32) -> String {
        format!(
            r#"id = "demo-plugin"
name = "Demo"
version = "1.2.3"
license = "MIT"
authors = ["a"]
repository = "https://example.org/demo"
ferrosky = "{ferrosky}"
protocol = {protocol}
scope = "read"

[entry]
x86_64-unknown-linux-gnu = "bin/demo"
"#
        )
    }

    /// An archive member: path, data, kind.
    #[derive(Clone)]
    enum Member {
        File(&'static str, Vec<u8>),
        Link(&'static str),
    }

    fn good_members() -> Vec<Member> {
        vec![
            Member::File("plugin.toml", manifest_text(">=0.1, <0.2", 1).into_bytes()),
            Member::File("bin/demo", b"#!/bin/sh\n".to_vec()),
            Member::File("LICENSE", b"MIT".to_vec()),
        ]
    }

    fn build_tar(members: &[Member]) -> Vec<u8> {
        let mut b = tar::Builder::new(Vec::new());
        for m in members {
            let mut h = tar::Header::new_gnu();
            let (name, data, ty): (&str, &[u8], _) = match m {
                Member::File(n, d) => (n, d, tar::EntryType::Regular),
                Member::Link(n) => (n, b"", tar::EntryType::Symlink),
            };
            // Write the raw name so `..` is possible (set_path would refuse it).
            h.as_old_mut().name[..name.len()].copy_from_slice(name.as_bytes());
            h.set_entry_type(ty);
            h.set_mode(0o644);
            h.set_size(data.len() as u64);
            if matches!(m, Member::Link(_)) {
                h.set_link_name("/etc/passwd").expect("link");
            }
            h.set_cksum();
            b.append(&h, data).expect("append");
        }
        let tar_bytes = b.into_inner().expect("tar");
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(&tar_bytes).expect("gz");
        gz.finish().expect("gz finish")
    }

    fn build_zip(members: &[Member]) -> Vec<u8> {
        let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .unix_permissions(0o644);
        for m in members {
            match m {
                Member::File(n, d) => {
                    w.start_file(*n, opts).expect("start");
                    w.write_all(d).expect("write");
                }
                Member::Link(n) => w.add_symlink(*n, "/etc/passwd", opts).expect("symlink"),
            }
        }
        w.finish().expect("zip").into_inner()
    }

    struct Fixture {
        dir: tempfile::TempDir,
        key: String,
        pair: minisign::KeyPair,
    }

    impl Fixture {
        fn new() -> Self {
            let pair =
                minisign::KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519)
                    .expect("keys");
            Self {
                dir: tempfile::tempdir().expect("tmp"),
                key: pair.pk.to_base64(),
                pair,
            }
        }

        fn sign(bytes: &[u8], pair: &minisign::KeyPair) -> String {
            minisign::sign(Some(&pair.pk), &pair.sk, Cursor::new(bytes), None, None)
                .expect("sign")
                .into_string()
        }

        /// Writes archive + signature, returns (path, sha256).
        fn archive(&self, name: &str, bytes: &[u8]) -> (PathBuf, String) {
            let path = self.dir.path().join(name);
            fs::write(&path, bytes).expect("write");
            fs::write(
                self.dir.path().join(format!("{name}.minisig")),
                Self::sign(bytes, &self.pair),
            )
            .expect("sig");
            (path, hex::encode(Sha256::digest(bytes)))
        }

        fn verify(&self, path: &Path, sha: &str) -> Result<VerifiedPackage, PackageError> {
            verify_archive(path, sha, &self.key, &expect())
        }
    }

    fn expect() -> PackageExpectation<'static> {
        PackageExpectation {
            target: TARGET,
            id: Some("demo-plugin"),
            version: Some("1.2.3"),
            official: false,
        }
    }

    fn both(members: &[Member]) -> [(&'static str, Vec<u8>); 2] {
        [
            ("p.tar.gz", build_tar(members)),
            ("p.zip", build_zip(members)),
        ]
    }

    #[test]
    fn valid_archives_verify_and_unpack() {
        let fx = Fixture::new();
        for (name, bytes) in both(&good_members()) {
            let (path, sha) = fx.archive(name, &bytes);
            let v = fx
                .verify(&path, &sha)
                .unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(v.manifest.id, "demo-plugin");
            assert_eq!(v.sha256, sha);
            let dest = fx.dir.path().join(format!("out-{name}")).join("1.2.3");
            let out = unpack(&v, &dest).expect("unpack");
            assert_eq!(fs::read(out.join("LICENSE")).expect("license"), b"MIT");
            assert!(out.join("bin/demo").is_file());
            assert!(!dest.with_file_name("1.2.3.part").exists());
            assert!(matches!(
                unpack(&v, &dest),
                Err(PackageError::DestinationExists(_))
            ));
        }
    }

    #[test]
    fn key_may_be_the_two_line_file_form() {
        let fx = Fixture::new();
        let (path, sha) = fx.archive("p.zip", &build_zip(&good_members()));
        let boxed = fx.pair.pk.to_box().expect("box").into_string();
        verify_archive(&path, &sha, &boxed, &expect()).expect("two-line key");
    }

    #[test]
    fn tampered_byte_is_rejected() {
        let fx = Fixture::new();
        for (name, mut bytes) in both(&good_members()) {
            let (path, sha) = fx.archive(name, &bytes);
            let mid = bytes.len() / 2;
            bytes[mid] ^= 0x55;
            fs::write(&path, &bytes).expect("tamper");
            let err = fx.verify(&path, &sha).expect_err("tampered");
            assert!(matches!(err, PackageError::Sha256Mismatch { .. }), "{err}");
        }
    }

    #[test]
    fn tampered_archive_with_fixed_up_hash_fails_signature() {
        let fx = Fixture::new();
        let (path, _) = fx.archive("p.zip", &build_zip(&good_members()));
        let mut bytes = fs::read(&path).expect("read");
        let last = bytes.len() - 1;
        bytes[last] ^= 1;
        fs::write(&path, &bytes).expect("tamper");
        let err = fx
            .verify(&path, &hex::encode(Sha256::digest(&bytes)))
            .expect_err("sig");
        assert!(matches!(err, PackageError::BadSignature(_)), "{err}");
    }

    #[test]
    fn wrong_key_and_wrong_signature_are_rejected() {
        let fx = Fixture::new();
        let bytes = build_tar(&good_members());
        let (path, sha) = fx.archive("p.tar.gz", &bytes);
        let other =
            minisign::KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519)
                .expect("keys");
        // Wrong key.
        let err = verify_archive(&path, &sha, &other.pk.to_base64(), &expect()).expect_err("key");
        assert!(matches!(err, PackageError::BadSignature(_)), "{err}");
        // Signature made by another key over the same bytes.
        fs::write(
            fx.dir.path().join("p.tar.gz.minisig"),
            Fixture::sign(&bytes, &other),
        )
        .expect("sig");
        let err = fx.verify(&path, &sha).expect_err("sig");
        assert!(matches!(err, PackageError::BadSignature(_)), "{err}");
        // Signature over different bytes.
        fs::write(
            fx.dir.path().join("p.tar.gz.minisig"),
            Fixture::sign(b"something else", &fx.pair),
        )
        .expect("sig");
        let err = fx.verify(&path, &sha).expect_err("sig");
        assert!(matches!(err, PackageError::BadSignature(_)), "{err}");
        // Missing or garbage signature, garbage key.
        fs::write(fx.dir.path().join("p.tar.gz.minisig"), "garbage").expect("sig");
        assert!(matches!(
            fx.verify(&path, &sha),
            Err(PackageError::SignatureFile(_))
        ));
        fs::remove_file(fx.dir.path().join("p.tar.gz.minisig")).expect("rm");
        assert!(matches!(
            fx.verify(&path, &sha),
            Err(PackageError::SignatureFile(_))
        ));
        assert!(matches!(
            verify_archive(&path, &sha, "not a key", &expect()),
            Err(PackageError::PublicKey(_))
        ));
    }

    #[test]
    fn zip_slip_is_rejected() {
        let fx = Fixture::new();
        for evil in ["../evil", "bin/../../evil", "/abs/evil", "C:evil", "a\\b"] {
            let mut m = good_members();
            m.push(Member::File(evil, b"x".to_vec()));
            for (name, bytes) in both(&m) {
                let (path, sha) = fx.archive(name, &bytes);
                let err = fx.verify(&path, &sha).expect_err("slip");
                assert!(
                    matches!(err, PackageError::UnsafePath(_)),
                    "{evil} {name}: {err}"
                );
            }
        }
    }

    #[test]
    fn symlinks_are_rejected() {
        let fx = Fixture::new();
        let mut m = good_members();
        m.push(Member::Link("bin/link"));
        for (name, bytes) in both(&m) {
            let (path, sha) = fx.archive(name, &bytes);
            let err = fx.verify(&path, &sha).expect_err("symlink");
            assert!(
                matches!(err, PackageError::ForbiddenEntry { .. }),
                "{name}: {err}"
            );
        }
    }

    #[test]
    fn missing_files_are_rejected() {
        let fx = Fixture::new();
        let cases: [(&str, &str); 3] = [
            ("bin/demo", "bin/demo"),
            ("LICENSE", "LICENSE"),
            ("plugin.toml", "plugin.toml"),
        ];
        for (drop, expected) in cases {
            let m: Vec<Member> = good_members()
                .into_iter()
                .filter(|m| !matches!(m, Member::File(n, _) if *n == drop))
                .collect();
            for (name, bytes) in both(&m) {
                let (path, sha) = fx.archive(name, &bytes);
                match fx.verify(&path, &sha) {
                    Err(PackageError::MissingFile(f)) => assert_eq!(f, expected),
                    other => panic!("{drop} {name}: {other:?}"),
                }
            }
        }
    }

    #[test]
    fn no_entry_for_target_and_bad_manifest() {
        let fx = Fixture::new();
        let (path, sha) = fx.archive("p.zip", &build_zip(&good_members()));
        let mut e = expect();
        e.target = "aarch64-apple-darwin";
        let err = verify_archive(&path, &sha, &fx.key, &e).expect_err("target");
        assert!(matches!(err, PackageError::NoEntryForTarget(_)), "{err}");

        let m = vec![
            Member::File("plugin.toml", b"id = 1".to_vec()),
            Member::File("LICENSE", b"x".to_vec()),
        ];
        let (path, sha) = fx.archive("q.zip", &build_zip(&m));
        let err = fx.verify(&path, &sha).expect_err("manifest");
        assert!(matches!(err, PackageError::Manifest(_)), "{err}");
    }

    #[test]
    fn id_and_version_must_match_the_catalogue() {
        let fx = Fixture::new();
        let (path, sha) = fx.archive("p.tar.gz", &build_tar(&good_members()));
        let mut e = expect();
        e.id = Some("other-plugin");
        let err = verify_archive(&path, &sha, &fx.key, &e).expect_err("id");
        assert!(matches!(err, PackageError::IdMismatch { .. }), "{err}");
        let mut e = expect();
        e.version = Some("9.9.9");
        let err = verify_archive(&path, &sha, &fx.key, &e).expect_err("version");
        assert!(matches!(err, PackageError::VersionMismatch { .. }), "{err}");
        let mut e = expect();
        e.id = None;
        e.version = None;
        verify_archive(&path, &sha, &fx.key, &e).expect("unlisted upload");
    }

    #[test]
    fn size_limit_and_format_are_checked() {
        let fx = Fixture::new();
        let (path, sha) = fx.archive("junk.bin", b"not an archive at all");
        assert!(matches!(
            fx.verify(&path, &sha),
            Err(PackageError::UnknownFormat)
        ));
        let big = fx.dir.path().join("big.zip");
        let f = File::create(&big).expect("create");
        f.set_len(MAX_ARCHIVE_SIZE + 1).expect("len");
        assert!(matches!(
            fx.verify(&big, &"0".repeat(64)),
            Err(PackageError::TooLarge { .. })
        ));
    }

    #[test]
    fn compat_checks() {
        let m = PluginManifest::parse(&manifest_text(">=0.1, <0.2", 1)).expect("parse");
        check_compat(&m, &Version::new(0, 1, 7), 1).expect("ok");
        check_compat(&m, &Version::parse("0.1.0-dev").expect("v"), 1).expect("pre-release ok");
        assert!(matches!(
            check_compat(&m, &Version::new(0, 2, 0), 1),
            Err(PackageError::IncompatibleFerrosky { .. })
        ));
        assert!(matches!(
            check_compat(&m, &Version::new(0, 1, 0), 2),
            Err(PackageError::ProtocolMismatch {
                plugin: 1,
                daemon: 2
            })
        ));
    }

    #[test]
    fn unpack_rejects_an_archive_swapped_after_verification() {
        let fx = Fixture::new();
        let (path, sha) = fx.archive("p.zip", &build_zip(&good_members()));
        let v = fx.verify(&path, &sha).expect("verify");
        fs::write(&path, b"swapped").expect("swap");
        let dest = fx.dir.path().join("out");
        assert!(matches!(
            unpack(&v, &dest),
            Err(PackageError::ChangedAfterVerify)
        ));
        assert!(!dest.exists());
    }

    #[test]
    fn read_manifest_peeks_without_verifying() {
        let f = Fixture::new();
        let bytes = build_tar(&good_members());
        let path = f.dir.path().join("peek.tar.gz");
        fs::write(&path, &bytes).expect("write");
        let m = read_manifest(&path).expect("peek");
        assert_eq!(m.id, "demo-plugin");
        assert_eq!(
            file_sha256(&path).expect("sha"),
            hex::encode(Sha256::digest(&bytes))
        );
        let mut members = good_members();
        members.remove(0);
        fs::write(&path, build_zip(&members)).expect("write");
        assert!(matches!(
            read_manifest(&path),
            Err(PackageError::MissingFile(f)) if f == "plugin.toml"
        ));
    }
}
