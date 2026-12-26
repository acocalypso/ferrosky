// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use anyhow::Context as _;
use std::{ffi::OsString, path::Path};

use super::{Runner, install_file, run_checked};

const UNIT: &str = "ferroskyd@.service";
const SYSTEM: &str = include_str!("../../../../packaging/linux/ferroskyd@.service");
const USER: &str = include_str!("../../../../packaging/linux/ferroskyd-user@.service");

/// Enable the system unit. The Debian package ships the template in a vendor unit directory;
/// a copy in `/etc` would shadow later packaged updates, so write one only when no packaged
/// template exists.
pub(super) fn install_system(
    runner: &mut impl Runner,
    units: &Path,
    packaged: &[&Path],
    instance: &str,
) -> anyhow::Result<String> {
    if !packaged.iter().any(|dir| dir.join(UNIT).is_file()) {
        install_file(&units.join(UNIT), SYSTEM)?;
    }
    enable(runner, false, instance)
}

pub(super) fn install_user(
    runner: &mut impl Runner,
    config: &Path,
    daemon: &Path,
    instance: &str,
) -> anyhow::Result<String> {
    let text = USER.replace("@DAEMON@", &quote_path(daemon)?);
    install_file(&config.join("systemd/user").join(UNIT), &text)?;
    enable(runner, true, instance)
}

fn enable(runner: &mut impl Runner, user: bool, instance: &str) -> anyhow::Result<String> {
    change_startup(runner, user, instance, "enable")?;
    let mode = if user { "user" } else { "system" };
    Ok(format!(
        "Installed and started systemd {mode} unit ferroskyd@{instance}.service."
    ))
}

pub(super) fn uninstall(
    runner: &mut impl Runner,
    user: bool,
    instance: &str,
) -> anyhow::Result<String> {
    change_startup(runner, user, instance, "disable")?;
    Ok(format!(
        "Stopped and disabled systemd unit ferroskyd@{instance}.service."
    ))
}

fn change_startup(
    runner: &mut impl Runner,
    user: bool,
    instance: &str,
    action: &str,
) -> anyhow::Result<()> {
    let unit = format!("ferroskyd@{instance}.service");
    let mut args = vec![OsString::from(action), OsString::from("--now")];
    if user {
        args.insert(0, OsString::from("--user"));
    }
    args.push(OsString::from(&unit));
    run_checked(runner, "/usr/bin/systemctl", &args)?;
    Ok(())
}

fn quote_path(path: &Path) -> anyhow::Result<String> {
    let path = path.to_str().context("the daemon path must be UTF-8")?;
    anyhow::ensure!(
        !path.chars().any(char::is_control),
        "the daemon path contains control characters"
    );
    let escaped = path
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('%', "%%")
        .replace('$', "$$");
    Ok(format!("\"{escaped}\""))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::{RecordingRunner, response};
    use std::fs;

    #[test]
    fn linux_selects_mode_and_keeps_existing_definitions() {
        let root = tempfile::tempdir().unwrap();
        let units = root.path().join("system");
        let daemon = Path::new("/opt/Ferrosky 100%/ferroskyd");
        let mut runner = RecordingRunner {
            calls: Vec::new(),
            responses: [
                response(true, b""),
                response(true, b""),
                response(true, b""),
            ]
            .into(),
        };
        install_system(&mut runner, &units, &[], "rig2").unwrap();
        install_user(&mut runner, root.path(), daemon, "rig2").unwrap();
        let system = fs::read_to_string(units.join(UNIT)).unwrap();
        assert!(system.contains("ExecStart=/usr/bin/ferroskyd --instance %i --service"));
        let user = fs::read_to_string(root.path().join("systemd/user").join(UNIT)).unwrap();
        assert!(user.contains("ExecStart=\"/opt/Ferrosky 100%%/ferroskyd\" --instance %i"));
        assert!(!user.contains("--service"));
        assert_eq!(
            runner.calls[0].1,
            ["enable", "--now", "ferroskyd@rig2.service"]
        );
        assert_eq!(
            runner.calls[1].1,
            ["--user", "enable", "--now", "ferroskyd@rig2.service"]
        );
        assert!(install_user(&mut runner, root.path(), Path::new("/different"), "rig2").is_err());
        assert_eq!(runner.calls.len(), 2);
        uninstall(&mut runner, true, "rig2").unwrap();
        assert_eq!(
            runner.calls[2].1,
            ["--user", "disable", "--now", "ferroskyd@rig2.service"]
        );
        assert!(units.join(UNIT).exists());
    }

    #[test]
    fn linux_system_install_does_not_shadow_the_packaged_unit() {
        let root = tempfile::tempdir().unwrap();
        let vendor = root.path().join("usr/lib/systemd/system");
        fs::create_dir_all(&vendor).unwrap();
        fs::write(vendor.join(UNIT), SYSTEM).unwrap();
        let etc = root.path().join("etc/systemd/system");
        let mut runner = RecordingRunner {
            calls: Vec::new(),
            responses: [response(true, b"")].into(),
        };
        install_system(&mut runner, &etc, &[&vendor], "default").unwrap();
        assert!(!etc.join(UNIT).exists());
        assert_eq!(
            runner.calls[0].1,
            ["enable", "--now", "ferroskyd@default.service"]
        );
    }

    #[test]
    fn packaged_unit_is_hardened_without_blocking_device_access() {
        for directive in [
            "NoNewPrivileges=yes",
            "ProtectSystem=strict",
            "ProtectHome=read-only",
            "PrivateTmp=yes",
            "ExecStartPre=+/bin/chown ferrosky:ferrosky /etc/ferrosky",
            "RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6 AF_NETLINK",
            "ReadWritePaths=/etc/ferrosky /var/lib/ferrosky /var/log/ferrosky /run/ferrosky",
        ] {
            assert!(SYSTEM.lines().any(|line| line == directive), "{directive}");
        }
        assert!(!SYSTEM.contains("PrivateDevices=yes"));
        assert!(!SYSTEM.contains("DevicePolicy=closed"));
    }
}
