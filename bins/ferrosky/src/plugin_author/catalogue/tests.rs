// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use super::*;
use crate::plugin_author::tests::{author, make, pack_for};
use crate::plugin_author::{Entry, Keygen, catalog_entry, keygen};
use std::io::{BufRead as _, BufReader};

/// A web server for the files of a folder.
fn serve(folder: PathBuf) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
            let request = lines.next().unwrap().unwrap();
            while lines.next().is_some_and(|line| !line.unwrap().is_empty()) {}
            let name = request.split(' ').nth(1).unwrap().trim_start_matches('/');
            let (status, body) = match fs::read(folder.join(name)) {
                Ok(body) => ("200 OK", body),
                Err(_) => ("404 Not Found", Vec::new()),
            };
            write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .unwrap();
            stream.write_all(&body).unwrap();
        }
    });
    url
}

#[test]
fn a_catalogue_is_checked_and_signed() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let project = root.join("star-counter");
    make(&project, "star-counter").unwrap();
    fs::write(project.join("program"), b"program").unwrap();
    let dist = project.join("dist");
    let url = serve(dist.clone());
    let key = author(root, "author.key");

    let (old, new) = (root.join("old"), root.join("new"));
    for checkout in [&old, &new] {
        fs::create_dir_all(checkout.join("plugins")).unwrap();
        fs::write(checkout.join("plugins/.gitkeep"), "").unwrap();
    }
    let target = "x86_64-unknown-linux-gnu";
    let file = new.join("plugins/star-counter.toml");
    let release = |version: &str| {
        let manifest = fs::read_to_string(project.join("plugin.toml")).unwrap();
        let lines = manifest.lines().map(|line| {
            if line.starts_with("version = ") {
                format!("version = \"{version}\"")
            } else {
                line.to_owned()
            }
        });
        let manifest = lines.collect::<Vec<_>>().join("\n");
        fs::write(project.join("plugin.toml"), manifest).unwrap();
        pack_for(&project, target, &[]).unwrap();
        let archive = dist.join(format!("star-counter-{version}-{target}.tar.gz"));
        crate::plugin_author::sign(&crate::plugin_author::Sign {
            archives: vec![archive.clone()],
            key: Some(key.clone()),
        })
        .unwrap();
        catalog_entry(&Entry {
            archives: vec![archive.clone()],
            public_key: format!("{}.pub", key.display()),
            url: Some(url.clone()),
            file: Some(file.clone()),
            description: Some("Counts stars.".to_owned()),
            category: Vec::new(),
        })
        .unwrap();
        archive
    };
    let run = || {
        check(&Check {
            dir: new.clone(),
            base: Some(old.clone()),
            offline: false,
        })
    };

    let first = release("0.1.0");
    assert!(run().unwrap().contains("1 new packages checked"));
    // The file on the server is another one than the entry says.
    let good = fs::read(&first).unwrap();
    fs::write(&first, vec![0; good.len()]).unwrap();
    assert!(run().is_err());
    fs::write(&first, good).unwrap();

    // The next release: only the new package is downloaded.
    fs::copy(&file, old.join("plugins/star-counter.toml")).unwrap();
    assert!(run().unwrap().contains("0 new packages"));
    release("0.2.0");
    assert!(run().unwrap().contains("1 new packages"));

    let index_key = root.join("catalog.key");
    let made = keygen(&Keygen {
        file: index_key.clone(),
    })
    .unwrap();
    let out = root.join("index.json");
    let wrote = index(&Index {
        dir: new.clone(),
        out: out.clone(),
        key: Some(index_key),
    })
    .unwrap();
    let public = wrote.rsplit(' ').next().unwrap();
    assert!(made.contains(public));
    let signature = fs::read_to_string(signature_file(&out)).unwrap();
    let bytes = fs::read(&out).unwrap();
    let index = verify_index(&bytes, &signature, public).unwrap();
    assert_eq!(index.entries[0].releases.len(), 2);
    let changed = String::from_utf8(bytes)
        .unwrap()
        .replace("Counts", "Steals");
    assert!(verify_index(changed.as_bytes(), &signature, public).is_err());

    bad_changes_are_refused(&old, &new, public);
}

/// Taking over an id, changing a release and stray files. `new` has two releases, `old` the first.
fn bad_changes_are_refused(old: &Path, new: &Path, other_key: &str) {
    let refused = |words: &str| {
        let result = check(&Check {
            dir: new.to_owned(),
            base: Some(old.to_owned()),
            offline: true,
        });
        let error = format!("{:#}", result.unwrap_err());
        assert!(error.contains(words), "{error}");
    };
    let file = new.join("plugins/star-counter.toml");
    let entry = CatalogEntry::parse(&fs::read_to_string(&file).unwrap()).unwrap();
    let change = |edit: &dyn Fn(&mut CatalogEntry)| {
        let mut entry = entry.clone();
        edit(&mut entry);
        fs::write(&file, toml::to_string(&entry).unwrap()).unwrap();
    };
    change(&|entry| entry.repository = "https://github.com/other/star-counter".to_owned());
    refused("belongs to");
    change(&|entry| other_key.clone_into(&mut entry.public_key));
    refused("another public key");
    change(&|entry| entry.releases[0].assets[0].sha256 = "ab".repeat(32));
    refused("raise the version");
    change(&|_| {});
    fs::rename(&file, new.join("plugins/other.toml")).unwrap();
    refused("must be named");
    fs::rename(new.join("plugins/other.toml"), &file).unwrap();
    fs::write(new.join("plugins/run.sh"), "").unwrap();
    refused("does not belong");
    fs::remove_file(new.join("plugins/run.sh")).unwrap();
    fs::remove_file(&file).unwrap();
    refused("to withdraw");

    change(&|entry| entry.releases.clear());
    let out = new.join("index.json");
    let key = Some(author(new, "withdraw.key"));
    let wrote = index(&Index {
        dir: new.to_owned(),
        out,
        key,
    });
    assert!(wrote.unwrap().contains("with 0 plugins"));
}
