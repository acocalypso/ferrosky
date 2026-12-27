// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Opt-in native SDK configuration and resolution of SDK installation paths.

use std::env;
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use anyhow::{Context, bail};
use ferrosky_core::error::DeviceResult;
use ferrosky_core::kind::DeviceKind;
use ferrosky_core::library::installed;
use ferrosky_equipment::{DeviceManager, DeviceProvider};
use ferrosky_sdk_host::{IsolatedProvider, Isolation, VendorLibrary};
use ferrosky_sdk_touptek::{ToupTekFamily, ToupTekProvider};
use serde::{Deserialize, Serialize};

/// SDK files or directories to load for this daemon.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct SdkConfig {
    /// ZWO EAF and EFW SDK directory.
    pub zwo: Option<PathBuf>,
    /// ZWO ASI camera SDK file.
    pub asi: Option<PathBuf>,
    /// QHY camera SDK file.
    pub qhy: Option<PathBuf>,
    /// Player One camera SDK file.
    pub player_one: Option<PathBuf>,
    /// Player One filter wheel SDK file.
    pub player_one_wheel: Option<PathBuf>,
    /// `SVBony` camera SDK file for the direct SVB API.
    pub svbony: Option<PathBuf>,
    /// Astroasis Oasis focuser and filter wheel SDK directory.
    pub oasis: Option<PathBuf>,
    /// Atik camera and filter wheel SDK file.
    pub atik: Option<PathBuf>,
    /// Canon EDSDK file, for EOS cameras (Windows).
    pub canon: Option<PathBuf>,
    /// Finger Lakes Instrumentation camera and filter wheel SDK file.
    pub fli: Option<PathBuf>,
    /// Directory with the Moravian camera drivers (Windows).
    pub moravian: Option<PathBuf>,
    /// SBIG Universal Driver file (Windows).
    pub sbig: Option<PathBuf>,
    /// Lacerta `MG3lib` file, for the MGEN-3 guider.
    pub mgen3: Option<PathBuf>,
    /// ToupTek-compatible libraries with distinct export families.
    pub touptek: Vec<ToupTekConfig>,
}

/// One configured ToupTek-compatible library.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ToupTekConfig {
    /// Family of native symbol names supplied by the SDK.
    #[serde(default)]
    pub family: ToupTekFamily,
    /// SDK library file.
    pub library: PathBuf,
}

impl SdkConfig {
    /// Fill missing drivers from the SDK locations that only an administrator can change.
    pub fn detect_installed(&mut self) {
        let roots = library_roots();
        #[cfg(all(windows, target_arch = "x86_64"))]
        let roots = {
            let mut roots = roots;
            if let Some(programs) = env::var_os("ProgramFiles").map(PathBuf::from)
                && programs.is_absolute()
            {
                roots
                    .push(programs.join("N.I.N.A. - Nighttime Imaging 'N' Astronomy/External/x64"));
            }
            roots
        };
        self.add_installed(&roots, env::consts::DLL_SUFFIX);
    }

    fn add_installed(&mut self, roots: &[PathBuf], suffix: &str) {
        let windows = suffix == ".dll";
        let find = |folder: &str, names: &[&str]| {
            roots.iter().find_map(|root| {
                names.iter().find_map(|name| {
                    let prefix = if windows || name.starts_with("lib") {
                        ""
                    } else {
                        "lib"
                    };
                    let file = format!("{prefix}{name}{suffix}");
                    installed(root, &file).or_else(|| installed(&root.join(folder), &file))
                })
            })
        };
        for (slot, folder, name) in [
            (&mut self.asi, "ASI", "ASICamera2"),
            (&mut self.qhy, "QHYCCD", "qhyccd"),
            (&mut self.player_one, "PlayerOne", "PlayerOneCamera"),
            (&mut self.player_one_wheel, "PlayerOne", "PlayerOnePW"),
            (&mut self.svbony, "SVBony", "SVBCameraSDK"),
            (
                &mut self.atik,
                "Atik",
                if windows {
                    "AtikCameras"
                } else {
                    "atikcameras"
                },
            ),
            (&mut self.mgen3, "MGEN", "MG3lib"),
        ] {
            if slot.is_none() {
                *slot = find(folder, &[name]);
            }
        }
        // These two are directories: focuser and filter wheel each have a library of their own.
        for (slot, folder, names) in [
            (
                &mut self.zwo,
                "ASI",
                if windows {
                    ["EAF_focuser", "EFW_filter"]
                } else {
                    ["EAFFocuser", "EFWFilter"]
                },
            ),
            (
                &mut self.oasis,
                "Oasis",
                if windows {
                    ["OasisFocuser", "OasisFilterWheel"]
                } else {
                    ["oasisfocuser", "oasisfilterwheel"]
                },
            ),
        ] {
            if slot.is_none() {
                *slot = find(folder, &names).and_then(|path| path.parent().map(Path::to_owned));
            }
        }
        if self.fli.is_none() {
            self.fli = find(
                "FLI",
                if windows {
                    &["libfli64", "libfli"]
                } else {
                    &["libfli"]
                },
            );
        }
        if windows {
            self.canon = self.canon.take().or_else(|| find("Canon", &["EDSDK"]));
            self.sbig = self.sbig.take().or_else(|| find("SBIG", &["SBIGUDrv"]));
            if self.moravian.is_none() {
                self.moravian = find("Moravian", &["cxusb", "gxusb"])
                    .and_then(|path| path.parent().map(Path::to_owned));
            }
        }
        for (family, folder, name) in [
            (ToupTekFamily::Omegon, "Omegon", "omegonprocam"),
            (ToupTekFamily::ToupTek, "ToupTek", "toupcam"),
            (ToupTekFamily::Altair, "Altair", "altaircam"),
            (ToupTekFamily::MallinCam, "MallinCam", "mallincam"),
            (ToupTekFamily::Ogma, "OGMA", "ogmacam"),
            (ToupTekFamily::RisingCam, "Risingcam", "nncam"),
            (ToupTekFamily::Svbony, "SVBony", "svbonycam"),
        ] {
            if !self.touptek.iter().any(|entry| entry.family == family)
                && let Some(library) = find(folder, &[name])
            {
                self.touptek.push(ToupTekConfig { family, library });
            }
        }
    }

    /// Offer the devices of the configured libraries. With `isolation` each library runs in a
    /// helper process, else in the daemon.
    pub(crate) async fn register(
        &self,
        manager: &DeviceManager,
        raw_library: Option<PathBuf>,
        isolation: Option<Isolation>,
    ) -> anyhow::Result<()> {
        let config = self.clone();
        let resolved = tokio::task::spawn_blocking(move || config.resolve()).await??;
        for library in resolved.libraries(raw_library) {
            let direct = library.provider()?;
            manager.register_provider(match &isolation {
                Some(isolation) => Arc::new(IsolatedProvider::new(
                    direct,
                    library.vendor()?,
                    isolation.clone(),
                )),
                None => direct,
            });
        }
        Ok(())
    }

    fn libraries(self, raw_library: Option<PathBuf>) -> Vec<Library> {
        // The vendors' interfaces are only known for Windows: elsewhere the structures differ.
        let (canon, moravian, sbig) = if cfg!(windows) {
            (self.canon, self.moravian, self.sbig)
        } else {
            if self.canon.is_some() || self.moravian.is_some() || self.sbig.is_some() {
                tracing::warn!(
                    "sdk.canon, sdk.moravian and sdk.sbig work on Windows only and are ignored"
                );
            }
            (None, None, None)
        };
        [
            self.zwo.map(Library::Zwo),
            self.asi.map(Library::Asi),
            self.qhy.map(Library::Qhy),
            self.player_one.map(Library::PlayerOne),
            self.player_one_wheel.map(Library::PlayerOneWheel),
            self.svbony.map(Library::Svbony),
            self.oasis.map(Library::Oasis),
            self.atik.map(Library::Atik),
            self.fli.map(Library::Fli),
            canon.map(|library| Library::Canon {
                library,
                raw_library,
            }),
            moravian.map(Library::Moravian),
            sbig.map(Library::Sbig),
        ]
        .into_iter()
        .flatten()
        .chain(self.touptek.into_iter().map(Library::ToupTek))
        .collect()
    }

    /// The configured Lacerta library, which the guider loads when it connects.
    pub(crate) fn mgen3_library(&self) -> anyhow::Result<Option<PathBuf>> {
        self.mgen3
            .as_deref()
            .map(|path| resolve_path(path, &library_roots()))
            .transpose()
    }

    fn resolve(mut self) -> anyhow::Result<Self> {
        let roots = library_roots();
        for path in [
            &mut self.zwo,
            &mut self.asi,
            &mut self.qhy,
            &mut self.player_one,
            &mut self.player_one_wheel,
            &mut self.svbony,
            &mut self.oasis,
            &mut self.atik,
            &mut self.canon,
            &mut self.fli,
            &mut self.moravian,
            &mut self.sbig,
        ]
        .into_iter()
        .flatten()
        {
            *path = resolve_path(path, &roots)?;
        }
        let mut families = Vec::new();
        for sdk in &mut self.touptek {
            if families.contains(&sdk.family) {
                bail!("duplicate ToupTek SDK configuration for {:?}", sdk.family);
            }
            families.push(sdk.family);
            sdk.library = resolve_path(&sdk.library, &roots)?;
        }
        Ok(self)
    }
}

/// One installed library, also the message that tells a helper process what to load.
#[derive(Debug, Clone, Serialize, Deserialize)]
enum Library {
    Zwo(PathBuf),
    Asi(PathBuf),
    Qhy(PathBuf),
    PlayerOne(PathBuf),
    PlayerOneWheel(PathBuf),
    Svbony(PathBuf),
    Oasis(PathBuf),
    Atik(PathBuf),
    Fli(PathBuf),
    Canon {
        library: PathBuf,
        /// `LibRaw`, for the pictures of the camera.
        raw_library: Option<PathBuf>,
    },
    Moravian(PathBuf),
    Sbig(PathBuf),
    ToupTek(ToupTekConfig),
}

impl Library {
    /// The provider, which loads the library when it searches or opens a device.
    fn provider(&self) -> DeviceResult<Arc<dyn DeviceProvider>> {
        Ok(match self.clone() {
            Self::Zwo(path) => Arc::new(ferrosky_sdk_zwo::ZwoProvider::new(path)?),
            Self::Asi(path) => Arc::new(ferrosky_sdk_asi::AsiProvider::new(path)?),
            Self::Qhy(path) => Arc::new(ferrosky_sdk_qhy::QhyProvider::new(path)?),
            Self::PlayerOne(path) => {
                Arc::new(ferrosky_sdk_player_one::PlayerOneProvider::new(path)?)
            }
            Self::PlayerOneWheel(path) => {
                Arc::new(ferrosky_sdk_player_one::PlayerOneWheelProvider::new(path)?)
            }
            Self::Svbony(path) => Arc::new(ferrosky_sdk_svbony::SvbonyProvider::new(path)?),
            Self::Oasis(path) => Arc::new(ferrosky_sdk_oasis::OasisProvider::new(path)?),
            Self::Atik(path) => Arc::new(ferrosky_sdk_atik::AtikProvider::new(path)?),
            Self::Fli(path) => Arc::new(ferrosky_sdk_fli::FliProvider::new(path)?),
            Self::Canon {
                library,
                raw_library,
            } => Arc::new(ferrosky_sdk_canon::CanonProvider::new(
                library,
                raw_library,
            )?),
            Self::Moravian(sdk_dir) => {
                let config = ferrosky_sdk_moravian::MoravianConfig {
                    sdk_dir,
                    ethernet_address: None,
                };
                Arc::new(ferrosky_sdk_moravian::MoravianProvider::new(config)?)
            }
            Self::Sbig(path) => Arc::new(ferrosky_sdk_sbig::SbigProvider::new(path)?),
            Self::ToupTek(config) => Arc::new(ToupTekProvider::new(config.library, config.family)?),
        })
    }

    fn path(&self) -> &Path {
        match self {
            Self::Zwo(path)
            | Self::Asi(path)
            | Self::Qhy(path)
            | Self::PlayerOne(path)
            | Self::PlayerOneWheel(path)
            | Self::Svbony(path)
            | Self::Oasis(path)
            | Self::Atik(path)
            | Self::Fli(path)
            | Self::Canon { library: path, .. }
            | Self::Moravian(path)
            | Self::Sbig(path)
            | Self::ToupTek(ToupTekConfig { library: path, .. }) => path,
        }
    }

    /// The devices the provider finds, so that no helper starts for the others.
    fn kinds(&self) -> &'static [DeviceKind] {
        use DeviceKind::{Camera, FilterWheel, Focuser, GuideCamera};
        match self {
            Self::Asi(_) | Self::PlayerOne(_) | Self::Svbony(_) | Self::Canon { .. } => {
                &[Camera, GuideCamera]
            }
            Self::ToupTek(_) => &[Camera, GuideCamera, FilterWheel, Focuser],
            Self::Qhy(_) | Self::Atik(_) | Self::Fli(_) | Self::Moravian(_) | Self::Sbig(_) => {
                &[Camera, GuideCamera, FilterWheel]
            }
            Self::PlayerOneWheel(_) => &[FilterWheel],
            Self::Zwo(_) | Self::Oasis(_) => &[Focuser, FilterWheel],
        }
    }

    fn vendor(&self) -> anyhow::Result<VendorLibrary> {
        Ok(VendorLibrary {
            path: self.path().to_owned(),
            kinds: self.kinds(),
            config: serde_json::to_value(self)?,
        })
    }
}

/// Run as the helper process of one vendor library (`ferroskyd --sdk-host`).
pub fn serve_host() -> ExitCode {
    ferrosky_sdk_host::serve(|library: Library| library.provider())
}

pub(crate) fn library_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(path) = env::var_os("FERROSKY_SDK_PATH") {
        roots.extend(env::split_paths(&path).filter(|path| path.is_absolute()));
    }
    if let Ok(executable) = env::current_exe()
        && let Some(directory) = executable.parent()
    {
        roots.push(directory.join("sdk").join(format!(
            "{}-{}",
            env::consts::OS,
            env::consts::ARCH
        )));
    }
    #[cfg(target_os = "linux")]
    {
        let triplet = match env::consts::ARCH {
            "x86" => "i386-linux-gnu".to_owned(),
            "arm" => "arm-linux-gnueabihf".to_owned(),
            arch => format!("{arch}-linux-gnu"),
        };
        for prefix in ["/usr/local", "/usr"] {
            roots.extend(
                [
                    format!("lib/{triplet}"),
                    "lib64".to_owned(),
                    "lib".to_owned(),
                ]
                .map(|directory| Path::new(prefix).join(directory)),
            );
        }
        // Where the administrator told the system's own loader to look, for example below /opt.
        let mut files = vec![PathBuf::from("/etc/ld.so.conf")];
        files.extend(
            std::fs::read_dir("/etc/ld.so.conf.d")
                .into_iter()
                .flatten()
                .filter_map(|entry| Some(entry.ok()?.path())),
        );
        for file in files {
            for directory in loader_directories(&std::fs::read_to_string(file).unwrap_or_default())
            {
                if !roots.contains(&directory) {
                    roots.push(directory);
                }
            }
        }
    }
    #[cfg(target_os = "macos")]
    roots.extend([
        PathBuf::from("/opt/homebrew/lib"),
        PathBuf::from("/usr/local/lib"),
    ]);
    #[cfg(windows)]
    if let Some(system) = env::var_os("SystemRoot") {
        let system = PathBuf::from(system);
        if system.is_absolute() {
            roots.push(system.join("System32"));
        }
    }
    roots
}

/// The directories that a file of `ld.so.conf` lists.
#[cfg(any(target_os = "linux", test))]
fn loader_directories(text: &str) -> Vec<PathBuf> {
    text.lines()
        .map(|line| line.split('#').next().unwrap_or_default().trim())
        .filter(|line| line.starts_with('/'))
        .map(PathBuf::from)
        .collect()
}

pub(crate) fn resolve_path(path: &Path, roots: &[PathBuf]) -> anyhow::Result<PathBuf> {
    if path.is_absolute() {
        return Ok(path.to_path_buf());
    }
    if path.as_os_str().is_empty()
        || !path
            .components()
            .all(|part| matches!(part, Component::Normal(_) | Component::CurDir))
    {
        bail!("SDK path must be absolute or relative to an SDK search directory");
    }
    if let Some(found) = roots.iter().find_map(|root| {
        let found = root.join(path);
        if found.exists() {
            return Some(found);
        }
        installed(found.parent()?, path.file_name()?.to_str()?)
    }) {
        return Ok(found);
    }
    // Keep a missing configured library unavailable rather than preventing daemon startup.
    Ok(roots
        .first()
        .context("no absolute SDK search directory")?
        .join(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_camera_search_prefers_the_first_sdk_of_each_family() {
        let dir = tempfile::tempdir().unwrap();
        let roots = [dir.path().to_owned()];
        let mut found = SdkConfig::default();
        found.add_installed(&roots, ".dll");
        assert_eq!(found, SdkConfig::default());
        std::fs::create_dir(dir.path().join("Omegon")).unwrap();
        for path in ["Omegon/omegonprocam.dll", "omegonprocam.dll", "toupcam.dll"] {
            std::fs::write(dir.path().join(path), []).unwrap();
        }
        found.add_installed(&roots, ".dll");
        found.add_installed(&roots, ".dll");
        assert_eq!(found.touptek.len(), 2);
        assert_eq!(found.touptek[0].family, ToupTekFamily::Omegon);
        assert_eq!(
            found.touptek[0].library,
            dir.path().join("omegonprocam.dll")
        );
        assert_eq!(found.touptek[1].family, ToupTekFamily::ToupTek);
    }

    #[test]
    fn camera_search_fills_missing_drivers_and_keeps_user_choices() {
        let dir = tempfile::tempdir().unwrap();
        let roots = [dir.path().to_owned()];
        for file in [
            "ASICamera2",
            "qhyccd",
            "PlayerOneCamera",
            "SVBCameraSDK",
            "AtikCameras",
            "libfli64",
            "MG3lib",
            "cxusb",
            "EDSDK",
            "SBIGUDrv",
            "toupcam",
            "omegonprocam",
            "altaircam",
            "mallincam",
            "ogmacam",
            "nncam",
            "svbonycam",
        ] {
            std::fs::write(dir.path().join(format!("{file}.dll")), []).unwrap();
        }
        let mut config = SdkConfig {
            asi: Some("preferred".into()),
            touptek: vec![ToupTekConfig {
                family: ToupTekFamily::Omegon,
                library: "manual".into(),
            }],
            ..SdkConfig::default()
        };
        config.add_installed(&roots, ".dll");
        assert_eq!(config.asi.as_deref(), Some(Path::new("preferred")));
        assert!(config.qhy.is_some() && config.player_one.is_some() && config.svbony.is_some());
        assert!(config.atik.is_some() && config.fli.is_some() && config.sbig.is_some());
        assert!(config.canon.is_some() && config.mgen3.is_some());
        assert_eq!(config.moravian.as_deref(), Some(dir.path()));
        assert_eq!(config.touptek.len(), 7);
        assert_eq!(config.touptek[0].library, Path::new("manual"));
        for suffix in [".so", ".dylib"] {
            let mut unix = SdkConfig::default();
            std::fs::write(dir.path().join(format!("libASICamera2{suffix}")), []).unwrap();
            unix.add_installed(&roots, suffix);
            assert_eq!(unix.zwo, None);
            for file in ["libEAFFocuser", "libPlayerOnePW", "liboasisfilterwheel"] {
                std::fs::write(dir.path().join(format!("{file}{suffix}")), []).unwrap();
            }
            unix.add_installed(&roots, suffix);
            assert_eq!(unix.zwo.as_deref(), Some(dir.path()));
            assert_eq!(unix.oasis.as_deref(), Some(dir.path()));
            assert!(unix.player_one_wheel.is_some());
            if suffix == ".so" {
                std::fs::write(dir.path().join("libqhyccd.so.25"), []).unwrap();
                unix.add_installed(&roots, suffix);
                assert_eq!(unix.qhy, Some(dir.path().join("libqhyccd.so.25")));
            }
            assert!(unix.asi.is_some() && unix.canon.is_none() && unix.touptek.is_empty());
        }
    }

    #[test]
    fn the_loader_configuration_names_further_directories() {
        let text = "# vendor\ninclude /etc/ld.so.conf.d/*.conf\n/opt/vendor/lib # cameras\n\n";
        assert_eq!(loader_directories(text), [Path::new("/opt/vendor/lib")]);
    }

    #[test]
    fn resolves_existing_files_in_search_order_and_keeps_missing_paths() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let roots = [first.path().to_path_buf(), second.path().to_path_buf()];
        let installed = second.path().join("installed");
        std::fs::write(&installed, []).unwrap();
        assert_eq!(
            resolve_path(Path::new("installed"), &roots).unwrap(),
            installed
        );
        assert_eq!(
            resolve_path(Path::new("missing"), &roots).unwrap(),
            first.path().join("missing")
        );
        assert!(resolve_path(Path::new("../outside"), &roots).is_err());
    }

    /// A library that is not installed is an error only for the kinds that need it.
    #[tokio::test]
    async fn the_kinds_of_every_library_match_its_provider() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("missing");
        let libraries = [
            Library::Zwo(path.clone()),
            Library::Asi(path.clone()),
            Library::PlayerOne(path.clone()),
            Library::Svbony(path.clone()),
            Library::Oasis(path.clone()),
            Library::Atik(path.clone()),
            Library::Fli(path.clone()),
            Library::Moravian(path.clone()),
            Library::Sbig(path.clone()),
            Library::ToupTek(ToupTekConfig {
                family: ToupTekFamily::Altair,
                library: path.clone(),
            }),
        ];
        // The Canon provider finds nothing on other systems.
        let canon = cfg!(windows).then(|| Library::Canon {
            library: path.clone(),
            raw_library: None,
        });
        // These two find nothing without their library, so they cannot be asked below.
        assert_eq!(
            Library::Qhy(path.clone()).kinds(),
            [
                DeviceKind::Camera,
                DeviceKind::GuideCamera,
                DeviceKind::FilterWheel
            ]
        );
        let wheel = Library::PlayerOneWheel(path.clone());
        assert_eq!(wheel.kinds(), [DeviceKind::FilterWheel]);
        for library in libraries.into_iter().chain(canon) {
            assert_eq!(library.path(), path);
            // What the helper gets describes the same library.
            let vendor = library.vendor().unwrap();
            let sent: Library = serde_json::from_value(vendor.config).unwrap();
            let provider = sent.provider().unwrap();
            assert_eq!(provider.backend(), library.provider().unwrap().backend());
            for kind in DeviceKind::ALL {
                let served = provider.discover(kind).await.is_err();
                assert_eq!(
                    library.kinds().contains(&kind),
                    served,
                    "{library:?} {kind:?}"
                );
            }
        }
    }
}
