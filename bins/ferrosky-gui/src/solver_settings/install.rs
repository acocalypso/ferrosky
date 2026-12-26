// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Explicit local installation of Arcsec's catalogue into a fresh, application-owned data
//! folder. The Skyshot index is installed by the daemon (see `index.rs`).

use super::detect;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub(super) enum Install {
    Arcsec(PathBuf),
}

impl Install {
    pub(super) fn run(self, config: &Path) -> io::Result<PathBuf> {
        let home = config
            .parent()
            .ok_or_else(|| io::Error::other("Missing config directory"))?
            .join("solvers");
        let (name, check): (&str, fn(&Path) -> bool) = match &self {
            Self::Arcsec(_) => ("arcsec-d50", detect::database),
        };
        let dest = home.join(name);
        if check(&dest) {
            return Ok(dest);
        }
        if dest.try_exists()? {
            return Err(io::Error::other(format!(
                "{} already exists",
                dest.display()
            )));
        }
        fs::create_dir_all(&home)?;
        let stage = dest.with_added_extension("part");
        fs::create_dir(&stage)?;
        let result = (|| {
            match self {
                Self::Arcsec(exe) => install_catalog(&exe, &stage)?,
            }
            if !check(&stage) {
                return Err(io::Error::other("Missing catalogue files"));
            }
            fs::rename(&stage, &dest)?;
            Ok(dest)
        })();
        if result.is_err() {
            let _ = fs::remove_dir_all(&stage);
        }
        result
    }
}

fn install_catalog(exe: &Path, stage: &Path) -> io::Result<()> {
    if !detect::program(exe)
        || !exe
            .file_stem()
            .is_some_and(|s| s.eq_ignore_ascii_case("arcsec"))
    {
        return Err(io::Error::other("Select the Arcsec executable first"));
    }
    let mut command = Command::new(exe);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        command.creation_flags(0x0800_0000);
    }
    let status = command
        .args(["catalog", "install", "d50", "--yes", "--dir"])
        .arg(stage)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if !status.success() {
        return Err(io::Error::other(format!("Arcsec D50 ({status})")));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn refuses_untrusted_programs_and_preserves_existing_directory() {
        let root = tempfile::tempdir().unwrap();
        let config = root.path().join("ferroskyd.toml");
        let program = root.path().join("not-arcsec");
        fs::write(&program, b"x").unwrap();
        assert!(Install::Arcsec(program.clone()).run(&config).is_err());
        assert!(!root.path().join("solvers/arcsec-d50.part").exists());
        let target = root.path().join("solvers/arcsec-d50");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("owner"), b"keep").unwrap();
        assert!(Install::Arcsec(program).run(&config).is_err());
        assert_eq!(fs::read(target.join("owner")).unwrap(), b"keep");
    }
}
