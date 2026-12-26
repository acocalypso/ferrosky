// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! `ferrosky plugin new|pack|keygen|sign|verify|catalog-entry`: tools for plugin authors. They
//! need no daemon. Only `new` uses the internet, for the template.

pub(super) mod catalogue;

use anyhow::{Context as _, bail, ensure};
use clap::Args;
use ferrosky_plugin_meta::{
    CatalogAsset, CatalogEntry, CatalogRelease, PackageExpectation, PluginManifest, current_target,
    file_sha256, read_manifest, verify_archive,
};
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{Cursor, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The content of a private key, for a release workflow.
const KEY: &str = "FERROSKY_PLUGIN_KEY";
/// The password of a private key.
const PASSWORD: &str = "FERROSKY_PLUGIN_KEY_PASSWORD";
const SUMS: &str = "SHA256SUMS";
/// The id and the name in the template.
const TEMPLATE_ID: &str = "my-plugin";
const TEMPLATE_NAME: &str = "My plugin";
/// The template lives in a repository of its own. A fixed commit, so that this version of `ferrosky`
/// always makes the same project; raise it when the template changes.
const TEMPLATE_REPOSITORY: &str = "acocalypso/ferrosky-plugin-template";
const TEMPLATE_COMMIT: &str = "284cf8e691e7cdd6d2be68780ba7add3f744bad8";
/// The template has a few small text files. Anything larger than this is something else.
const MAX_TEMPLATE: u64 = 4 * 1024 * 1024;
/// Folders of a template that are not part of it.
const NOT_TEMPLATE: [&str; 3] = [".git", "target", "dist"];

#[derive(Args)]
pub(super) struct New {
    /// Id of the plugin: 3 to 40 lower-case letters, digits and `-`.
    id: String,
    /// Name for users (default: from the id).
    #[arg(long)]
    name: Option<String>,
    /// Folder to create (default: the id).
    #[arg(long, value_name = "DIR")]
    dir: Option<PathBuf>,
    /// Folder with a template, for example a clone of `ferrosky-plugin-template`, to work without
    /// the internet (default: download it from GitHub).
    #[arg(long, value_name = "DIR")]
    template: Option<PathBuf>,
}

#[derive(Args)]
pub(super) struct Pack {
    /// Folder with `plugin.toml` and `LICENSE`.
    #[arg(long, value_name = "DIR", default_value = ".")]
    dir: PathBuf,
    /// System the program is built for (default: this one).
    #[arg(long, value_name = "TRIPLE")]
    target: Option<String>,
    /// The program (default: from Cargo's release folder).
    #[arg(long, value_name = "FILE")]
    binary: Option<PathBuf>,
    /// Another file or folder of the plugin folder to put into the package. Repeatable.
    #[arg(long, value_name = "PATH")]
    include: Vec<PathBuf>,
    /// Folder for the package (default: `dist` in the plugin folder).
    #[arg(long, value_name = "DIR")]
    out: Option<PathBuf>,
}

#[derive(Args)]
pub(super) struct Keygen {
    /// File for the private key. The public key goes to `<FILE>.pub`.
    file: PathBuf,
}

#[derive(Args)]
pub(super) struct Sign {
    /// The packages.
    #[arg(required = true)]
    archives: Vec<PathBuf>,
    /// File with the private key (default: its content in `FERROSKY_PLUGIN_KEY`).
    #[arg(long, value_name = "FILE")]
    key: Option<PathBuf>,
}

#[derive(Args)]
pub(super) struct Verify {
    /// The packages, each with its `.minisig` file beside it.
    #[arg(required = true)]
    archives: Vec<PathBuf>,
    /// The author's public key: the line, or the file with it.
    #[arg(long)]
    public_key: String,
}

#[derive(Args)]
pub(super) struct Entry {
    /// The signed packages of one release.
    #[arg(required = true)]
    archives: Vec<PathBuf>,
    /// The author's public key: the line, or the file with it.
    #[arg(long)]
    public_key: String,
    /// Address of the release files (default: the GitHub release `v<version>` of the repository).
    #[arg(long)]
    url: Option<String>,
    /// The entry to update, `plugins/<id>.toml` of the catalogue. It is created if missing.
    /// Without it, the entry is printed.
    #[arg(long, value_name = "FILE")]
    file: Option<PathBuf>,
    /// One line about the plugin (for a new entry).
    #[arg(long)]
    description: Option<String>,
    /// Category, for example `capture`. Repeatable (for a new entry).
    #[arg(long)]
    category: Vec<String>,
}

pub(super) fn new(args: &New) -> anyhow::Result<String> {
    let id = args.id.as_str();
    let name = args.name.clone().unwrap_or_else(|| {
        let words = id.replace('-', " ");
        let mut letters = words.chars();
        letters
            .next()
            .map_or_default(|first| first.to_uppercase().chain(letters).collect())
    });
    ensure!(
        !name.contains(['"', '\\', '\n', '\r']),
        "the name must not contain quotes, backslashes or line breaks"
    );
    let dir = args.dir.clone().unwrap_or_else(|| id.into());
    ensure!(!dir.exists(), "{} already exists", dir.display());

    let template = match &args.template {
        Some(folder) => template_from(folder)?,
        None => download_template()?,
    };
    let fill = |text: &str| text.replace(TEMPLATE_ID, id).replace(TEMPLATE_NAME, &name);
    let (_, manifest) = template
        .iter()
        .find(|(file, _)| file == "plugin.toml")
        .context("the template has no plugin.toml")?;
    PluginManifest::parse_validated(&fill(manifest)).context("this id or name is not possible")?;

    for (file, text) in &template {
        let path = dir.join(file);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
        }
        fs::write(&path, fill(text)).with_context(|| format!("writing {}", path.display()))?;
    }
    Ok(format!(
        "Created {}. Fill in authors and repository in plugin.toml, then build it with \
         `cargo build --release` and pack it with `ferrosky plugin pack`. README.md has the rest.",
        dir.display()
    ))
}

/// The files of a template folder: their paths and texts.
fn template_from(folder: &Path) -> anyhow::Result<Vec<(String, String)>> {
    let mut files = Vec::new();
    for entry in fs::read_dir(folder).with_context(|| format!("reading {}", folder.display()))? {
        let name = entry?.file_name();
        if !NOT_TEMPLATE.iter().any(|skip| name == *skip) {
            collect(folder, Path::new(&name), &mut files)?;
        }
    }
    files
        .into_iter()
        .map(|(name, path)| {
            let text =
                fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
            Ok((name, text))
        })
        .collect()
}

fn download_template() -> anyhow::Result<Vec<(String, String)>> {
    let url =
        format!("https://api.github.com/repos/{TEMPLATE_REPOSITORY}/tarball/{TEMPLATE_COMMIT}");
    let packed = crate::daemon::block_on(async {
        let http = reqwest::Client::builder()
            .user_agent("ferrosky")
            .timeout(Duration::from_secs(60))
            .build()?;
        let mut request = http.get(&url);
        // As for GitHub's own tools. Needed only while the repository is private.
        if let Some(token) = ["GH_TOKEN", "GITHUB_TOKEN"]
            .into_iter()
            .find_map(|name| std::env::var(name).ok().filter(|token| !token.is_empty()))
        {
            request = request.bearer_auth(token);
        }
        let mut answer = request.send().await?.error_for_status()?;
        let mut packed = Vec::new();
        while let Some(part) = answer.chunk().await? {
            packed.extend_from_slice(&part);
            ensure!(
                packed.len() as u64 <= MAX_TEMPLATE,
                "the download is too large"
            );
        }
        Ok(packed)
    })
    .with_context(|| {
        format!(
            "downloading the plugin template. Without the internet, name a folder with a clone of \
             https://github.com/{TEMPLATE_REPOSITORY} with --template"
        )
    })?;
    unpack_template(&packed).context("reading the downloaded plugin template")
}

/// The files of a `.tar.gz` from GitHub, which puts everything into one folder.
fn unpack_template(packed: &[u8]) -> anyhow::Result<Vec<(String, String)>> {
    let unpacked = flate2::read::GzDecoder::new(packed).take(MAX_TEMPLATE);
    let mut files = Vec::new();
    for entry in tar::Archive::new(unpacked).entries()? {
        let mut entry = entry?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let path = entry.path()?.into_owned();
        let mut names = Vec::new();
        for part in path.components().skip(1) {
            let std::path::Component::Normal(part) = part else {
                bail!("{} is outside the template", path.display());
            };
            names.push(part.to_str().context("a file has an unusual name")?);
        }
        ensure!(
            !names.is_empty(),
            "{} is outside the template",
            path.display()
        );
        let mut text = String::new();
        entry
            .read_to_string(&mut text)
            .with_context(|| format!("reading {}", path.display()))?;
        files.push((names.join("/"), text));
    }
    Ok(files)
}

pub(super) fn pack(args: &Pack) -> anyhow::Result<String> {
    let dir = &args.dir;
    let manifest_file = dir.join("plugin.toml");
    let text = fs::read_to_string(&manifest_file)
        .with_context(|| format!("reading {}", manifest_file.display()))?;
    let manifest = PluginManifest::parse_validated(&text)
        .with_context(|| format!("checking {}", manifest_file.display()))?;
    let target = args.target.as_deref().unwrap_or(current_target());
    let entry = manifest
        .entry_for(target)
        .with_context(|| format!("plugin.toml names no program for {target}"))?;

    let mut files = vec![("plugin.toml".to_owned(), manifest_file)];
    let license = ["LICENSE", "LICENSE.md", "LICENSE.txt"]
        .into_iter()
        .find(|name| dir.join(name).is_file())
        .context("the plugin needs a LICENSE file")?;
    files.push((license.to_owned(), dir.join(license)));
    files.push((entry.to_owned(), program(args, target, entry)?));
    for path in &args.include {
        collect(dir, path, &mut files)?;
    }
    files.sort();
    files.dedup();

    let out = args.out.clone().unwrap_or_else(|| dir.join("dist"));
    fs::create_dir_all(&out).with_context(|| format!("creating {}", out.display()))?;
    let zip = target.contains("windows");
    let name = format!(
        "{}-{}-{target}.{}",
        manifest.id,
        manifest.version,
        if zip { "zip" } else { "tar.gz" }
    );
    let archive = out.join(&name);
    let part = out.join(format!("{name}.part"));
    let file = File::create(&part).with_context(|| format!("writing {}", part.display()))?;
    if zip {
        write_zip(file, &files, entry)?;
    } else {
        write_tar(file, &files, entry)?;
    }
    fs::rename(&part, &archive).with_context(|| format!("writing {}", archive.display()))?;
    // The signature of an earlier package with this name does not fit any more.
    let old = signature_file(&archive);
    if old.exists() {
        fs::remove_file(&old).with_context(|| format!("removing {}", old.display()))?;
    }
    let sha256 = file_sha256(&archive)?;
    note_sum(&out.join(SUMS), &name, &sha256)?;
    Ok(format!(
        "Packed {} ({} files)\nsha256 {sha256}",
        archive.display(),
        files.len()
    ))
}

/// The built program, from the place given or from Cargo's folders.
fn program(args: &Pack, target: &str, entry: &str) -> anyhow::Result<PathBuf> {
    if let Some(binary) = &args.binary {
        ensure!(binary.is_file(), "{} is missing", binary.display());
        return Ok(binary.clone());
    }
    let name = Path::new(entry)
        .file_name()
        .context("the program in plugin.toml has no name")?;
    let cargo =
        std::env::var_os("CARGO_TARGET_DIR").map_or_else(|| args.dir.join("target"), PathBuf::from);
    let mut places = vec![cargo.join(target).join("release").join(name)];
    // Without `--target`, Cargo builds for this system into `release`.
    if target == current_target() {
        places.push(cargo.join("release").join(name));
    }
    places
        .iter()
        .find(|place| place.is_file())
        .cloned()
        .with_context(|| {
            format!(
                "{} is missing: run `cargo build --release --target {target}` first, or name the \
                 program with --binary",
                places[0].display()
            )
        })
}

/// Add a file, or all files of a folder, under their path in the plugin folder.
fn collect(dir: &Path, path: &Path, files: &mut Vec<(String, PathBuf)>) -> anyhow::Result<()> {
    let mut name = String::new();
    for part in path.components() {
        let std::path::Component::Normal(part) = part else {
            bail!("{} must be a path inside the plugin folder", path.display());
        };
        let part = part
            .to_str()
            .with_context(|| format!("{} has unusual characters", path.display()))?;
        if !name.is_empty() {
            name.push('/');
        }
        name.push_str(part);
    }
    let source = dir.join(path);
    let kind =
        fs::symlink_metadata(&source).with_context(|| format!("reading {}", source.display()))?;
    if kind.is_dir() {
        for entry in fs::read_dir(&source)? {
            collect(dir, &path.join(entry?.file_name()), files)?;
        }
    } else if kind.is_file() {
        files.push((name, source));
    } else {
        bail!("{} is neither a file nor a folder", source.display());
    }
    Ok(())
}

fn write_zip(file: File, files: &[(String, PathBuf)], entry: &str) -> anyhow::Result<()> {
    let mut archive = zip::ZipWriter::new(file);
    for (name, source) in files {
        let mode = if name == entry { 0o755 } else { 0o644 };
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .unix_permissions(mode);
        archive.start_file(name.as_str(), options)?;
        let mut source =
            File::open(source).with_context(|| format!("reading {}", source.display()))?;
        std::io::copy(&mut source, &mut archive)?;
    }
    archive.finish()?.sync_all()?;
    Ok(())
}

fn write_tar(file: File, files: &[(String, PathBuf)], entry: &str) -> anyhow::Result<()> {
    let packed = flate2::write::GzEncoder::new(file, flate2::Compression::best());
    let mut archive = tar::Builder::new(packed);
    for (name, source) in files {
        let data = fs::read(source).with_context(|| format!("reading {}", source.display()))?;
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Regular);
        header.set_size(data.len() as u64);
        // The same input gives the same package: no times or users.
        header.set_mode(if name == entry { 0o755 } else { 0o644 });
        archive.append_data(&mut header, name, data.as_slice())?;
    }
    archive.into_inner()?.finish()?.sync_all()?;
    Ok(())
}

/// Replace or add the line of a file in `SHA256SUMS`.
fn note_sum(sums: &Path, name: &str, sha256: &str) -> anyhow::Result<()> {
    let old = match fs::read_to_string(sums) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error).context("reading SHA256SUMS"),
    };
    let mut lines: Vec<String> = old
        .lines()
        .filter(|line| line.split_once("  ").is_some_and(|(_, file)| file != name))
        .map(str::to_owned)
        .collect();
    lines.push(format!("{sha256}  {name}"));
    lines.sort_by(|a, b| a.split_once("  ").cmp(&b.split_once("  ")));
    fs::write(sums, lines.join("\n") + "\n").context("writing SHA256SUMS")
}

fn signature_file(archive: &Path) -> PathBuf {
    let mut path = archive.as_os_str().to_owned();
    path.push(".minisig");
    path.into()
}

fn password() -> Option<String> {
    std::env::var(PASSWORD).ok().filter(|text| !text.is_empty())
}

pub(super) fn keygen(args: &Keygen) -> anyhow::Result<String> {
    let private = &args.file;
    let mut public = private.as_os_str().to_owned();
    public.push(".pub");
    let public = PathBuf::from(public);
    for file in [private, &public] {
        ensure!(!file.exists(), "{} already exists", file.display());
    }
    let algorithm = minisign::KeyAlgorithm::Ed25519;
    let password = password();
    let protected = password.is_some();
    let keys = if protected {
        minisign::KeyPair::generate_encrypted_keypair(algorithm, password)?
    } else {
        minisign::KeyPair::generate_unencrypted_keypair(algorithm)?
    };
    let secret = keys.sk.to_box(None)?.to_string();
    write_private(private, &secret).with_context(|| format!("writing {}", private.display()))?;
    fs::write(&public, keys.pk.to_box()?.to_string())
        .with_context(|| format!("writing {}", public.display()))?;
    let mut out = format!(
        "Private key: {}\nPublic key:  {}\n\n{}\n\nKeep the private key to yourself and make a \
         backup: updates of the plugin need the same key.",
        private.display(),
        public.display(),
        keys.pk.to_base64()
    );
    if !protected {
        let _ = write!(
            out,
            " It has no password; set {PASSWORD} before `keygen` to give it one."
        );
    }
    Ok(out)
}

/// Create the file so that other users of the computer cannot read it.
fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    let mut options = File::options();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)?.write_all(text.as_bytes())
}

/// The private key from the file, or from the environment of a workflow.
fn secret_key(file: Option<&Path>) -> anyhow::Result<minisign::SecretKey> {
    let text = match file {
        Some(file) => {
            fs::read_to_string(file).with_context(|| format!("reading {}", file.display()))?
        }
        None => std::env::var(KEY).with_context(|| format!("give --key, or set {KEY}"))?,
    };
    minisign::SecretKeyBox::from_string(text.trim())
        .and_then(|key| match password() {
            Some(password) => key.into_secret_key(Some(password)),
            None => key.into_unencrypted_secret_key(),
        })
        .with_context(|| format!("the private key cannot be used; is {PASSWORD} right?"))
}

pub(super) fn sign(args: &Sign) -> anyhow::Result<String> {
    let secret = secret_key(args.key.as_deref())?;
    let mut out = String::new();
    for archive in &args.archives {
        let data = fs::read(archive).with_context(|| format!("reading {}", archive.display()))?;
        let name = archive.file_name().unwrap_or_default().to_string_lossy();
        let signature = minisign::sign(None, &secret, Cursor::new(data), Some(&name), None)?;
        let file = signature_file(archive);
        fs::write(&file, signature.into_string())
            .with_context(|| format!("writing {}", file.display()))?;
        let _ = writeln!(out, "Signed {}", file.display());
    }
    Ok(out.trim_end().to_owned())
}

/// A public key from the command line: the line itself, or the file with it.
pub(super) fn public_key(given: &str) -> anyhow::Result<String> {
    let text = if Path::new(given).is_file() {
        fs::read_to_string(given).with_context(|| format!("reading {given}"))?
    } else {
        given.to_owned()
    };
    // A key file has a comment line first.
    let line = text.lines().map(str::trim).rfind(|line| !line.is_empty());
    Ok(line.context("the public key is empty")?.to_owned())
}

/// Check a package like the daemon does; returns its target too.
fn check(archive: &Path, key: &str) -> anyhow::Result<(PluginManifest, CatalogAsset)> {
    let name = archive.file_name().unwrap_or_default().to_string_lossy();
    let manifest = read_manifest(archive)?;
    let target = manifest
        .entry
        .keys()
        .find(|target| name.contains(target.as_str()))
        .with_context(|| {
            format!("the name {name} contains no target of plugin.toml; use `ferrosky plugin pack`")
        })?;
    let sha256 = file_sha256(archive)?;
    let expectation = PackageExpectation {
        target,
        id: None,
        version: None,
        // Only the catalogue decides that; here both kinds are fine.
        official: true,
    };
    let checked = verify_archive(archive, &sha256, key, &expectation)?;
    let asset = CatalogAsset {
        target: checked.target,
        url: name.into_owned(),
        sha256,
        size: fs::metadata(archive)?.len(),
    };
    Ok((checked.manifest, asset))
}

pub(super) fn verify(args: &Verify) -> anyhow::Result<String> {
    let key = public_key(&args.public_key)?;
    let mut out = String::new();
    for archive in &args.archives {
        let (manifest, asset) =
            check(archive, &key).with_context(|| format!("checking {}", archive.display()))?;
        let _ = writeln!(
            out,
            "{} is fine: {} {} for {}",
            asset.url, manifest.id, manifest.version, asset.target
        );
    }
    Ok(out.trim_end().to_owned())
}

pub(super) fn catalog_entry(args: &Entry) -> anyhow::Result<String> {
    let key = public_key(&args.public_key)?;
    let mut release: Option<(PluginManifest, Vec<CatalogAsset>)> = None;
    for archive in &args.archives {
        let (manifest, asset) =
            check(archive, &key).with_context(|| format!("checking {}", archive.display()))?;
        match &mut release {
            None => release = Some((manifest, vec![asset])),
            Some((first, assets)) => {
                ensure!(
                    *first == manifest,
                    "{} has another plugin.toml than the first package",
                    archive.display()
                );
                assets.push(asset);
            }
        }
    }
    let (manifest, mut assets) = release.context("no packages")?;
    let repository = manifest.repository.trim_end_matches('/');
    let base = args
        .url
        .clone()
        .unwrap_or_else(|| format!("{repository}/releases/download/v{}", manifest.version));
    for asset in &mut assets {
        asset.url = format!("{}/{}", base.trim_end_matches('/'), asset.url);
    }
    assets.sort_by(|a, b| a.target.cmp(&b.target));

    let known = args.file.as_ref().filter(|file| file.exists());
    let mut entry = if let Some(file) = known {
        let text =
            fs::read_to_string(file).with_context(|| format!("reading {}", file.display()))?;
        let mut entry = CatalogEntry::parse(&text)?;
        ensure!(
            entry.id == manifest.id,
            "{} belongs to the plugin {}",
            file.display(),
            entry.id
        );
        ensure!(
            entry.public_key == key,
            "the entry has another public key; updates need the key of the first release"
        );
        if let Some(description) = &args.description {
            entry.description.clone_from(description);
        }
        if !args.category.is_empty() {
            entry.categories.clone_from(&args.category);
        }
        entry
    } else {
        CatalogEntry {
            id: manifest.id.clone(),
            repository: manifest.repository.clone(),
            owner: repository
                .strip_prefix("https://github.com/")
                .and_then(|path| path.split('/').next())
                .context("the repository in plugin.toml must be on GitHub")?
                .to_owned(),
            description: args
                .description
                .clone()
                .context("a new entry needs --description")?,
            categories: args.category.clone(),
            license: String::new(),
            public_key: key,
            official: false,
            releases: Vec::new(),
        }
    };
    entry.license.clone_from(&manifest.license);
    entry.releases.retain(|old| old.version != manifest.version);
    entry.releases.push(CatalogRelease {
        version: manifest.version.clone(),
        ferrosky: manifest.ferrosky.clone(),
        protocol: manifest.protocol,
        assets,
    });
    entry.validate()?;
    let text = toml::to_string(&entry)?;
    let Some(file) = &args.file else {
        return Ok(text.trim_end().to_owned());
    };
    fs::write(file, text).with_context(|| format!("writing {}", file.display()))?;
    Ok(format!(
        "Wrote {} {} to {}",
        entry.id,
        manifest.version,
        file.display()
    ))
}

#[cfg(test)]
mod tests;
