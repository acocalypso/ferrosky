// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Local candidates for astronomy USB devices. Common bridge-chip vendor IDs also
//! require a product match or an identifying descriptor.

use std::collections::BTreeMap;
use std::path::PathBuf;

use ferrosky_dev_serial::FlatModel;
use ferrosky_proto::usb::{UsbDeviceDto, UsbDriverBackend, UsbDriverCandidateDto};
use ferrosky_sdk_touptek::ToupTekFamily;
use ferrosky_usb::UsbDevice;

use ferrosky_core::library::installed;

use crate::sdk::{SdkConfig, library_roots, resolve_path};

#[derive(Clone, Copy)]
enum Native {
    Asi,
    Eaf,
    Efw,
    Qhy,
    PlayerOne,
    PlayerOneWheel,
    Svbony,
    ToupTek(ToupTekFamily, &'static str),
    Atik,
    Moravian,
    Canon,
}

struct Drivers {
    brand: &'static str,
    #[cfg_attr(
        not(windows),
        allow(dead_code, reason = "ASCOM catalogue matching is Windows-only")
    )]
    role: &'static str,
    native: Option<Native>,
    indi: &'static str,
    package: &'static str,
    #[cfg_attr(
        not(windows),
        allow(dead_code, reason = "ASCOM catalogue matching is Windows-only")
    )]
    ascom: &'static [&'static str],
    vendor: &'static str,
}

const ZWO: Drivers = Drivers {
    brand: "ZWO ASI",
    role: "Camera",
    native: Some(Native::Asi),
    indi: "indi_asi_ccd",
    package: "indi-asi",
    ascom: &["zwo", "asicamera"],
    vendor: "https://www.zwoastro.com/software/",
};
const QHY: Drivers = Drivers {
    brand: "QHYCCD",
    role: "Camera",
    native: Some(Native::Qhy),
    indi: "indi_qhy_ccd",
    package: "indi-qhy",
    ascom: &["qhy"],
    vendor: "https://www.qhyccd.com/download/",
};
const PLAYER_ONE: Drivers = Drivers {
    brand: "Player One",
    role: "Camera",
    native: Some(Native::PlayerOne),
    indi: "indi_playerone_ccd",
    package: "indi-playerone",
    ascom: &["playerone", "player"],
    vendor: "https://www.player-one-astronomy.com/service/software/",
};
const SVBONY: Drivers = Drivers {
    brand: "SVBONY",
    role: "Camera",
    native: Some(Native::Svbony),
    indi: "indi_svbony_ccd",
    package: "indi-svbony",
    ascom: &["svbony"],
    vendor: "https://www.svbony.com/support/",
};
const TOUPTEK: Drivers = Drivers {
    brand: "ToupTek",
    role: "Camera",
    native: Some(Native::ToupTek(ToupTekFamily::ToupTek, "toupcam")),
    indi: "indi_toupcam_ccd",
    package: "indi-toupbase",
    ascom: &["touptek", "toupcam"],
    vendor: "https://www.touptek-astro.com/downloads/",
};
const ATIK: Drivers = Drivers {
    brand: "Atik",
    role: "Camera",
    native: Some(Native::Atik),
    indi: "indi_atik_ccd",
    package: "indi-atik",
    ascom: &["atik"],
    vendor: "https://www.atik-cameras.com/downloads/",
};
const MORAVIAN: Drivers = Drivers {
    brand: "Moravian Instruments",
    role: "Camera",
    native: if cfg!(windows) {
        Some(Native::Moravian)
    } else {
        None
    },
    indi: "indi_mi_ccd",
    package: "indi-mi",
    ascom: &["moravian", "gxccd"],
    vendor: "https://www.gxccd.com/",
};
const DSLR: Drivers = Drivers {
    brand: "DSLR",
    role: "Camera",
    native: None,
    indi: "indi_gphoto_ccd",
    package: "indi-gphoto",
    ascom: &["dslr", "canon", "nikon"],
    vendor: "https://www.indilib.org/",
};
/// A cable straight to the motor controller of a Sky-Watcher or Orion mount.
const EQDIR: Drivers = Drivers {
    brand: "Sky-Watcher EQDIR",
    role: "Telescope",
    native: None,
    indi: EQMOD,
    package: EQMOD_PACKAGE,
    ascom: &["eqmod", "eqascom", "greenswamp", "skywatcher"],
    vendor: "https://eq-mod.sourceforge.net/",
};

/// INDI's driver for Sky-Watcher and Orion mounts on an EQDIR cable, and its package.
pub(crate) const EQMOD: &str = "indi_eqmod_telescope";
pub(crate) const EQMOD_PACKAGE: &str = "indi-eqmod";

/// INDI drivers of common equipment that is connected through a generic USB serial chip: mounts on
/// an EQDIR cable, `OnStep`, the hand controllers of Sky-Watcher and Celestron, and focusers with
/// the protocols of `MoonLite` and myFocuserPro2. See the device pages of indilib.org.
pub(crate) const BEHIND_ADAPTERS: &[&str] = &[
    EQMOD,
    "indi_lx200_OnStep",
    "indi_synscan_telescope",
    "indi_celestron_gps",
    "indi_moonlite_focus",
    "indi_myfocuserpro2_focus",
];

/// Whether `device` is a generic USB serial adapter that does not tell what it is connected to.
pub(crate) fn is_adapter(device: &UsbDeviceDto) -> bool {
    matches!(
        match_device(&UsbDevice {
            id: device.id.clone(),
            vendor_id: device.vendor_id,
            product_id: device.product_id,
            manufacturer: device.manufacturer.clone(),
            product: device.product.clone(),
            serial_number: device.serial_number.clone(),
        }),
        Some(Hardware::Serial(..))
    )
}

enum Hardware {
    Instrument(Drivers),
    Serial(&'static str, &'static str),
    /// A serial flat panel the built-in `serial` backend drives (identified as NINA's SDKs do).
    FlatPanel(FlatModel),
}

fn match_device(device: &UsbDevice) -> Option<Hardware> {
    let name = format!(
        "{} {}",
        device.manufacturer.as_deref().unwrap_or_default(),
        device.product.as_deref().unwrap_or_default(),
    )
    .to_ascii_lowercase();
    if let Some(model) = FlatModel::ALL.into_iter().find(|model| {
        model.matches_usb(
            device.vendor_id,
            device.product_id,
            device.serial_number.as_deref(),
        )
    }) {
        return Some(Hardware::FlatPanel(model));
    }
    let cables = ["eqdir", "eqmod", "sky-watcher", "skywatcher"];
    if cables.iter().any(|cable| name.contains(cable)) {
        return Some(Hardware::Instrument(EQDIR));
    }
    let drivers = match (device.vendor_id, device.product_id) {
        (0x03c3, _) if name.contains("eaf") => Drivers {
            brand: "ZWO EAF",
            role: "Focuser",
            native: Some(Native::Eaf),
            indi: "indi_asi_focuser",
            ascom: &["zwo", "asieaf"],
            ..ZWO
        },
        (0x03c3, _) if name.contains("efw") => Drivers {
            brand: "ZWO EFW",
            role: "FilterWheel",
            native: Some(Native::Efw),
            indi: "indi_asi_wheel",
            ascom: &["zwo", "asiefw"],
            ..ZWO
        },
        (0x03c3, _) => ZWO,
        (0x1618, _) | (0x16c0, 0x081a) => QHY,
        (0xa0a0, 0xf001) => Drivers {
            role: "FilterWheel",
            native: Some(Native::PlayerOneWheel),
            indi: "indi_playerone_wheel",
            ..PLAYER_ONE
        },
        (0xa0a0, _) => PLAYER_ONE,
        (0xf266, _) => SVBONY,
        (0x20e7, _) => ATIK,
        (0x1e10, _) if name.contains("atik") => ATIK,
        (0x04d8, 0x003f) => Drivers {
            role: "FilterWheel",
            indi: "indi_atik_wheel",
            ..ATIK
        },
        (0x1347, _) => MORAVIAN,
        (0x04a9, _) if name.contains("eos") || name.contains("powershot") => Drivers {
            brand: "Canon",
            native: cfg!(windows).then_some(Native::Canon),
            ..DSLR
        },
        (0x04b0, _)
            if ["nikon d", "nikon z", "dsc", "coolpix", "camera"]
                .iter()
                .any(|brand| name.contains(brand)) =>
        {
            Drivers {
                brand: "Nikon",
                ..DSLR
            }
        }
        (0x0403, 0x6001 | 0x6010 | 0x6011 | 0x6014 | 0x6015) => {
            return Some(Hardware::Serial(
                "FTDI USB serial",
                "https://ftdichip.com/drivers/vcp-drivers/",
            ));
        }
        (0x1a86, 0x5523 | 0x7523) => {
            return Some(Hardware::Serial(
                "CH340 USB serial",
                "https://www.wch-ic.com/downloads/CH341SER_EXE.html",
            ));
        }
        (0x067b, 0x2303 | 0x23a3 | 0x23c3 | 0x23d3) => {
            return Some(Hardware::Serial(
                "Prolific USB serial",
                "https://www.prolific.com.tw/",
            ));
        }
        (0x10c4, 0xea60 | 0xea70 | 0xea71) => {
            return Some(Hardware::Serial(
                "CP210x USB serial",
                "https://www.silabs.com/developer-tools/usb-to-uart-bridge-vcp-drivers",
            ));
        }
        // The veTEC533C/ATR533C may report only "USB3.0 Camera" to Windows.
        (0x0547, 0x12bc) => touptek(&name).unwrap_or(TOUPTEK),
        (0x0547 | 0x04b4, _) => touptek(&name)?,
        _ => return None,
    };
    Some(Hardware::Instrument(drivers))
}

fn touptek(name: &str) -> Option<Drivers> {
    let families = [
        (
            "altair",
            "Altair",
            ToupTekFamily::Altair,
            "altaircam",
            "indi_altair_ccd",
        ),
        (
            "mallincam",
            "MallinCam",
            ToupTekFamily::MallinCam,
            "mallincam",
            "indi_mallincam_ccd",
        ),
        (
            "ogma",
            "OGMA",
            ToupTekFamily::Ogma,
            "ogmacam",
            "indi_ogma_ccd",
        ),
        (
            "omegon",
            "Omegon",
            ToupTekFamily::Omegon,
            "omegonprocam",
            "indi_omegonpro_ccd",
        ),
        (
            "rising",
            "RisingCam",
            ToupTekFamily::RisingCam,
            "nncam",
            "indi_nncam_ccd",
        ),
        (
            "svbony",
            "SVBONY (ToupTek)",
            ToupTekFamily::Svbony,
            "svbonycam",
            "indi_svbonycam_ccd",
        ),
    ];
    for (key, brand, family, stem, indi) in families {
        if name.contains(key) {
            return Some(Drivers {
                brand,
                native: Some(Native::ToupTek(family, stem)),
                indi,
                ..TOUPTEK
            });
        }
    }
    (name.contains("touptek") || name.contains("toupcam")).then_some(TOUPTEK)
}

pub(super) fn map(attached: Vec<UsbDevice>, config: &SdkConfig) -> Vec<UsbDeviceDto> {
    let roots = library_roots();
    let mut ports = None;
    #[cfg(windows)]
    let mut registered = None;
    attached
        .into_iter()
        .map(|device| {
            let candidates = match match_device(&device) {
                Some(Hardware::Instrument(drivers)) => {
                    let items = drivers.candidates(config, &roots);
                    #[cfg(windows)]
                    let items = {
                        let mut items = items;
                        items.push(drivers.ascom(registered.get_or_insert_with(|| {
                            ferrosky_ascom::registered_drivers().unwrap_or_default()
                        })));
                        items
                    };
                    items
                }
                Some(Hardware::Serial(name, link)) => {
                    let ports = ports.get_or_insert_with(crate::serial_ports::sample);
                    vec![candidate(
                        name.to_owned(),
                        UsbDriverBackend::Native,
                        ports.items.iter().flatten().any(|port| {
                            port.vendor_id == Some(device.vendor_id) && port.product_id == Some(device.product_id)
                        }),
                        format!("Install the OS serial driver from {link} and choose the driver for the equipment attached to it."),
                    )]
                }
                Some(Hardware::FlatPanel(model)) => {
                    let ports = ports.get_or_insert_with(crate::serial_ports::sample);
                    vec![candidate(
                        model.name().to_owned(),
                        UsbDriverBackend::Native,
                        ports.items.iter().flatten().any(|port| {
                            port.vendor_id == Some(device.vendor_id) && port.product_id == Some(device.product_id)
                        }),
                        format!(
                            "Built-in serial driver: rescan the flat device and choose the {} (ID serial:{}:<port>). Install the OS serial driver if no port appears.",
                            model.name(),
                            model.key()
                        ),
                    )]
                }
                None => Vec::new(),
            };
            UsbDeviceDto {
                id: device.id,
                vendor_id: device.vendor_id,
                product_id: device.product_id,
                manufacturer: device.manufacturer,
                product: device.product,
                serial_number: device.serial_number,
                candidates,
            }
        })
        .collect()
}

impl Drivers {
    fn candidates(&self, config: &SdkConfig, roots: &[PathBuf]) -> Vec<UsbDriverCandidateDto> {
        let mut items = Vec::with_capacity(3);
        if let Some(sdk) = self.native {
            items.push(advised(
                candidate(
                    format!("{} SDK", self.brand),
                    UsbDriverBackend::Native,
                    sdk.installed(config, roots),
                    sdk.install(self.vendor),
                ),
                sdk.advice(),
                [("vendor", self.vendor)],
            ));
        }
        if cfg!(unix) && self.indi == DSLR.indi {
            items.push(advised(
                candidate(
                    format!("{} (libgphoto2)", self.brand),
                    UsbDriverBackend::Native,
                    ferrosky_dev_gphoto::library_installed(),
                    "Built-in driver: install the package libgphoto2 (Debian and Ubuntu: \
                     libgphoto2-6, macOS: brew install libgphoto2) and search again."
                        .to_owned(),
                ),
                "driver-install-gphoto",
                [],
            ));
        }
        items.push(UsbDriverCandidateDto {
            driver: Some(self.indi.to_owned()),
            ..advised(
                candidate(
                    format!("{} INDI", self.brand),
                    UsbDriverBackend::Indi,
                    crate::indi::catalogue::installed(self.indi),
                    format!(
                        "Install the {} package on the INDI host (driver {}).",
                        self.package, self.indi
                    ),
                ),
                "driver-install-indi",
                [("package", self.package), ("driver", self.indi)],
            )
        });
        items
    }

    #[cfg(windows)]
    fn ascom(&self, registered: &[ferrosky_ascom::RegisteredDriver]) -> UsbDriverCandidateDto {
        let driver = registered.iter().find(|driver| {
            driver.device_type.name() == self.role
                && format!("{} {}", driver.prog_id, driver.name)
                    .to_ascii_lowercase()
                    .split(|ch: char| !ch.is_ascii_alphanumeric())
                    .any(|word| self.ascom.iter().any(|prefix| word.starts_with(prefix)))
        });
        advised(
            candidate(
                driver.map_or_else(
                    || format!("{} ASCOM", self.brand),
                    |driver| driver.name.clone(),
                ),
                UsbDriverBackend::Ascom,
                driver.is_some(),
                format!("Install the Windows ASCOM driver from {}.", self.vendor),
            ),
            "driver-install-ascom",
            [("vendor", self.vendor)],
        )
    }
}

fn candidate(
    name: String,
    backend: UsbDriverBackend,
    installed: bool,
    install: String,
) -> UsbDriverCandidateDto {
    UsbDriverCandidateDto {
        name,
        backend,
        installed,
        install,
        install_reason: None,
        install_args: BTreeMap::new(),
        driver: None,
    }
}

/// `candidate` with its advice as a stable id and values, for a text in the reader's language.
fn advised<const N: usize>(
    candidate: UsbDriverCandidateDto,
    reason: &str,
    values: [(&str, &str); N],
) -> UsbDriverCandidateDto {
    UsbDriverCandidateDto {
        install_reason: Some(reason.to_owned()),
        install_args: values
            .into_iter()
            .map(|(name, value)| (name.to_owned(), value.to_owned()))
            .collect(),
        ..candidate
    }
}

impl Native {
    /// The id of [`Self::install`].
    fn advice(self) -> &'static str {
        match self {
            Self::Atik | Self::Moravian => "driver-install-vendor",
            Self::Canon => "driver-install-canon",
            _ => "driver-install-library",
        }
    }

    fn install(self, vendor: &str) -> String {
        match self {
            Self::Atik => {
                format!("Install the software from {vendor}. Ferrosky finds it after a restart.")
            }
            Self::Moravian => {
                format!("Install the drivers from {vendor}. Ferrosky finds them after a restart.")
            }
            Self::Canon => {
                "Set sdk.canon to the file EDSDK.dll of Canon's EOS Digital SDK, which Canon \
                            gives to registered developers."
                    .to_owned()
            }
            _ => format!(
                "Install the vendor's library, for example with ferrosky sdk fetch and the archive from {vendor}. Ferrosky finds it after a restart."
            ),
        }
    }

    fn installed(self, config: &SdkConfig, roots: &[PathBuf]) -> bool {
        let (path, stem) = match self {
            Self::Asi => (config.asi.as_deref(), "ASICamera2"),
            Self::Eaf => (
                config.zwo.as_deref(),
                if cfg!(windows) {
                    "EAF_focuser"
                } else {
                    "EAFFocuser"
                },
            ),
            Self::Efw => (
                config.zwo.as_deref(),
                if cfg!(windows) {
                    "EFW_filter"
                } else {
                    "EFWFilter"
                },
            ),
            Self::Qhy => (config.qhy.as_deref(), "qhyccd"),
            Self::PlayerOne => (config.player_one.as_deref(), "PlayerOneCamera"),
            Self::PlayerOneWheel => (config.player_one_wheel.as_deref(), "PlayerOnePW"),
            Self::Svbony => (config.svbony.as_deref(), "SVBCameraSDK"),
            Self::Atik => (
                config.atik.as_deref(),
                if cfg!(windows) {
                    "AtikCameras"
                } else {
                    "atikcameras"
                },
            ),
            Self::Moravian => (config.moravian.as_deref(), "gxusb"),
            Self::Canon => (config.canon.as_deref(), "EDSDK"),
            Self::ToupTek(family, stem) => (
                config
                    .touptek
                    .iter()
                    .find(|item| item.family == family)
                    .map(|item| item.library.as_path()),
                stem,
            ),
        };
        let name = format!(
            "{}{stem}{}",
            std::env::consts::DLL_PREFIX,
            std::env::consts::DLL_SUFFIX
        );
        path.and_then(|path| resolve_path(path, roots).ok())
            .is_some_and(|path| {
                if matches!(self, Self::Eaf | Self::Efw | Self::Moravian) {
                    installed(&path, &name).is_some()
                } else {
                    path.is_file()
                }
            })
            || roots.iter().any(|root| installed(root, &name).is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn camera(vendor_id: u16, product_id: u16, product: &str) -> UsbDevice {
        UsbDevice {
            id: "camera".to_owned(),
            vendor_id,
            product_id,
            manufacturer: None,
            product: Some(product.to_owned()),
            serial_number: None,
        }
    }

    #[test]
    fn matches_cameras_without_treating_shared_vendor_ids_as_instruments() {
        let unknown = camera(0x0547, 0x0001, "USB interface");
        let touptek = camera(0x0547, 0x001f, "ToupCam");
        let asi = camera(0x03c3, 0x3210, "ASI camera");
        let vetec = camera(0x0547, 0x12bc, "USB3.0 Camera");
        let items = map(vec![unknown, touptek, asi, vetec], &SdkConfig::default());
        assert_eq!(items[0].candidates, []);
        assert_eq!(items[1].candidates[0].name, "ToupTek SDK");
        assert_eq!(items[2].candidates[0].name, "ZWO ASI SDK");
        assert_eq!(items[3].candidates[0].name, "ToupTek SDK");
    }

    #[test]
    fn classifies_explicit_serial_and_accessory_ids() {
        assert!(matches!(
            match_device(&camera(0x10c4, 0xea60, "bridge")),
            Some(Hardware::Serial(..))
        ));
        assert!(matches!(
            match_device(&camera(0xa0a0, 0xf001, "wheel")),
            Some(Hardware::Instrument(Drivers {
                native: Some(Native::PlayerOneWheel),
                ..
            }))
        ));
        assert!(match_device(&camera(0x10c4, 0xabcd, "unrelated USB device")).is_none());
    }

    #[test]
    fn an_eqdir_cable_leads_to_the_eqmod_driver() {
        let items = map(
            vec![
                camera(0x0403, 0x6001, "EQDIR Stick"),
                camera(0x0403, 0x6001, "FT232R USB UART"),
            ],
            &SdkConfig::default(),
        );
        let indi = &items[0].candidates[0];
        assert_eq!(indi.driver.as_deref(), Some("indi_eqmod_telescope"));
        assert_eq!(indi.install_args["package"], "indi-eqmod");
        assert!(!is_adapter(&items[0]));
        assert!(is_adapter(&items[1]));
    }

    #[test]
    fn names_serial_flat_panels_by_their_usb_ids() {
        let with_serial = |vendor_id, product_id, serial: &str| UsbDevice {
            serial_number: Some(serial.to_owned()),
            ..camera(vendor_id, product_id, "USB serial")
        };
        for (device, model) in [
            (with_serial(0x0403, 0x6001, "A8001234"), FlatModel::Alnitak),
            (camera(0x2341, 0x0043, "Arduino Uno"), FlatModel::Artesky),
            (
                with_serial(0x0403, 0x6015, "PEGASUSFM01"),
                FlatModel::FlatMaster,
            ),
        ] {
            assert!(
                matches!(match_device(&device), Some(Hardware::FlatPanel(found)) if found == model)
            );
        }
        // Other FTDI bridges stay generic serial adapters.
        assert!(matches!(
            match_device(&with_serial(0x0403, 0x6001, "FT0001")),
            Some(Hardware::Serial(..))
        ));
        assert!(matches!(
            match_device(&with_serial(0x0403, 0x6015, "DO01")),
            Some(Hardware::Serial(..))
        ));
    }

    #[test]
    fn checks_configured_sdk_file_and_does_not_require_loading_it() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("installed");
        let config = SdkConfig {
            asi: Some(file.clone()),
            ..Default::default()
        };
        assert!(!Native::Asi.installed(&config, &[]));
        std::fs::write(file, []).unwrap();
        assert!(Native::Asi.installed(&config, &[]));
    }
}
