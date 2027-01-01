// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Where pictures go: the folder of the profile, a USB drive, or the default folder. A drive can
//! be pulled out or missing one evening, and a night must not fail because of it.

use std::path::{Path, PathBuf};

/// The folders this daemon can choose from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PictureFolders {
    /// The folder on the computer that is always there.
    pub default: PathBuf,
    /// Where the system attaches a USB drive, and the folder for pictures on it.
    pub drive: Option<DriveFolder>,
}

/// The folder for pictures on a drive that is not always there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DriveFolder {
    /// The mount point. It counts only while a drive is attached there.
    pub mount: PathBuf,
    /// The folder for pictures, below `mount`.
    pub pictures: PathBuf,
}

/// Why pictures go to a folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FolderSource {
    /// The active profile names it.
    Profile,
    /// A USB drive is attached.
    Drive,
    /// The default folder.
    Default,
}

/// The folder pictures go to now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PictureFolder {
    /// The folder. It may not exist yet.
    pub path: PathBuf,
    /// Why it was chosen.
    pub source: FolderSource,
    /// The folder of the profile while it cannot be used, for example because its drive is missing.
    pub missing: Option<PathBuf>,
}

impl PictureFolders {
    /// Choose the folder. Looks at the disk but creates nothing.
    #[must_use]
    pub fn choose(&self, wanted: Option<&Path>) -> PictureFolder {
        if let Some(wanted) = wanted
            && usable(wanted)
        {
            return PictureFolder {
                path: wanted.to_path_buf(),
                source: FolderSource::Profile,
                missing: None,
            };
        }
        let missing = wanted.map(Path::to_path_buf);
        if let Some(drive) = &self.drive
            && attached(&drive.mount)
            && usable(&drive.pictures)
        {
            return PictureFolder {
                path: drive.pictures.clone(),
                source: FolderSource::Drive,
                missing,
            };
        }
        PictureFolder {
            path: self.default.clone(),
            source: FolderSource::Default,
            missing,
        }
    }
}

/// Whether the folder is there, or can be made, and takes files.
fn usable(folder: &Path) -> bool {
    let Some(existing) = folder.ancestors().find(|path| path.exists()) else {
        return false; // a drive letter without a drive
    };
    existing.is_dir() && !drive_is_missing(folder, existing) && writable(existing)
}

/// Systems attach removable drives below these folders. Without the drive a folder there would
/// fill the system disk under the name of the drive.
fn drive_is_missing(folder: &Path, existing: &Path) -> bool {
    ["/media", "/run/media", "/Volumes"]
        .iter()
        .any(|home| folder.starts_with(home))
        && on_system_disk(existing)
}

#[cfg(unix)]
fn on_system_disk(path: &Path) -> bool {
    device(path).is_none_or(|own| device(Path::new("/")) == Some(own))
}

#[cfg(not(unix))]
fn on_system_disk(_path: &Path) -> bool {
    false
}

#[cfg(unix)]
fn device(path: &Path) -> Option<u64> {
    use std::os::unix::fs::MetadataExt as _;
    std::fs::metadata(path).ok().map(|found| found.dev())
}

/// Whether another file system than the one of its parent is attached at `mount`.
#[cfg(unix)]
fn attached(mount: &Path) -> bool {
    let parent = mount.parent().and_then(device);
    device(mount).is_some_and(|own| parent.is_some_and(|parent| parent != own))
}

#[cfg(not(unix))]
fn attached(mount: &Path) -> bool {
    mount.is_dir()
}

#[cfg(unix)]
fn writable(folder: &Path) -> bool {
    use rustix::fs::{Access, access};
    access(folder, Access::WRITE_OK | Access::EXEC_OK).is_ok()
}

/// Windows tells only when a file is written. Saving falls back to the default folder then.
#[cfg(not(unix))]
fn writable(_folder: &Path) -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_folder_gives_way_to_the_default() {
        let dir = tempfile::tempdir().unwrap();
        let folders = PictureFolders {
            default: dir.path().join("images"),
            drive: None,
        };
        let plain = folders.choose(None);
        assert_eq!(
            (plain.source, &plain.path, plain.missing),
            (FolderSource::Default, &folders.default, None)
        );

        // A folder that can still be made is fine.
        let wanted = dir.path().join("astro").join("2027");
        let chosen = folders.choose(Some(&wanted));
        assert_eq!(
            (chosen.source, &chosen.path, chosen.missing),
            (FolderSource::Profile, &wanted, None)
        );
        assert!(!wanted.exists());

        // A file in the way, or a drive that is not there.
        std::fs::write(dir.path().join("file"), "x").unwrap();
        let drive = if cfg!(windows) {
            // No computer of ours has all letters in use.
            let letter = ('D'..='Z')
                .rev()
                .find(|c| !Path::new(&format!("{c}:\\")).exists());
            PathBuf::from(format!("{}:\\Astro", letter.unwrap()))
        } else {
            PathBuf::from("/media/no-such-drive/Astro")
        };
        for wanted in [dir.path().join("file").join("m31"), drive] {
            let chosen = folders.choose(Some(&wanted));
            assert_eq!(chosen.source, FolderSource::Default, "{}", wanted.display());
            assert_eq!(chosen.path, folders.default);
            assert_eq!(chosen.missing, Some(wanted));
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_drive_counts_only_while_it_is_attached() {
        let dir = tempfile::tempdir().unwrap();
        let mount = dir.path().join("usb");
        std::fs::create_dir(&mount).unwrap();
        let folders = |mount: PathBuf| PictureFolders {
            default: dir.path().join("images"),
            drive: Some(DriveFolder {
                pictures: mount.join("Ferrosky"),
                mount,
            }),
        };
        // The empty mount point of a drive that was pulled out.
        let chosen = folders(mount).choose(None);
        assert_eq!(chosen.source, FolderSource::Default);
        // Every Linux has this memory file system, and every user may write there.
        #[cfg(target_os = "linux")]
        if attached(Path::new("/dev/shm")) {
            let chosen = folders("/dev/shm".into()).choose(None);
            assert_eq!(chosen.source, FolderSource::Drive);
            assert_eq!(chosen.path, Path::new("/dev/shm/Ferrosky"));
        }
    }
}
