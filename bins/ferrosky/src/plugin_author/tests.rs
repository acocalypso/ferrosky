// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use super::*;

/// A small template with the same places to fill in as the real one.
const TEMPLATE: [(&str, &str); 4] = [
    (
        "plugin.toml",
        r#"id = "my-plugin"
name = "My plugin"
version = "0.1.0"
license = "MPL-2.0"
authors = ["Your name"]
repository = "https://github.com/your-name/my-plugin"
ferrosky = ">=0.2.5"
protocol = 1
scope = "read"

[entry]
x86_64-pc-windows-msvc = "my-plugin.exe"
x86_64-unknown-linux-gnu = "my-plugin"
aarch64-unknown-linux-gnu = "my-plugin"
"#,
    ),
    ("LICENSE", "The licence\n"),
    ("src/main.rs", "// My plugin\nfn main() {}\n"),
    (".github/workflows/release.yml", "name: my-plugin\n"),
];

pub(super) fn make(dir: &Path, id: &str) -> anyhow::Result<String> {
    let template = tempfile::tempdir()?;
    // The clone's own data is not part of the template.
    for (file, text) in TEMPLATE.into_iter().chain([(".git/config", "my-plugin")]) {
        let path = template.path().join(file);
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(path, text)?;
    }
    new(&New {
        id: id.to_owned(),
        name: None,
        dir: Some(dir.to_owned()),
        template: Some(template.path().to_owned()),
    })
}

pub(super) fn pack_for(dir: &Path, target: &str, include: &[&str]) -> anyhow::Result<String> {
    pack(&Pack {
        dir: dir.to_owned(),
        target: Some(target.to_owned()),
        binary: Some(dir.join("program")),
        include: include.iter().map(PathBuf::from).collect(),
        out: None,
    })
}

/// A key pair in this folder.
pub(super) fn author(dir: &Path, name: &str) -> PathBuf {
    let file = dir.join(name);
    keygen(&Keygen { file: file.clone() }).unwrap();
    file
}

#[test]
fn the_template_becomes_a_plugin_with_the_new_id() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("p");
    make(&dir, "star-counter").unwrap();
    let read = |file: &str| fs::read_to_string(dir.join(file)).unwrap();
    let manifest = PluginManifest::parse_validated(&read("plugin.toml")).unwrap();
    assert_eq!(manifest.id, "star-counter");
    assert_eq!(manifest.name, "Star counter");
    assert_eq!(
        manifest.entry_for("x86_64-pc-windows-msvc"),
        Some("star-counter.exe")
    );
    assert_eq!(read("src/main.rs"), "// Star counter\nfn main() {}\n");
    assert!(!dir.join(".git").exists());
    for (file, _) in TEMPLATE {
        assert!(!read(file).contains(TEMPLATE_ID), "{file}");
    }
    // Nothing is overwritten, and an impossible id creates nothing.
    assert!(make(&dir, "star-counter").is_err());
    assert!(make(&temp.path().join("q"), "Star Counter").is_err());
    assert!(!temp.path().join("q").exists());
}

#[test]
fn a_downloaded_template_is_unpacked() {
    let pack = |names: &[&str]| {
        let mut archive = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::fast(),
        ));
        for name in names {
            let mut header = tar::Header::new_gnu();
            // Not `set_path`, which refuses the bad names itself.
            header.as_old_mut().name[..name.len()].copy_from_slice(name.as_bytes());
            header.set_size(4);
            header.set_cksum();
            archive.append(&header, &b"text"[..]).unwrap();
        }
        archive.into_inner().unwrap().finish().unwrap()
    };
    let files = unpack_template(&pack(&[
        "repo-5da80d9/plugin.toml",
        "repo-5da80d9/src/main.rs",
    ]));
    let text = |name: &str| (name.to_owned(), "text".to_owned());
    assert_eq!(files.unwrap(), [text("plugin.toml"), text("src/main.rs")]);
    assert!(unpack_template(&pack(&["repo/../../evil"])).is_err());
    assert!(unpack_template(&pack(&["evil"])).is_err());
    assert!(unpack_template(b"no archive").is_err());
}

#[test]
fn a_package_is_packed_signed_checked_and_listed() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("p");
    make(&dir, "star-counter").unwrap();
    fs::write(dir.join("program"), b"program").unwrap();
    fs::create_dir_all(dir.join("data/deep")).unwrap();
    fs::write(dir.join("data/deep/x.txt"), b"x").unwrap();
    let (windows, linux) = ("x86_64-pc-windows-msvc", "aarch64-unknown-linux-gnu");
    pack_for(&dir, windows, &["data"]).unwrap();
    pack_for(&dir, linux, &["data"]).unwrap();
    let packed = pack_for(&dir, linux, &["data"]).unwrap();
    assert!(packed.contains("(4 files)"), "{packed}");
    assert!(pack_for(&dir, linux, &["../p"]).is_err());
    assert!(pack_for(&dir, "riscv", &[]).is_err());

    let dist = dir.join("dist");
    let archives = vec![
        dist.join(format!("star-counter-0.1.0-{windows}.zip")),
        dist.join(format!("star-counter-0.1.0-{linux}.tar.gz")),
    ];
    let sums = fs::read_to_string(dist.join(SUMS)).unwrap();
    assert_eq!(sums.lines().count(), 2, "{sums}");
    for archive in &archives {
        assert!(sums.contains(&file_sha256(archive).unwrap()));
    }

    let key = temp.path().join("author.key");
    let made = keygen(&Keygen { file: key.clone() }).unwrap();
    assert!(keygen(&Keygen { file: key.clone() }).is_err());
    let public = format!("{}.pub", key.display());
    assert!(made.contains(&public_key(&public).unwrap()));
    let check = || {
        verify(&Verify {
            archives: archives.clone(),
            public_key: public.clone(),
        })
    };
    assert!(check().is_err(), "not signed yet");
    let signing = Sign {
        archives: archives.clone(),
        key: Some(key),
    };
    sign(&signing).unwrap();
    assert_eq!(check().unwrap().lines().count(), 2);

    let file = temp.path().join("star-counter.toml");
    let mut entry = Entry {
        archives: archives.clone(),
        public_key: public.clone(),
        url: None,
        file: Some(file.clone()),
        description: None,
        category: vec!["analysis".to_owned()],
    };
    assert!(catalog_entry(&entry).is_err(), "no description");
    entry.description = Some("Counts stars.".to_owned());
    catalog_entry(&entry).unwrap();
    let read = || CatalogEntry::parse(&fs::read_to_string(&file).unwrap()).unwrap();
    let first = read();
    assert_eq!(first.owner, "your-name");
    assert_eq!(first.releases.len(), 1);
    assert_eq!(first.releases[0].assets.len(), 2);
    assert_eq!(
        first.releases[0].assets[0].url,
        format!(
            "https://github.com/your-name/star-counter/releases/download/v0.1.0/\
             star-counter-0.1.0-{linux}.tar.gz"
        )
    );
    // The same release again replaces the old one, a new version is added.
    entry.description = None;
    catalog_entry(&entry).unwrap();
    assert_eq!(read(), first);
    let manifest = fs::read_to_string(dir.join("plugin.toml")).unwrap();
    fs::write(
        dir.join("plugin.toml"),
        manifest.replace("version = \"0.1.0\"", "version = \"0.2.0\""),
    )
    .unwrap();
    pack_for(&dir, linux, &[]).unwrap();
    let newer = dist.join(format!("star-counter-0.2.0-{linux}.tar.gz"));
    sign(&Sign {
        archives: vec![newer.clone()],
        key: signing.key,
    })
    .unwrap();
    entry.archives = vec![newer];
    catalog_entry(&entry).unwrap();
    assert_eq!(read().releases.len(), 2);

    // A changed package fails, and packing again removes the old signature.
    fs::write(&archives[1], b"something else").unwrap();
    assert!(check().is_err());
    sign(&Sign {
        archives: vec![dist.join(format!("star-counter-0.2.0-{linux}.tar.gz"))],
        key: Some(temp.path().join("author.key")),
    })
    .unwrap();
    pack_for(&dir, linux, &["data"]).unwrap();
    assert!(!signature_file(&dist.join(format!("star-counter-0.2.0-{linux}.tar.gz"))).exists());
}
