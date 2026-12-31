// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use std::collections::BTreeMap;
use std::io::{self, ErrorKind};

use ferrosky_ascom_model::DeviceType;
use ferrosky_core::error::{DeviceError, DeviceResult};
use windows::core::GUID;
use winreg::RegKey;
use winreg::enums::{
    HKEY_CLASSES_ROOT, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_32KEY,
    KEY_WOW64_64KEY,
};

/// A driver registered in the local ASCOM profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisteredDriver {
    /// ASCOM class advertised by the profile.
    pub device_type: DeviceType,
    /// Automation `ProgID` used for activation and native setup.
    pub prog_id: String,
    /// Display name registered in the ASCOM profile.
    pub name: String,
    /// The driver is a 32-bit library that runs only in the helper process.
    pub needs_helper: bool,
}

/// Read ASCOM device registrations from the user and machine profiles.
///
/// Prefer the current user's names, and merge duplicate `ProgIDs` case-insensitively.
/// Call from a blocking thread because registry reads are synchronous.
pub fn registered_drivers() -> DeviceResult<Vec<RegisteredDriver>> {
    #[cfg(target_pointer_width = "64")]
    let views = [KEY_WOW64_64KEY, KEY_WOW64_32KEY];
    #[cfg(target_pointer_width = "32")]
    let views = [KEY_WOW64_32KEY, KEY_WOW64_64KEY];

    let mut drivers = BTreeMap::new();
    for hive in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        let root = RegKey::predef(hive);
        for view in views {
            for device_type in DeviceType::ALL {
                let path = format!(r"Software\ASCOM\{} Drivers", device_type.name());
                let Some(device_key) = optional_key(&root, &path, view)? else {
                    continue;
                };
                for prog_id in device_key.enum_keys() {
                    let prog_id = prog_id?;
                    let Some(driver_key) = optional_key(&device_key, &prog_id, view)? else {
                        continue;
                    };
                    let name = driver_key
                        .get_value::<String, _>("")
                        .ok()
                        .filter(|name| !name.trim().is_empty())
                        .unwrap_or_else(|| prog_id.clone());
                    drivers
                        .entry((device_type.name(), prog_id.to_ascii_lowercase()))
                        .or_insert_with(|| RegisteredDriver {
                            device_type,
                            // A broken COM registration is reported when the driver is opened.
                            needs_helper: needs_helper(&prog_id).unwrap_or(false),
                            prog_id,
                            name,
                        });
                }
            }
        }
    }
    Ok(drivers.into_values().collect())
}

fn optional_key(parent: &RegKey, path: &str, view: u32) -> io::Result<Option<RegKey>> {
    match parent.open_subkey_with_flags(path, KEY_READ | view) {
        Ok(key) => Ok(Some(key)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// How COM can start a class, read from one registry view.
#[derive(Debug, Clone, Copy, Default)]
struct Servers {
    /// A library that loads into a process of this bitness.
    library: bool,
    /// A program, a service or a surrogate: it serves processes of either bitness.
    process: bool,
}

impl Servers {
    fn read(clsid: &GUID, view: u32) -> io::Result<Self> {
        let classes = RegKey::predef(HKEY_CLASSES_ROOT);
        let Some(class) = optional_key(&classes, &format!(r"CLSID\{{{clsid:?}}}"), view)? else {
            return Ok(Self::default());
        };
        let app = match class.get_value::<String, _>("AppID") {
            Ok(id) => optional_key(&classes, &format!(r"AppID\{id}"), view)?,
            Err(_) => None,
        };
        let hosted = app.is_some_and(|app| {
            ["LocalService", "DllSurrogate"]
                .iter()
                .any(|name| app.get_raw_value(name).is_ok())
        });
        Ok(Self {
            library: optional_key(&class, "InprocServer32", view)?.is_some(),
            process: hosted || optional_key(&class, "LocalServer32", view)?.is_some(),
        })
    }
}

/// Whether only a 32-bit process can load the driver. Always false in a 32-bit process.
pub(crate) fn needs_helper(prog_id: &str) -> DeviceResult<bool> {
    if cfg!(target_pointer_width = "32") {
        return Ok(false);
    }
    let clsid = class_id(prog_id)?;
    let native = Servers::read(&clsid, KEY_WOW64_64KEY)?;
    let narrow = Servers::read(&clsid, KEY_WOW64_32KEY)?;
    Ok(only_32_bit(native, narrow))
}

fn only_32_bit(native: Servers, narrow: Servers) -> bool {
    let loads_here = native.library || native.process || narrow.process;
    narrow.library && !loads_here
}

pub(crate) fn class_id(prog_id: &str) -> DeviceResult<GUID> {
    if prog_id.is_empty()
        || !prog_id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '.' || ch == '_')
    {
        return Err(DeviceError::invalid(format!(
            "invalid COM ProgID {prog_id:?}"
        )));
    }

    // CLSIDFromProgID can write a new class registration for an unknown ProgID.
    // Read the effective COM registration in the process view without creating keys.
    let classes = RegKey::predef(HKEY_CLASSES_ROOT);
    let key = classes
        .open_subkey(format!(r"{prog_id}\CLSID"))
        .map_err(|error| {
            if error.kind() == ErrorKind::NotFound {
                DeviceError::new(
                    ferrosky_core::error::ErrorKind::NotFound,
                    format!("ASCOM COM class {prog_id} is not registered for this process"),
                )
                .with_reason("device-driver-missing")
                .with_arg("driver", prog_id)
                .with_arg(
                    "detail",
                    format!("ASCOM COM class {prog_id} is not registered for this process"),
                )
                .with_source(error)
            } else {
                DeviceError::from(error)
            }
        })?;
    let clsid: String = key.get_value("")?;
    GUID::try_from(clsid.trim().trim_start_matches('{').trim_end_matches('}')).map_err(|error| {
        DeviceError::new(
            ferrosky_core::error::ErrorKind::Driver,
            format!("ASCOM COM class {prog_id} has an invalid CLSID"),
        )
        .with_source(error)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_lone_32_bit_library_needs_the_helper() {
        let none = Servers::default();
        let library = Servers {
            library: true,
            process: false,
        };
        let process = Servers {
            library: false,
            process: true,
        };
        let both = Servers {
            library: true,
            process: true,
        };
        assert!(only_32_bit(none, library));
        for (native, narrow) in [
            (none, none),
            (none, process),
            (none, both),
            (library, library),
            (library, none),
            (process, library),
        ] {
            assert!(!only_32_bit(native, narrow), "{native:?} {narrow:?}");
        }
    }

    #[test]
    #[cfg(target_pointer_width = "64")]
    fn the_views_of_the_registry_are_told_apart() {
        // Part of every Windows, for both bitnesses.
        assert!(!needs_helper("Scripting.Dictionary").unwrap());
        // Microsoft ships the script control for 32 bit only.
        match needs_helper("MSScriptControl.ScriptControl") {
            Ok(needs_helper) => assert!(needs_helper),
            Err(error) => eprintln!("skipped, no 32-bit script control: {error}"),
        }
        assert!(needs_helper("Ferrosky.DoesNotExist").is_err());
    }
}
