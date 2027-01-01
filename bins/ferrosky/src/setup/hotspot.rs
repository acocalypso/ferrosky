// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The hotspot step of `ferrosky setup`. The work is done by the script `ferrosky-hotspot` of the
//! Linux packages (`packaging/linux`), which also runs when the computer starts.

use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::bail;
use clap::ValueEnum;

use crate::i18n::{Language, say};

const SCRIPT: &str = "/usr/bin/ferrosky-hotspot";

/// When the computer opens its own Wi-Fi network.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub(super) enum When {
    /// After a start without a known network.
    Auto,
    /// After every start.
    Always,
    /// Never.
    Off,
}

impl When {
    const fn arguments(self) -> &'static [&'static str] {
        match self {
            Self::Auto => &["on"],
            Self::Always => &["on", "--always"],
            Self::Off => &["off"],
        }
    }
}

/// Whether the script is there, `NetworkManager` runs and the computer has Wi-Fi.
fn possible() -> bool {
    cfg!(target_os = "linux")
        && Path::new(SCRIPT).exists()
        && Command::new(SCRIPT)
            .arg("possible")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
}

/// Sets the hotspot up as `wanted` says, or asks. The script asks for the password itself and
/// shows how to connect.
pub(super) fn offer(language: Language, asks: bool, wanted: Option<When>) -> anyhow::Result<()> {
    if wanted.is_none() && !asks {
        return Ok(());
    }
    if !possible() {
        if wanted.is_some_and(|when| when != When::Off) {
            bail!(say!(language, "cli-setup-hotspot-impossible"));
        }
        return Ok(());
    }
    let when = match wanted {
        Some(when) => when,
        None if language.ask(&say!(language, "cli-setup-hotspot-question"), true)? => When::Auto,
        None => return Ok(()),
    };
    println!();
    let done = Command::new(SCRIPT)
        .args(when.arguments())
        .status()
        .is_ok_and(|status| status.success());
    if !done {
        // The other answers of the setup still count.
        println!("{}", say!(language, "cli-setup-hotspot-failed"));
    }
    println!();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_computer_without_the_script_says_so_only_when_asked_for() {
        if Path::new(SCRIPT).exists() {
            return;
        }
        assert!(offer(Language::English, true, None).is_ok());
        assert!(offer(Language::English, false, Some(When::Off)).is_ok());
        assert!(offer(Language::English, false, Some(When::Auto)).is_err());
    }
}
