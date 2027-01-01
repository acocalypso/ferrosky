// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Filesystem layout (ARCHITECTURE section 6.2). Every per-instance item lives under `<root>/<instance>/`.

use crate::config::PathsConfig;
use directories::{ProjectDirs, UserDirs};
use ferrosky_imaging::DriveFolder;
use std::path::{Path, PathBuf};

/// Base directories shared by all instances on a host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Roots {
    /// Config root (holds `instances.toml` and `<instance>/ferroskyd.toml`, `tokens.toml`).
    pub config: PathBuf,
    /// Data root (`<instance>/profiles`, `sequences`, `instance-id`).
    pub data: PathBuf,
    /// Images root (`<instance>/` is appended).
    pub images: PathBuf,
    /// Where the system attaches a USB drive for pictures (`ferrosky-usb`).
    pub drive: Option<PathBuf>,
    /// Log root; `None` means `<data>/<instance>/logs`.
    pub logs: Option<PathBuf>,
    /// Runtime root; `None` means `<data>/<instance>/run`.
    pub runtime: Option<PathBuf>,
    /// Host runtime root for device claims, independent of instance data overrides.
    pub claim_runtime: PathBuf,
}

/// Resolved per-instance paths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    /// `ferroskyd.toml`.
    pub config_file: PathBuf,
    /// `tokens.toml`.
    pub tokens_file: PathBuf,
    /// The own names of the devices, shared by every instance on the host.
    pub device_names: PathBuf,
    /// Instance data directory.
    pub data: PathBuf,
    /// Profile store.
    pub profiles: PathBuf,
    /// Image directory (`<images>/<instance>`).
    pub images: PathBuf,
    /// Folder on a USB drive, used while one is attached.
    pub drive: Option<DriveFolder>,
    /// Log directory.
    pub logs: PathBuf,
    /// Sequence store.
    pub sequences: PathBuf,
    /// Runtime directory (instance lock).
    pub runtime: PathBuf,
    /// Host runtime root for cross-instance hardware claims.
    pub claim_runtime: PathBuf,
}

impl Paths {
    /// Create every directory (not the files).
    pub fn ensure_dirs(&self) -> std::io::Result<()> {
        for d in [
            &self.data,
            &self.profiles,
            &self.images,
            &self.logs,
            &self.sequences,
            &self.runtime,
        ] {
            std::fs::create_dir_all(d)?;
        }
        if let Some(p) = self.config_file.parent() {
            std::fs::create_dir_all(p)?;
        }
        Ok(())
    }
}

impl Roots {
    /// Roots for an explicit directory: everything lives below it.
    #[must_use]
    pub fn under(dir: &Path) -> Self {
        Self {
            config: dir.to_path_buf(),
            data: dir.to_path_buf(),
            images: dir.join("images"),
            drive: None,
            logs: None,
            runtime: None,
            claim_runtime: dir.to_path_buf(),
        }
    }

    /// Resolve the roots. Precedence for the data root: `cli_data_dir`, `cfg.data_dir`, platform default.
    #[must_use]
    pub fn resolve(cli_data_dir: Option<&Path>, cfg: &PathsConfig, service_mode: bool) -> Self {
        let platform = platform_roots(service_mode);
        let mut roots = if let Some(d) = cli_data_dir {
            Self {
                claim_runtime: platform.claim_runtime,
                ..Self::under(d)
            }
        } else {
            let mut r = platform;
            if let Some(d) = &cfg.data_dir {
                r.data.clone_from(d);
                r.logs = None;
                r.runtime = None;
            }
            r
        };
        if let Some(i) = &cfg.images_dir {
            roots.images.clone_from(i);
            roots.drive = None;
        }
        if let Some(drive) = &cfg.drive_dir {
            roots.drive = Some(drive.clone());
        }
        if let Some(runtime) = &cfg.claim_runtime_dir {
            roots.claim_runtime.clone_from(runtime);
        }
        roots.absolute()
    }

    /// Relative folders count from the current directory. Plugins run in a directory of their own, so they
    /// could not find their program or their files otherwise.
    fn absolute(self) -> Self {
        let fix = |p: PathBuf| std::path::absolute(&p).unwrap_or(p);
        Self {
            config: fix(self.config),
            data: fix(self.data),
            images: fix(self.images),
            drive: self.drive.map(fix),
            logs: self.logs.map(fix),
            runtime: self.runtime.map(fix),
            claim_runtime: fix(self.claim_runtime),
        }
    }

    /// Paths of one instance.
    #[must_use]
    pub fn paths(&self, instance: &str) -> Paths {
        let cfg_dir = self.config.join(instance);
        let data = self.data.join(instance);
        Paths {
            config_file: cfg_dir.join("ferroskyd.toml"),
            tokens_file: cfg_dir.join("tokens.toml"),
            device_names: self.config.join("device-names.json"),
            profiles: data.join("profiles"),
            sequences: data.join("sequences"),
            images: self.images.join(instance),
            drive: self.drive.as_ref().map(|mount| DriveFolder {
                mount: mount.clone(),
                pictures: mount.join(if instance == "default" {
                    "Ferrosky".to_owned()
                } else {
                    format!("Ferrosky-{instance}")
                }),
            }),
            logs: self
                .logs
                .as_ref()
                .map_or_else(|| data.join("logs"), |l| l.join(instance)),
            runtime: self
                .runtime
                .as_ref()
                .map_or_else(|| data.join("run"), |r| r.join(instance)),
            claim_runtime: self.claim_runtime.clone(),
            data,
        }
    }

    /// Host-wide instance registry file.
    #[must_use]
    pub fn registry_file(&self) -> PathBuf {
        self.config.join("instances.toml")
    }
}

/// Resolve the per-instance paths (no directories are created).
#[must_use]
pub fn resolve(
    instance: &str,
    cli_data_dir: Option<&Path>,
    cfg: &PathsConfig,
    service_mode: bool,
) -> Paths {
    Roots::resolve(cli_data_dir, cfg, service_mode).paths(instance)
}

/// A folder that people find: their documents on Windows, as with other astronomy programs, and
/// their pictures elsewhere.
fn pictures_default(data: &Path) -> PathBuf {
    UserDirs::new()
        .and_then(|user| {
            let folder = if cfg!(windows) {
                user.document_dir()
            } else {
                user.picture_dir()
            };
            folder.map(|folder| folder.join("Ferrosky"))
        })
        .unwrap_or_else(|| data.join("images"))
}

#[cfg(target_os = "linux")]
fn service_roots() -> Roots {
    Roots {
        config: PathBuf::from("/etc/ferrosky"),
        data: PathBuf::from("/var/lib/ferrosky"),
        images: PathBuf::from("/var/lib/ferrosky/images"),
        drive: Some(PathBuf::from("/media/ferrosky/usb")),
        logs: Some(PathBuf::from("/var/log/ferrosky")),
        runtime: Some(PathBuf::from("/run/ferrosky")),
        claim_runtime: PathBuf::from("/run/ferrosky"),
    }
}

#[cfg(windows)]
fn service_roots() -> Roots {
    let base = std::env::var_os("ProgramData")
        .map_or_else(|| PathBuf::from(r"C:\ProgramData"), PathBuf::from)
        .join("Ferrosky");
    Roots {
        config: base.clone(),
        data: base.join("data"),
        // A service has no documents of its own, and people do not find `ProgramData`. Windows lets
        // services write to the public documents.
        images: std::env::var_os("PUBLIC")
            .map_or_else(|| PathBuf::from(r"C:\Users\Public"), PathBuf::from)
            .join("Documents")
            .join("Ferrosky"),
        drive: None,
        logs: None,
        runtime: None,
        claim_runtime: base.join("run"),
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
fn service_roots() -> Roots {
    let base = PathBuf::from("/Library/Application Support/Ferrosky");
    Roots {
        config: base.clone(),
        data: base.join("data"),
        images: base.join("images"),
        drive: None,
        logs: None,
        runtime: None,
        claim_runtime: base.join("run"),
    }
}

fn platform_roots(service_mode: bool) -> Roots {
    if service_mode {
        return service_roots();
    }
    if let Some(pd) = ProjectDirs::from("org", "Ferrosky", "Ferrosky") {
        let data = pd.data_dir().to_path_buf();
        let runtime = pd.runtime_dir().map(Path::to_path_buf);
        let claim_runtime = runtime.clone().unwrap_or_else(|| data.join("run"));
        Roots {
            config: pd.config_dir().to_path_buf(),
            images: pictures_default(&data),
            drive: None,
            runtime,
            claim_runtime,
            logs: None,
            data,
        }
    } else {
        Roots::under(&std::env::temp_dir().join("ferrosky"))
    }
}

/// Atomically replace `path` with `bytes` (temp file + fsync + rename), creating parent directories.
/// On unix the file is created with mode 0600.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)?;
    let name = path
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    let tmp = parent.join(format!(".{name}.{}.tmp", std::process::id()));
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let result = (|| {
        let mut f = opts.open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// Fast scratch directory (tmpfs when available), used by benches and image staging.
#[must_use]
pub fn ram_dir() -> PathBuf {
    #[cfg(target_os = "linux")]
    {
        let shm = PathBuf::from("/dev/shm");
        if shm.is_dir() {
            return shm;
        }
    }
    std::env::temp_dir()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn absolute(p: &str) -> PathBuf {
        std::path::absolute(p).unwrap()
    }

    #[test]
    fn relative_folders_become_absolute() {
        let cfg = PathsConfig {
            images_dir: Some("pics".into()),
            ..PathsConfig::default()
        };
        let p = resolve("x", Some(Path::new("target/demo")), &cfg, false);
        for path in [&p.config_file, &p.data, &p.images, &p.logs, &p.runtime] {
            assert!(path.is_absolute(), "{}", path.display());
        }
    }

    #[test]
    fn per_instance_dirs_are_distinct() {
        let d = &absolute("base");
        let a = resolve("default", Some(d), &PathsConfig::default(), false);
        let b = resolve("rig2", Some(d), &PathsConfig::default(), false);
        assert_eq!(a.data, d.join("default"));
        assert_eq!(a.profiles, d.join("default").join("profiles"));
        assert_eq!(b.images, d.join("images").join("rig2"));
        for (x, y) in [
            (&a.config_file, &b.config_file),
            (&a.tokens_file, &b.tokens_file),
            (&a.data, &b.data),
            (&a.profiles, &b.profiles),
            (&a.images, &b.images),
            (&a.logs, &b.logs),
            (&a.sequences, &b.sequences),
            (&a.runtime, &b.runtime),
        ] {
            assert_ne!(x, y);
        }
    }

    #[test]
    fn cfg_overrides_and_cli_precedence() {
        let cfg = PathsConfig {
            data_dir: Some("cfgdata".into()),
            images_dir: Some("pics".into()),
            claim_runtime_dir: Some("shared-claims".into()),
            drive_dir: None,
        };
        let p = resolve("x", None, &cfg, false);
        assert_eq!(p.data, absolute("cfgdata").join("x"));
        assert_eq!(p.images, absolute("pics").join("x"));
        let p = resolve("x", Some(Path::new("cli")), &cfg, false);
        assert_eq!(p.data, absolute("cli").join("x"));
        assert_eq!(p.claim_runtime, absolute("shared-claims"));
        assert_eq!(
            p.claim_runtime,
            resolve("service", None, &cfg, true).claim_runtime
        );
    }

    #[test]
    fn claim_runtime_is_shared_across_distinct_instance_data_roots() {
        let cfg = PathsConfig::default();
        let a = resolve("default", Some(Path::new("first")), &cfg, false);
        let b = resolve("rig2", Some(Path::new("second")), &cfg, false);
        assert_ne!(a.runtime, b.runtime);
        assert_eq!(a.claim_runtime, b.claim_runtime);
        assert_eq!(
            a.claim_runtime,
            resolve("reference", None, &cfg, false).claim_runtime
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_service_paths() {
        let p = resolve("default", None, &PathsConfig::default(), true);
        assert_eq!(
            p.config_file,
            Path::new("/etc/ferrosky/default/ferroskyd.toml")
        );
        assert_eq!(p.data, Path::new("/var/lib/ferrosky/default"));
        assert_eq!(p.logs, Path::new("/var/log/ferrosky/default"));
    }

    #[cfg(windows)]
    #[test]
    fn windows_user_paths() {
        let p = resolve("default", None, &PathsConfig::default(), false);
        assert!(
            p.data
                .ends_with(Path::new("Ferrosky").join("data").join("default"))
        );
        assert!(p.tokens_file.ends_with("tokens.toml"));
    }

    #[test]
    fn ram_dir_exists() {
        assert!(ram_dir().is_dir());
    }
}
