// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Distribution-installed INDI driver catalogue and executable lookup.

use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    io::{self, Read},
    path::{Path, PathBuf},
};

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_profile::settings::valid_indi_driver_id;
use ferrosky_proto::IndiDriverDto;
use roxmltree::{Document, ParsingOptions};

const MAX_XML_BYTES: u64 = 2 * 1024 * 1024;
/// Programs named like a driver that are tools of INDI or, like `indi_lx200generic`, only the
/// common base of drivers listed by their own names.
const TOOLS: &[&str] = &[
    "indi_eval",
    "indi_getdevice",
    "indi_getprop",
    "indi_hid_test",
    "indi_lx200generic",
    "indi_setprop",
];

/// Where INDI and drivers of other makers are installed: `bin` with the programs and `share/indi`
/// with their descriptions. `INDIPREFIX` is INDI's own variable for a server elsewhere.
fn prefixes() -> Vec<PathBuf> {
    let mut prefixes: Vec<PathBuf> = env::var_os("INDIPREFIX")
        .map(PathBuf::from)
        .into_iter()
        .chain(["/usr", "/usr/local", "/opt/homebrew"].map(PathBuf::from))
        .collect();
    let path = env::var_os("PATH").unwrap_or_default();
    prefixes.extend(
        env::split_paths(&path)
            .filter(|directory| directory.ends_with("bin"))
            .filter_map(|directory| Some(directory.parent()?.to_owned())),
    );
    let mut seen = BTreeSet::new();
    prefixes.retain(|prefix| prefix.is_absolute() && seen.insert(prefix.clone()));
    prefixes
}

pub(crate) struct Driver {
    pub(crate) dto: IndiDriverDto,
    pub(crate) executable: Option<PathBuf>,
}

pub(crate) async fn drivers() -> DeviceResult<Vec<Driver>> {
    if !cfg!(unix) {
        return Ok(Vec::new());
    }
    tokio::task::spawn_blocking(|| {
        load().map_err(|error| {
            DeviceError::new(ErrorKind::Io, "could not read the INDI driver catalogue")
                .with_source(error)
        })
    })
    .await
    .map_err(|error| {
        DeviceError::new(ErrorKind::Internal, "INDI driver catalogue reader stopped")
            .with_source(error)
    })?
}

fn load() -> io::Result<Vec<Driver>> {
    load_from(&prefixes())
}

fn load_from(prefixes: &[PathBuf]) -> io::Result<Vec<Driver>> {
    let mut paths = Vec::new();
    for prefix in prefixes {
        let entries = match fs::read_dir(prefix.join("share/indi")) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        for entry in entries.take(4096) {
            let path = entry?.path();
            // `*_sk.xml` describes the properties of a driver, not the driver.
            if path.extension().is_some_and(|ext| ext == "xml")
                && !path.to_string_lossy().ends_with("_sk.xml")
            {
                paths.push(path);
            }
        }
    }
    paths.sort();
    let mut parsed = Vec::new();
    for path in paths {
        match read_xml(&path) {
            Ok(entries) => parsed.extend(entries),
            Err(error) => {
                tracing::debug!(path = %path.display(), %error, "skipping invalid INDI catalogue file");
            }
        }
    }
    let mut entries = merge(parsed);
    let known: BTreeSet<_> = entries.iter().map(|entry| entry.id.clone()).collect();
    entries.extend(undescribed(prefixes, &known));
    entries.sort_by(|a, b| {
        (&a.family, &a.manufacturer, &a.name, &a.id).cmp(&(
            &b.family,
            &b.manufacturer,
            &b.name,
            &b.id,
        ))
    });
    Ok(entries
        .into_iter()
        .map(|mut dto| {
            let executable = executable(prefixes, &dto.id);
            dto.installed = executable.is_some();
            Driver { dto, executable }
        })
        .collect())
}

/// Installed drivers that no catalogue file describes, as some makers ship them.
fn undescribed(prefixes: &[PathBuf], known: &BTreeSet<String>) -> Vec<IndiDriverDto> {
    let names: BTreeSet<String> = prefixes
        .iter()
        .filter_map(|prefix| fs::read_dir(prefix.join("bin")).ok())
        .flatten()
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter(|name| {
            name.starts_with("indi_")
                && valid_indi_driver_id(name)
                && !known.contains(name)
                && !TOOLS.contains(&name.as_str())
        })
        .collect();
    names
        .into_iter()
        .map(|id| IndiDriverDto {
            name: id.trim_start_matches("indi_").replace('_', " "),
            id,
            family: "Other".to_owned(),
            manufacturer: None,
            version: None,
            installed: true,
            models: Vec::new(),
            suggested_for: Vec::new(),
            possible_for: Vec::new(),
            package: None,
        })
        .collect()
}

fn read_xml(path: &Path) -> io::Result<Vec<Parsed>> {
    if !fs::metadata(path)?.is_file() {
        return Ok(Vec::new());
    }
    let mut input = String::new();
    let file = fs::File::open(path)?;
    if file.take(MAX_XML_BYTES + 1).read_to_string(&mut input)? as u64 > MAX_XML_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "INDI XML exceeds the catalogue size limit",
        ));
    }
    parse_xml(&input).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

/// One catalogue `<device>` entry.
struct Parsed {
    dto: IndiDriverDto,
    /// The device label equals the driver's own name, which marks the entry INDI files under
    /// the driver itself rather than under a product that reuses its executable.
    canonical: bool,
}

/// One entry per driver executable. Several catalogue devices can share an executable (the
/// `iOptron SkyGuider Pro` and the `Telescope Simulator` both run `indi_simulator_telescope`);
/// the entry whose label matches the driver name wins, else the first one in catalogue order.
fn merge(parsed: Vec<Parsed>) -> Vec<IndiDriverDto> {
    let mut entries: BTreeMap<String, Parsed> = BTreeMap::new();
    let mut models: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for entry in parsed {
        let models = models.entry(entry.dto.id.clone()).or_default();
        if !models.contains(&entry.dto.name) {
            models.push(entry.dto.name.clone());
        }
        match entries.get(&entry.dto.id) {
            Some(existing) if existing.canonical || !entry.canonical => {}
            _ => {
                entries.insert(entry.dto.id.clone(), entry);
            }
        }
    }
    entries
        .into_values()
        .map(|mut entry| {
            entry.dto.models = models.remove(&entry.dto.id).unwrap_or_default();
            entry.dto
        })
        .collect()
}

fn parse_xml(input: &str) -> Result<Vec<Parsed>, roxmltree::Error> {
    let document = Document::parse_with_options(
        input,
        ParsingOptions {
            nodes_limit: 100_000,
            ..ParsingOptions::default()
        },
    )?;
    let mut result = Vec::new();
    for group in document
        .descendants()
        .filter(|node| node.has_tag_name("devGroup"))
    {
        let family = group.attribute("group").unwrap_or("Other");
        for device in group.children().filter(|node| node.has_tag_name("device")) {
            let Some(driver) = device.children().find(|node| node.has_tag_name("driver")) else {
                continue;
            };
            let Some(id) = driver
                .text()
                .map(str::trim)
                .filter(|id| valid_indi_driver_id(id))
            else {
                continue;
            };
            let metadata = |tag| {
                device
                    .children()
                    .find(|node| node.has_tag_name(tag))
                    .and_then(|node| node.text())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
            };
            let label = device.attribute("label");
            let plain = |text: &str| {
                text.chars()
                    .filter(char::is_ascii_alphanumeric)
                    .collect::<String>()
                    .to_ascii_lowercase()
            };
            let canonical =
                label.is_some() && label.map(plain) == driver.attribute("name").map(plain);
            let dto = IndiDriverDto {
                id: id.to_owned(),
                name: label
                    .or_else(|| driver.attribute("name"))
                    .unwrap_or(id)
                    .to_owned(),
                family: family.to_owned(),
                manufacturer: device
                    .attribute("manufacturer")
                    .map(str::to_owned)
                    .or_else(|| metadata("manufacturer")),
                version: metadata("version"),
                installed: false,
                models: Vec::new(),
                suggested_for: Vec::new(),
                possible_for: Vec::new(),
                package: None,
            };
            result.push(Parsed { dto, canonical });
        }
    }
    Ok(result)
}

/// The installed program `indiserver`.
pub(crate) fn server() -> Option<PathBuf> {
    executable(&prefixes(), "indiserver")
}

/// The command that installs `indiserver` on this system.
pub(crate) fn install_command() -> Option<&'static str> {
    install_command_for(&fs::read_to_string("/etc/os-release").ok()?)
}

/// The command that installs the CA certificates on this system.
#[cfg(target_os = "linux")]
pub(crate) fn certificates_command() -> Option<&'static str> {
    by_distribution(
        &fs::read_to_string("/etc/os-release").ok()?,
        "sudo pacman -S --needed ca-certificates",
        "sudo apt install ca-certificates",
    )
}

fn install_command_for(os_release: &str) -> Option<&'static str> {
    by_distribution(
        os_release,
        "sudo pacman -S --needed libindi",
        "sudo apt install indi-bin",
    )
}

fn by_distribution(
    os_release: &str,
    arch: &'static str,
    debian: &'static str,
) -> Option<&'static str> {
    let mut ids = os_release
        .lines()
        .filter_map(|line| line.strip_prefix("ID=").or(line.strip_prefix("ID_LIKE=")))
        .flat_map(|value| value.trim_matches('"').split_whitespace());
    ids.find_map(|id| match id {
        "arch" => Some(arch),
        "debian" | "ubuntu" => Some(debian),
        _ => None,
    })
}

/// Whether the program of a driver is installed.
pub(crate) fn installed(driver: &str) -> bool {
    cfg!(unix) && executable(&prefixes(), driver).is_some()
}

fn executable(prefixes: &[PathBuf], name: &str) -> Option<PathBuf> {
    if !valid_indi_driver_id(name) {
        return None;
    }
    prefixes
        .iter()
        .map(|prefix| prefix.join("bin").join(name))
        .find(|path| {
            let Ok(metadata) = fs::metadata(path) else {
                return false;
            };
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
            }
            #[cfg(not(unix))]
            metadata.is_file()
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Drivers of other makers: described in a file of their own, or not described at all.
    #[test]
    fn third_party_drivers_are_listed_with_all_their_models() {
        let dir = tempfile::tempdir().unwrap();
        let (vendor, bin) = (dir.path().join("share/indi"), dir.path().join("bin"));
        fs::create_dir_all(&vendor).unwrap();
        fs::create_dir_all(&bin).unwrap();
        fs::write(
            vendor.join("drivers.xml"),
            r#"<driversList><devGroup group="Telescopes">
                <device label="iOptron CEM26" manufacturer="iOptron"><driver name="iOptronV3">indi_ioptronv3_telescope</driver></device>
                <device label="iOptron GEM28" manufacturer="iOptron"><driver name="iOptronV3">indi_ioptronv3_telescope</driver></device>
                <device label="iOptron v3" manufacturer="iOptron"><driver name="iOptronV3">indi_ioptronv3_telescope</driver></device>
            </devGroup></driversList>"#,
        )
        .unwrap();
        fs::write(
            vendor.join("indi_playerone.xml"),
            r#"<driversList><devGroup group="CCDs">
                <device label="PlayerOne CCD" manufacturer="PlayerOne"><driver name="PlayerOne CCD">indi_playerone_ccd</driver></device>
            </devGroup></driversList>"#,
        )
        .unwrap();
        fs::write(vendor.join("indi_playerone_sk.xml"), "<INDIDriver/>").unwrap();
        for program in [
            "indi_ioptronv3_telescope",
            "indi_playerone_ccd",
            "indi_astrolink4",
            "indi_getprop",
            "indiserver",
        ] {
            let path = bin.join(program);
            fs::write(&path, []).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
        let drivers = load_from(&[dir.path().to_owned()]).unwrap();
        let ids: Vec<_> = drivers
            .iter()
            .map(|driver| driver.dto.id.as_str())
            .collect();
        assert_eq!(
            ids,
            [
                "indi_playerone_ccd",
                "indi_astrolink4",
                "indi_ioptronv3_telescope"
            ]
        );
        assert!(drivers.iter().all(|driver| driver.dto.installed));
        assert_eq!(drivers[2].dto.name, "iOptron v3");
        assert_eq!(
            drivers[2].dto.models,
            ["iOptron CEM26", "iOptron GEM28", "iOptron v3"]
        );
    }

    #[test]
    fn the_install_command_fits_the_distribution() {
        let cachyos = "NAME=\"CachyOS Linux\"\nID=cachyos\nID_LIKE=arch\n";
        assert!(install_command_for(cachyos).unwrap().contains("libindi"));
        let ubuntu = "ID=ubuntu\nID_LIKE=debian\nVERSION_ID=\"24.04\"\n";
        assert!(install_command_for(ubuntu).unwrap().contains("indi-bin"));
        assert_eq!(install_command_for("ID=nixos\n"), None);
    }

    #[test]
    fn catalogues_keep_driver_family_and_skip_unsafe_ids() {
        let xml = r#"<driversList>
            <devGroup group="Telescopes">
                <device label="Telescope Simulator" manufacturer="INDI"><driver name="Simulator">indi_simulator_telescope</driver><version>1.0</version></device>
                <device label="Broken"><driver>../arbitrary</driver></device>
            </devGroup>
            <devGroup group="CCDs">
                <device><driver name="CCD Simulator">indi_simulator_ccd</driver><manufacturer>INDI</manufacturer></device>
            </devGroup>
        </driversList>"#;
        let drivers: Vec<_> = parse_xml(xml).unwrap().into_iter().map(|p| p.dto).collect();
        assert_eq!(drivers.len(), 2);
        assert_eq!(drivers[0].id, "indi_simulator_telescope");
        assert_eq!(drivers[0].name, "Telescope Simulator");
        assert_eq!(drivers[0].family, "Telescopes");
        assert_eq!(drivers[0].manufacturer.as_deref(), Some("INDI"));
        assert_eq!(drivers[0].version.as_deref(), Some("1.0"));
        assert_eq!(drivers[1].family, "CCDs");
        assert_eq!(drivers[1].manufacturer.as_deref(), Some("INDI"));
    }

    #[test]
    fn shared_executables_keep_the_entry_named_after_the_driver() {
        let xml = r#"<driversList>
            <devGroup group="Telescopes">
                <device label="iOptron SkyGuider Pro" manufacturer="iOptron"><driver name="Telescope Simulator">indi_simulator_telescope</driver></device>
                <device label="Telescope Simulator" manufacturer="Simulator"><driver name="Telescope Simulator">indi_simulator_telescope</driver></device>
                <device label="iOptron iEQ30 Pro" manufacturer="iOptron"><driver name="iOptron v3">indi_ioptronv3_telescope</driver></device>
                <device label="iOptron CEM40" manufacturer="iOptron"><driver name="iOptron v3">indi_ioptronv3_telescope</driver></device>
            </devGroup>
        </driversList>"#;
        let drivers = merge(parse_xml(xml).unwrap());
        assert_eq!(drivers.len(), 2);
        let simulator = drivers
            .iter()
            .find(|d| d.id == "indi_simulator_telescope")
            .unwrap();
        assert_eq!(simulator.name, "Telescope Simulator");
        assert_eq!(simulator.manufacturer.as_deref(), Some("Simulator"));
        // No label matches the driver name: the first entry in catalogue order stays.
        let ioptron = drivers
            .iter()
            .find(|d| d.id == "indi_ioptronv3_telescope")
            .unwrap();
        assert_eq!(ioptron.name, "iOptron iEQ30 Pro");
    }
}
