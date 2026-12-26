// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Distribution-installed INDI driver catalogue and executable lookup.

use std::{
    collections::BTreeMap,
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
};

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_profile::settings::valid_indi_driver_id;
use ferrosky_proto::IndiDriverDto;
use roxmltree::{Document, ParsingOptions};

const MAX_XML_BYTES: u64 = 2 * 1024 * 1024;
const CATALOGUES: &[&str] = &[
    "/usr/share/indi",
    "/usr/local/share/indi",
    "/opt/homebrew/share/indi",
];
const EXECUTABLES: &[&str] = &["/usr/bin", "/usr/local/bin", "/opt/homebrew/bin"];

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
    let mut paths = Vec::new();
    for directory in CATALOGUES {
        let entries = match fs::read_dir(directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        for entry in entries.take(4096) {
            let path = entry?.path();
            if path.extension().is_some_and(|ext| ext == "xml") {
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
            let executable = executable(&dto.id);
            dto.installed = executable.is_some();
            Driver { dto, executable }
        })
        .collect())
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
    for entry in parsed {
        match entries.get(&entry.dto.id) {
            Some(existing) if existing.canonical || !entry.canonical => {}
            _ => {
                entries.insert(entry.dto.id.clone(), entry);
            }
        }
    }
    entries.into_values().map(|entry| entry.dto).collect()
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
            let canonical = label.is_some() && label == driver.attribute("name");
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
            };
            result.push(Parsed { dto, canonical });
        }
    }
    Ok(result)
}

pub(crate) fn executable(name: &str) -> Option<PathBuf> {
    if !valid_indi_driver_id(name) {
        return None;
    }
    EXECUTABLES
        .iter()
        .map(|root| Path::new(root).join(name))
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
    use super::{merge, parse_xml};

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
