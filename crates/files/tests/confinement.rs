// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Root-confinement tests for every read and write operation.
//!
//! Layout: `<tmp>/root` is the configured root; `<tmp>/secret.txt` and `<tmp>/outside/` lie
//! outside it and must never be read, listed, created, renamed or deleted.

use ferrosky_files::FileBrowser;
use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::path::Path;

struct Fixture {
    tmp: tempfile::TempDir,
    store: FileBrowser,
}

const SECRET: &[u8] = b"outside-the-root";

fn fixture() -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(tmp.path().join("root/sub")).unwrap();
    std::fs::create_dir_all(tmp.path().join("outside")).unwrap();
    std::fs::write(tmp.path().join("secret.txt"), SECRET).unwrap();
    std::fs::write(tmp.path().join("outside/secret.txt"), SECRET).unwrap();
    std::fs::write(tmp.path().join("root/inside.txt"), b"inside").unwrap();
    std::fs::write(tmp.path().join("root/sub/deep.txt"), b"deep").unwrap();
    let store = FileBrowser::open_roots(&BTreeMap::from([(
        "images".to_owned(),
        tmp.path().join("root"),
    )]))
    .unwrap();
    Fixture { tmp, store }
}

impl Fixture {
    fn outside(&self) -> &Path {
        self.tmp.path()
    }

    /// Nothing outside the root changed and the root holds no unexpected entries.
    fn assert_untouched(&self, context: &str) {
        assert_eq!(
            std::fs::read(self.outside().join("secret.txt")).unwrap(),
            SECRET,
            "{context}"
        );
        assert_eq!(
            std::fs::read(self.outside().join("outside/secret.txt")).unwrap(),
            SECRET,
            "{context}"
        );
        let mut top: Vec<_> = std::fs::read_dir(self.outside())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        top.sort();
        assert_eq!(top, ["outside", "root", "secret.txt"], "{context}");
        let mut outer: Vec<_> = std::fs::read_dir(self.outside().join("outside"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        outer.sort();
        assert_eq!(outer, ["secret.txt"], "{context}");
        let mut root: Vec<_> = std::fs::read_dir(self.outside().join("root"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        root.sort();
        assert_eq!(root, ["inside.txt", "sub"], "{context}");
    }

    /// Run every operation against `path` and require that all of them refuse.
    fn assert_refused(&self, path: &str) {
        let shown = format!("{path:?}");
        let store = &self.store;
        assert!(store.stat("images", path).is_err(), "stat {shown}");
        assert!(
            store.list("images", path, None, 10).is_err(),
            "list {shown}"
        );
        assert!(store.read("images", path).is_err(), "read {shown}");
        assert!(
            store.open_image("images", path, None).is_err(),
            "open_image {shown}"
        );
        assert!(store.mkdir("images", path).is_err(), "mkdir {shown}");
        assert!(store.delete("images", path).is_err(), "delete {shown}");
        assert!(
            store.rename("images", path, "moved").is_err(),
            "rename from {shown}"
        );
        assert!(
            store.rename("images", "inside.txt", path).is_err(),
            "rename to {shown}"
        );
        assert!(
            store.begin_upload("images", path).is_err(),
            "upload {shown}"
        );
        self.assert_untouched(&shown);
    }
}

#[test]
fn rejects_traversal_absolute_drive_unc_and_device_paths() {
    let long_name = "a".repeat(300);
    let long_path = format!("{}/x", "d/".repeat(3000));
    let nul = "a\0b";
    let cases = [
        // Parent traversal in every position.
        "..",
        "../secret.txt",
        "../outside/secret.txt",
        "../root/inside.txt",
        "sub/../../secret.txt",
        "sub/..",
        "sub/../inside.txt",
        "a/b/../../../secret.txt",
        "....//secret.txt",
        "..\\secret.txt",
        "sub\\..\\..\\secret.txt",
        "../",
        "./..",
        "...",
        "..;/secret.txt",
        // Current directory components.
        ".",
        "./inside.txt",
        "sub/./deep.txt",
        "sub/.",
        // Absolute and rooted paths.
        "/",
        "/secret.txt",
        "/etc/passwd",
        "//secret.txt",
        "\\secret.txt",
        "\\\\secret.txt",
        // Drive letters and drive-relative paths.
        "C:",
        "C:/",
        "C:\\Windows",
        "C:/Windows/win.ini",
        "c:secret.txt",
        "Z:\\",
        // UNC and device namespaces.
        "\\\\server\\share\\x",
        "//server/share/x",
        "\\\\?\\C:\\Windows",
        "\\\\?\\UNC\\server\\share",
        "\\\\.\\C:\\",
        "\\\\.\\PhysicalDrive0",
        "//?/C:/Windows",
        "//./pipe/x",
        // Reserved Windows device names, any case, with extensions and dots.
        "NUL",
        "nul.txt",
        "CON",
        "con.fits",
        "Aux",
        "prn",
        "COM1",
        "com9.txt",
        "LPT1",
        "lpt3.log",
        "CONIN$",
        "CONOUT$",
        "sub/NUL",
        "COM\u{b9}",
        // Alternate data streams and wildcards.
        "inside.txt:stream",
        "inside.txt::$DATA",
        "sub::$INDEX_ALLOCATION",
        "in*",
        "in?ide.txt",
        "in<side",
        "in>side",
        "in|side",
        "in\"side",
        // Trailing dots and spaces are normalised away by Windows and are refused.
        "inside.txt.",
        "inside.txt ",
        "sub.",
        "sub ",
        "sub/ ",
        "sub/deep.txt.",
        // Control characters and NUL.
        nul,
        "a\nb",
        "a\rb",
        "a\tb",
        "\u{7f}",
        "\u{1b}[0m",
        // Empty components.
        "sub//deep.txt",
        "sub/",
        "/sub",
        // Overlong input.
        long_name.as_str(),
        long_path.as_str(),
        // Internal names must never be addressable.
        ".ferrosky-0123.part",
        "sub/.ferrosky-x.part",
    ];
    let fixture = fixture();
    for case in cases {
        fixture.assert_refused(case);
    }
    // Empty path is only valid for listing the root.
    let empty = "";
    assert!(fixture.store.read("images", empty).is_err());
    assert!(fixture.store.open_image("images", empty, None).is_err());
    assert!(fixture.store.mkdir("images", empty).is_err());
    assert!(fixture.store.delete("images", empty).is_err());
    assert!(fixture.store.rename("images", empty, "x").is_err());
    assert!(fixture.store.rename("images", "sub", empty).is_err());
    assert!(fixture.store.begin_upload("images", empty).is_err());
    fixture.assert_untouched("empty path");
}

#[test]
fn refuses_traversal_with_unusual_encodings_literally() {
    // The HTTP layer decodes percent escapes once. What reaches the store afterwards is
    // matched literally: an escape sequence is an ordinary file name inside the root, so
    // it can never resolve to a parent.
    let fixture = fixture();
    for case in [
        "%2e%2e/secret.txt",
        "%2e%2e%2fsecret.txt",
        "..%2fsecret.txt",
        "%252e%252e/secret.txt",
        "%c0%ae%c0%ae/secret.txt",
        "\u{ff0e}\u{ff0e}/secret.txt",
        "\u{2024}\u{2024}/secret.txt",
        "..\u{ff0f}secret.txt",
        "PROGRA~1",
        "SECRET~1.TXT",
    ] {
        let error = fixture.store.read("images", case).unwrap_err();
        assert!(
            matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::InvalidInput
            ),
            "{case:?}: {error:?}"
        );
        assert!(fixture.store.stat("images", case).is_err(), "{case:?}");
        fixture.assert_untouched(case);
    }
}

#[test]
fn unknown_and_malformed_root_aliases_are_not_found() {
    let fixture = fixture();
    for alias in [
        "IMAGES",
        "Images",
        "images ",
        " images",
        "",
        "..",
        "../root",
        "images/..",
        "images/sub",
        "root",
        "C:",
        "\\\\server\\share",
        "images\0",
    ] {
        let error = fixture.store.stat(alias, "inside.txt").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound, "{alias:?}");
        assert!(fixture.store.list(alias, "", None, 5).is_err(), "{alias:?}");
        assert!(
            fixture.store.read(alias, "inside.txt").is_err(),
            "{alias:?}"
        );
        assert!(fixture.store.mkdir(alias, "x").is_err(), "{alias:?}");
        assert!(
            fixture.store.delete(alias, "inside.txt").is_err(),
            "{alias:?}"
        );
        assert!(
            fixture.store.rename(alias, "inside.txt", "b").is_err(),
            "{alias:?}"
        );
        assert!(fixture.store.begin_upload(alias, "x").is_err(), "{alias:?}");
        assert!(
            fixture.store.open_image(alias, "x.fits", None).is_err(),
            "{alias:?}"
        );
    }
    fixture.assert_untouched("aliases");
}

#[test]
fn rejects_unsafe_root_configuration() {
    let tmp = tempfile::tempdir().unwrap();
    for alias in ["", "a/b", "a b", "..", "a.b", "é", &"x".repeat(65)] {
        let result =
            FileBrowser::open_roots(&BTreeMap::from([(alias.to_owned(), tmp.path().to_owned())]));
        assert!(result.is_err(), "{alias:?}");
    }
    for path in ["relative", "./relative", "..", ""] {
        let result = FileBrowser::open_roots(&BTreeMap::from([("ok".to_owned(), path.into())]));
        assert!(result.is_err(), "{path:?}");
    }
    // A missing root directory is an error, never created.
    assert!(
        FileBrowser::open_roots(&BTreeMap::from([(
            "ok".to_owned(),
            tmp.path().join("missing"),
        )]))
        .is_err()
    );
    assert!(!tmp.path().join("missing").exists());
}

#[test]
fn legitimate_paths_still_work() {
    let fixture = fixture();
    let store = &fixture.store;
    let mut content = Vec::new();
    store
        .read("images", "sub/deep.txt")
        .unwrap()
        .read_to_end(&mut content)
        .unwrap();
    assert_eq!(content, b"deep");
    // Case variants are ordinary names: they resolve inside the root (case-insensitive file
    // systems) or are not found, and never anywhere else.
    for variant in ["INSIDE.TXT", "Sub/Deep.TXT", "SUB"] {
        match store.stat("images", variant) {
            Ok(entry) => assert!(entry.size_bytes.is_some() || entry.directory),
            Err(error) => assert_eq!(error.kind(), io::ErrorKind::NotFound, "{variant}"),
        }
    }
    let (names, more) = store.list("images", "", None, 10).unwrap();
    assert!(!more);
    assert_eq!(
        names.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
        ["inside.txt", "sub"]
    );
    // Unicode names that are not path syntax are fine.
    store.mkdir("images", "Ünïcode-ディレクトリ").unwrap();
    let (mut file, upload) = store
        .begin_upload("images", "Ünïcode-ディレクトリ/ok.txt")
        .unwrap();
    file.write_all(b"ok").unwrap();
    upload.commit(file).unwrap();
    store
        .delete("images", "Ünïcode-ディレクトリ/ok.txt")
        .unwrap();
    store.delete("images", "Ünïcode-ディレクトリ").unwrap();
}

#[test]
fn write_operations_cannot_touch_files_outside_the_root() {
    let fixture = fixture();
    let store = &fixture.store;
    // Upload into a parent or sibling.
    for target in [
        "../planted.txt",
        "sub/../../planted.txt",
        "../outside/planted.txt",
    ] {
        assert!(store.begin_upload("images", target).is_err(), "{target}");
    }
    // Rename out of and into the root.
    assert!(
        store
            .rename("images", "inside.txt", "../moved.txt")
            .is_err()
    );
    assert!(
        store
            .rename("images", "../secret.txt", "taken.txt")
            .is_err()
    );
    assert!(
        store
            .rename("images", "inside.txt", "../outside/inside.txt")
            .is_err()
    );
    // Delete outside files and the root itself.
    assert!(store.delete("images", "../secret.txt").is_err());
    assert!(store.delete("images", "../root").is_err());
    assert!(store.delete("images", "../outside").is_err());
    assert!(store.delete("images", "").is_err());
    // Directories.
    assert!(store.mkdir("images", "../newdir").is_err());
    assert!(store.mkdir("images", "sub/../../newdir").is_err());
    fixture.assert_untouched("write operations");
    assert!(fixture.outside().join("root/inside.txt").exists());
}

#[test]
fn failed_upload_leaves_no_partial_file_and_inner_names_are_hidden() {
    let fixture = fixture();
    let store = &fixture.store;
    let (mut file, upload) = store.begin_upload("images", "sub/new.bin").unwrap();
    file.write_all(b"partial").unwrap();
    let listing = store.list("images", "sub", None, 10).unwrap().0;
    assert_eq!(
        listing.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
        ["deep.txt"]
    );
    drop(file);
    drop(upload);
    assert_eq!(
        std::fs::read_dir(fixture.outside().join("root/sub"))
            .unwrap()
            .count(),
        1
    );
    // Uploads never overwrite a directory.
    assert!(
        store
            .begin_upload("images", "sub")
            .and_then(|(file, upload)| upload.commit(file))
            .is_err()
    );
    assert!(fixture.outside().join("root/sub/deep.txt").exists());
}

#[test]
fn downloads_and_decodes_reject_directories_and_non_images() {
    let fixture = fixture();
    let store = &fixture.store;
    assert!(store.read("images", "sub").is_err());
    assert_eq!(
        store
            .open_image("images", "inside.txt", None)
            .unwrap_err()
            .kind(),
        io::ErrorKind::Unsupported
    );
    // RAW without a configured library is Unsupported, not a path error.
    std::fs::write(fixture.outside().join("root/x.cr2"), b"II*\0").unwrap();
    assert_eq!(
        store
            .open_image("images", "x.cr2", None)
            .unwrap_err()
            .kind(),
        io::ErrorKind::Unsupported
    );
    // A garbage FITS file is an InvalidData error without panicking.
    std::fs::write(fixture.outside().join("root/bad.fits"), b"not fits").unwrap();
    assert!(store.open_image("images", "bad.fits", None).is_err());
    std::fs::write(fixture.outside().join("root/bad.xisf"), b"XISF0100").unwrap();
    assert!(store.open_image("images", "bad.xisf", None).is_err());
    std::fs::write(fixture.outside().join("root/bad.tif"), b"II*\0\x08\0\0\0").unwrap();
    assert!(store.open_image("images", "bad.tif", None).is_err());
}

/// Create a directory link to `target` at `link`. Returns `false` when the platform or
/// privileges do not allow it.
fn make_dir_link(target: &Path, link: &Path) -> bool {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).is_ok()
    }
    #[cfg(windows)]
    {
        // A junction needs no privilege; a symbolic link needs developer mode.
        let junction = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()
            .is_ok_and(|output| output.status.success());
        junction || std::os::windows::fs::symlink_dir(target, link).is_ok()
    }
}

fn make_file_link(target: &Path, link: &Path) -> bool {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).is_ok()
    }
    #[cfg(windows)]
    {
        std::os::windows::fs::symlink_file(target, link).is_ok()
    }
}

#[test]
fn directory_links_to_the_outside_are_not_followed() {
    let fixture = fixture();
    let link = fixture.outside().join("root/escape");
    if !make_dir_link(&fixture.outside().join("outside"), &link) {
        eprintln!("SKIPPED: cannot create directory links on this host");
        return;
    }
    let store = &fixture.store;
    for path in ["escape/secret.txt", "escape/new", "escape/sub/x"] {
        assert!(store.list("images", path, None, 10).is_err(), "list {path}");
        assert!(store.read("images", path).is_err(), "read {path}");
        assert!(
            store.open_image("images", path, None).is_err(),
            "open {path}"
        );
        assert!(store.mkdir("images", path).is_err(), "mkdir {path}");
        assert!(store.begin_upload("images", path).is_err(), "upload {path}");
        assert!(
            store.rename("images", "inside.txt", path).is_err(),
            "rename to {path}"
        );
        assert!(
            store.rename("images", path, "taken").is_err(),
            "rename from {path}"
        );
    }
    // The link itself is never followed for reading or listing.
    assert!(store.list("images", "escape", None, 10).is_err());
    assert!(store.read("images", "escape").is_err());
    assert!(store.open_image("images", "escape", None).is_err());
    assert!(store.mkdir("images", "escape").is_err());
    assert!(store.delete("images", "escape/secret.txt").is_err());
    assert_eq!(
        std::fs::read(fixture.outside().join("outside/secret.txt")).unwrap(),
        SECRET
    );
    assert!(!fixture.outside().join("outside/new").exists());
    assert!(!fixture.outside().join("outside/taken").exists());
    assert!(fixture.outside().join("root/inside.txt").exists());
    // The link itself is not a listable entry that leaks its target.
    let (entries, _) = store.list("images", "", None, 20).unwrap();
    for entry in entries.iter().filter(|e| e.name == "escape") {
        assert!(entry.size_bytes.is_none());
    }
}

#[test]
fn file_links_to_the_outside_are_not_followed() {
    let fixture = fixture();
    let link = fixture.outside().join("root/leak.txt");
    if !make_file_link(&fixture.outside().join("secret.txt"), &link) {
        eprintln!("SKIPPED: cannot create file symlinks on this host");
        return;
    }
    let store = &fixture.store;
    assert!(store.read("images", "leak.txt").is_err());
    assert!(store.open_image("images", "leak.txt", None).is_err());
    assert!(
        !store
            .list("images", "", None, 20)
            .unwrap()
            .0
            .iter()
            .any(|entry| entry.name == "leak.txt" && entry.size_bytes.is_some())
    );
    // Deleting a link removes only the link.
    let _ = store.delete("images", "leak.txt");
    assert_eq!(
        std::fs::read(fixture.outside().join("secret.txt")).unwrap(),
        SECRET
    );
}

#[cfg(unix)]
#[test]
fn symlink_loops_and_dangling_links_fail_cleanly() {
    let fixture = fixture();
    let root = fixture.outside().join("root");
    std::os::unix::fs::symlink("loop2", root.join("loop1")).unwrap();
    std::os::unix::fs::symlink("loop1", root.join("loop2")).unwrap();
    std::os::unix::fs::symlink("missing", root.join("dangling")).unwrap();
    std::os::unix::fs::symlink("../secret.txt", root.join("relative-escape")).unwrap();
    std::os::unix::fs::symlink("/etc/passwd", root.join("absolute-escape")).unwrap();
    for name in ["loop1", "dangling", "relative-escape", "absolute-escape"] {
        assert!(fixture.store.read("images", name).is_err(), "{name}");
        assert!(
            fixture.store.open_image("images", name, None).is_err(),
            "{name}"
        );
        assert!(fixture.store.stat("images", name).is_err(), "{name}");
        assert!(
            fixture
                .store
                .begin_upload("images", &format!("{name}/x"))
                .is_err()
        );
    }
    assert_eq!(
        std::fs::read(fixture.outside().join("secret.txt")).unwrap(),
        SECRET
    );
}
