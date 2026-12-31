// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Practising with simulated devices, switched on by a client instead of `--sim`.
//!
//! The choice is a small file in the data directory, since the simulator can only be registered
//! at the start of the daemon. Switching it off empties every slot with a simulated device once,
//! so that none stays behind that cannot connect any more.

use crate::config::DaemonConfig;
use serde_json::json;
use std::{fs, io, path::Path};

const FILE: &str = "practice";
const ON: &str = "on\n";
const LEAVING: &str = "off\n";

/// What the file says at the start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Practice {
    /// Simulated devices fill the empty slots.
    On,
    /// It was switched off just now: take the simulated devices out of the profiles.
    Leaving,
    Off,
}

/// Read the choice at the start.
pub(crate) fn read(data: &Path) -> Practice {
    match fs::read_to_string(data.join(FILE)).as_deref() {
        Ok(ON) => Practice::On,
        Ok(LEAVING) => Practice::Leaving,
        _ => Practice::Off,
    }
}

/// Keep the choice for the next start.
pub(crate) fn write(data: &Path, on: bool) -> io::Result<()> {
    let part = data.join(format!("{FILE}.part"));
    fs::write(&part, if on { ON } else { LEAVING })?;
    fs::rename(part, data.join(FILE))
}

/// The simulated devices are out of the profiles.
pub(crate) fn left(data: &Path) {
    if let Err(error) = fs::remove_file(data.join(FILE)) {
        tracing::warn!(%error, "could not remove the practice file");
    }
}

/// Centering and polar alignment need a sky that can be solved. What the user set stays.
pub(crate) fn prepare(config: &mut DaemonConfig) {
    config.sim.get_or_insert_with(
        || json!({"sky": {"starDensityPerSqDeg": 6000.0, "limitingMag": 10.0}}),
    );
    config
        .platesolve
        .get_or_insert_with(Default::default)
        .simulator = true;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_choice_survives_until_the_next_start() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(read(dir.path()), Practice::Off);
        write(dir.path(), true).unwrap();
        assert_eq!(read(dir.path()), Practice::On);
        write(dir.path(), false).unwrap();
        assert_eq!(read(dir.path()), Practice::Leaving);
        left(dir.path());
        assert_eq!(read(dir.path()), Practice::Off);
    }

    #[test]
    fn own_simulator_settings_stay() {
        let mut config = DaemonConfig {
            sim: Some(json!({"camera": {"width": 128}})),
            ..DaemonConfig::default()
        };
        prepare(&mut config);
        assert_eq!(config.sim, Some(json!({"camera": {"width": 128}})));
        assert!(config.platesolve.is_some_and(|solve| solve.simulator));
    }
}
