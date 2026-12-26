// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use std::{io, path::Path};

const ICON: &str = "../../assets/icons/windows/ferrosky.ico";
const MANIFEST: &str = r#"<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="asInvoker" uiAccess="false"/>
      </requestedPrivileges>
    </security>
  </trustInfo>
</assembly>"#;

// Keep the licensed data separate from the executable. Cargo's hashed build
// directories can have different depths depending on the artifact layout.
fn stage_catalog() -> io::Result<()> {
    let output = std::env::var_os("OUT_DIR").ok_or_else(|| io::Error::other("missing OUT_DIR"))?;
    let profile = Path::new(&output)
        .ancestors()
        .find(|path| path.file_name().is_some_and(|name| name == "build"))
        .and_then(Path::parent)
        .ok_or_else(|| io::Error::other("cannot locate Cargo profile directory"))?;
    let catalog = profile.join("ferrosky-catalog");
    std::fs::create_dir_all(&catalog)?;
    for name in [
        "dso.fskpack",
        "hyg.fskpack",
        "dso.manifest.json",
        "hyg.manifest.json",
        "LICENSE",
        "NOTICE",
    ] {
        let source = Path::new("../../assets/catalog").join(name);
        println!("cargo::rerun-if-changed={}", source.display());
        let part = catalog.join(format!("{name}.part"));
        std::fs::copy(source, &part)?;
        std::fs::rename(part, catalog.join(name))?;
    }
    Ok(())
}

fn main() -> io::Result<()> {
    stage_catalog()?;
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return Ok(());
    }

    println!("cargo::rerun-if-changed={ICON}");
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(ICON);
    let icon = path
        .to_str()
        .ok_or_else(|| io::Error::other("Windows icon path is not UTF-8"))?;
    winresource::WindowsResource::new()
        .set_icon(icon)
        .set_manifest(MANIFEST)
        .compile_for("ferroskyd")
}
