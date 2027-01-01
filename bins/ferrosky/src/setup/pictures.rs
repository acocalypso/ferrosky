// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Where `ferrosky setup` lets people find their pictures: USB drives on a computer without a
//! desktop (the script `ferrosky-usb` of the Linux packages) and a link in the home directory.

use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::bail;

use crate::i18n::{Language, say};

const SCRIPT: &str = "/usr/bin/ferrosky-usb";
/// The pictures of the service (`crates/app/src/paths.rs`), one folder per instance.
const IMAGES: &str = "/var/lib/ferrosky/images";

/// Attaches USB drives from now on, or no more, as `wanted` says, or asks.
pub(super) fn offer_usb(
    language: Language,
    asks: bool,
    wanted: Option<bool>,
) -> anyhow::Result<()> {
    if wanted.is_none() && !asks {
        return Ok(());
    }
    if !cfg!(target_os = "linux") || !Path::new(SCRIPT).exists() {
        if wanted == Some(true) {
            bail!(say!(language, "cli-setup-usb-impossible"));
        }
        return Ok(());
    }
    let on = match wanted {
        Some(on) => on,
        None if language.ask(&say!(language, "cli-setup-usb-question"), true)? => true,
        None => return Ok(()),
    };
    println!();
    if !succeeds(Command::new(SCRIPT).arg(if on { "on" } else { "off" })) {
        // The other answers of the setup still count.
        println!("{}", say!(language, "cli-setup-usb-failed"));
    }
    println!();
    Ok(())
}

/// Puts the link `Ferrosky` to the pictures of the service into the home directory of the person
/// who called `sudo`, and lets them delete and move pictures. Returns the link, if it is there.
pub(super) fn link_in_home(instance: &str) -> Option<String> {
    let images = Path::new(IMAGES).join(instance);
    let user = std::env::var("SUDO_USER").ok()?;
    if !cfg!(target_os = "linux") || user == "root" || !images.is_dir() {
        return None;
    }
    let entry = Command::new("getent")
        .args(["passwd", &user])
        .output()
        .ok()?;
    let home = home_of(&String::from_utf8_lossy(&entry.stdout))?;
    let name = if instance == "default" {
        "Ferrosky".to_owned()
    } else {
        format!("Ferrosky-{instance}")
    };
    let link = Path::new(&home).join(name);
    if link.symlink_metadata().is_err() {
        // As the person themselves, so nothing in their home directory can mislead root.
        let made = succeeds(
            Command::new("runuser")
                .args(["-u", &user, "--", "ln", "-s", "--"])
                .args([&images, &link]),
        );
        if !made {
            return None;
        }
    }
    if std::fs::read_link(&link).ok()? != images {
        return None;
    }
    // New folders are writable for the group already, older ones are not. Counts from the next
    // sign-in of the person.
    let _ = succeeds(Command::new("usermod").args(["-aG", "ferrosky", &user]));
    let _ = succeeds(
        Command::new("find")
            .arg(&images)
            .args(["-type", "d", "-exec", "chmod", "g+w", "--", "{}", "+"]),
    );
    Some(link.display().to_string())
}

/// The home directory in a line of `getent passwd`.
fn home_of(entry: &str) -> Option<String> {
    let home = entry.trim_end().split(':').nth(5)?;
    (home.starts_with('/') && home.len() > 1).then(|| home.to_owned())
}

fn succeeds(command: &mut Command) -> bool {
    command
        .stdin(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_home_directory() {
        let home = |entry| home_of(entry);
        assert_eq!(
            home("pi:x:1000:1000:,,,:/home/pi:/bin/bash\n").as_deref(),
            Some("/home/pi")
        );
        assert_eq!(
            home("nobody:x:65534:65534:nobody:/:/usr/sbin/nologin"),
            None
        );
        assert_eq!(home(""), None);
    }

    #[test]
    fn usb_drives_need_the_script() {
        if Path::new(SCRIPT).exists() {
            return;
        }
        assert!(offer_usb(Language::English, true, None).is_ok());
        assert!(offer_usb(Language::English, false, Some(false)).is_ok());
        assert!(offer_usb(Language::English, false, Some(true)).is_err());
    }
}
