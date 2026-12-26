// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! How the running program came onto this computer, which decides how it can be replaced.

use std::path::{Path, PathBuf};

/// The desktop app where it is a package of its own.
pub const GUI_PACKAGE: &str = "ferrosky-gui";
/// Everything else, or the whole suite in one file.
pub const MAIN_PACKAGE: &str = "ferrosky";

/// Kind of installation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Installation {
    /// Packages of Debian, Ubuntu or Raspberry Pi OS.
    Deb,
    /// Packages of Arch Linux or a relative.
    Pacman,
    /// Windows installer.
    Msi,
    /// One file on Linux, at this place.
    AppImage(PathBuf),
    /// Disk image on macOS.
    Dmg,
    /// Unpacked by hand or built from source.
    Other,
}

impl Installation {
    /// Look at the running program.
    #[must_use]
    pub fn detect() -> Self {
        let Ok(exe) = std::env::current_exe() else {
            return Self::Other;
        };
        let image = std::env::var_os("APPIMAGE").map(PathBuf::from);
        Self::of(&exe, image, Path::new("/"))
    }

    fn of(exe: &Path, image: Option<PathBuf>, root: &Path) -> Self {
        let dir = exe.parent().unwrap_or(exe);
        if cfg!(windows) {
            // The installer writes this file; the service runs one directory below.
            let installed = [Some(dir), dir.parent()]
                .into_iter()
                .flatten()
                .any(|dir| dir.join(crate::setup::FILE).is_file());
            return if installed { Self::Msi } else { Self::Other };
        }
        if cfg!(target_os = "macos") {
            return if dir.ends_with("Contents/MacOS") {
                Self::Dmg
            } else {
                Self::Other
            };
        }
        if let Some(image) = image.filter(|image| image.is_file()) {
            return Self::AppImage(image);
        }
        if dir != Path::new("/usr/bin") {
            return Self::Other;
        }
        if dpkg_has(root, MAIN_PACKAGE) {
            Self::Deb
        } else if pacman_has(root, MAIN_PACKAGE) {
            Self::Pacman
        } else {
            Self::Other
        }
    }

    /// Name of the file format in a release.
    #[must_use]
    pub fn format(&self) -> Option<&'static str> {
        match self {
            Self::Deb => Some("deb"),
            Self::Pacman => Some("pacman"),
            Self::Msi => Some("msi"),
            Self::AppImage(_) => Some("appimage"),
            Self::Dmg => Some("dmg"),
            Self::Other => None,
        }
    }

    /// Installed by the package manager of a Linux distribution.
    #[must_use]
    pub fn is_linux_package(&self) -> bool {
        matches!(self, Self::Deb | Self::Pacman)
    }

    /// The parts of Ferrosky that are installed. They always change together.
    #[must_use]
    pub fn components(&self) -> Vec<&'static str> {
        let root = Path::new("/");
        let desktop = match self {
            Self::Deb => dpkg_has(root, GUI_PACKAGE),
            Self::Pacman => pacman_has(root, GUI_PACKAGE),
            _ => false,
        };
        let mut components = vec![MAIN_PACKAGE];
        if desktop {
            components.push(GUI_PACKAGE);
        }
        components
    }
}

fn dpkg_has(root: &Path, package: &str) -> bool {
    root.join(format!("var/lib/dpkg/info/{package}.list"))
        .is_file()
}

/// pacman keeps one directory `<name>-<version>-<release>` per package.
fn pacman_has(root: &Path, package: &str) -> bool {
    std::fs::read_dir(root.join("var/lib/pacman/local")).is_ok_and(|entries| {
        entries.flatten().any(|entry| {
            let name = entry.file_name();
            let mut parts = name.to_str().unwrap_or_default().rsplitn(3, '-');
            parts.nth(2) == Some(package)
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_packages_of_a_distribution() {
        let root = tempfile::tempdir().unwrap();
        let local = root.path().join("var/lib/pacman/local");
        std::fs::create_dir_all(local.join("ferrosky-gui-0.3.0-1")).unwrap();
        assert!(!pacman_has(root.path(), MAIN_PACKAGE));
        assert!(pacman_has(root.path(), GUI_PACKAGE));
        std::fs::create_dir_all(local.join("ferrosky-0.3.0-1")).unwrap();
        assert!(pacman_has(root.path(), MAIN_PACKAGE));

        let info = root.path().join("var/lib/dpkg/info");
        std::fs::create_dir_all(&info).unwrap();
        std::fs::write(info.join("ferrosky.list"), "").unwrap();
        assert!(dpkg_has(root.path(), MAIN_PACKAGE));
        assert!(!dpkg_has(root.path(), GUI_PACKAGE));
    }

    #[cfg(windows)]
    #[test]
    fn the_windows_installer_leaves_its_file() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("ferrosky.exe");
        let service = dir.path().join("service").join("ferroskyd.exe");
        let of = |exe: &Path| Installation::of(exe, None, Path::new("/"));
        assert_eq!(of(&exe), Installation::Other);
        std::fs::write(dir.path().join("setup.toml"), "").unwrap();
        assert_eq!(of(&exe), Installation::Msi);
        assert_eq!(of(&service), Installation::Msi);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_program_beside_the_package_manager_is_not_a_package() {
        let root = tempfile::tempdir().unwrap();
        let info = root.path().join("var/lib/dpkg/info");
        std::fs::create_dir_all(&info).unwrap();
        std::fs::write(info.join("ferrosky.list"), "").unwrap();
        let of = |exe: &str| Installation::of(Path::new(exe), None, root.path());
        assert_eq!(of("/usr/bin/ferroskyd"), Installation::Deb);
        assert_eq!(of("/home/me/ferroskyd"), Installation::Other);
    }
}
