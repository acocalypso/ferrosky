// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use anyhow::Context as _;
use std::{ffi::OsString, fs, path::Path};

use super::{Runner, install_file, run_checked};

const AGENT: &str = include_str!("../../../../packaging/macos/org.ferrosky.daemon.default.plist");
const DAEMON: &str = include_str!("../../../../packaging/macos/org.ferrosky.daemon.system.plist");

pub(super) fn install_agent(
    runner: &mut impl Runner,
    home: &Path,
    daemon: &Path,
    instance: &str,
) -> anyhow::Result<String> {
    let label = format!("org.ferrosky.daemon.{instance}");
    let file = home
        .join("Library")
        .join("LaunchAgents")
        .join(format!("{label}.plist"));
    let uid = user_id(runner, None)?;
    anyhow::ensure!(uid != 0, "install the LaunchAgent as the logged-in user");
    let domain = format!("gui/{uid}");
    install_file(&file, &render(AGENT, &label, instance, daemon)?)?;
    load(runner, &domain, &label, &file)?;
    Ok(format!("Installed and loaded LaunchAgent {label}."))
}

pub(super) fn install_system(
    runner: &mut impl Runner,
    definitions: &Path,
    data: &Path,
    daemon: &Path,
    instance: &str,
) -> anyhow::Result<String> {
    anyhow::ensure!(
        user_id(runner, None)? == 0,
        "install the LaunchDaemon as root"
    );
    anyhow::ensure!(
        user_id(runner, Some("_ferrosky"))? != 0,
        "the _ferrosky account must be a dedicated non-root user"
    );
    let label = format!("org.ferrosky.daemon.{instance}");
    let file = definitions.join(format!("{label}.plist"));
    let text = render(DAEMON, &label, instance, daemon)?;
    fs::create_dir_all(data)?;
    let metadata = fs::symlink_metadata(data)?;
    anyhow::ensure!(
        metadata.is_dir() && !metadata.file_type().is_symlink(),
        "invalid service data directory"
    );
    run_checked(
        runner,
        "/bin/chmod",
        &["700".into(), data.as_os_str().into()],
    )?;
    run_checked(
        runner,
        "/usr/sbin/chown",
        &["_ferrosky".into(), data.as_os_str().into()],
    )?;
    install_file(&file, &text)?;
    load(runner, "system", &label, &file)?;
    Ok(format!("Installed and loaded LaunchDaemon {label}."))
}

pub(super) fn uninstall_agent(
    runner: &mut impl Runner,
    home: &Path,
    daemon: &Path,
    instance: &str,
) -> anyhow::Result<String> {
    let uid = user_id(runner, None)?;
    anyhow::ensure!(uid != 0, "uninstall the LaunchAgent as the logged-in user");
    let label = format!("org.ferrosky.daemon.{instance}");
    let file = home
        .join("Library/LaunchAgents")
        .join(format!("{label}.plist"));
    unload(
        runner,
        &format!("gui/{uid}"),
        &label,
        &file,
        &render(AGENT, &label, instance, daemon)?,
    )?;
    Ok(format!("Stopped and removed LaunchAgent {label}."))
}

pub(super) fn uninstall_system(
    runner: &mut impl Runner,
    definitions: &Path,
    daemon: &Path,
    instance: &str,
) -> anyhow::Result<String> {
    anyhow::ensure!(
        user_id(runner, None)? == 0,
        "uninstall the LaunchDaemon as root"
    );
    let label = format!("org.ferrosky.daemon.{instance}");
    let file = definitions.join(format!("{label}.plist"));
    unload(
        runner,
        "system",
        &label,
        &file,
        &render(DAEMON, &label, instance, daemon)?,
    )?;
    Ok(format!("Stopped and removed LaunchDaemon {label}."))
}

fn user_id(runner: &mut impl Runner, user: Option<&str>) -> anyhow::Result<u32> {
    let mut args = vec![OsString::from("-u")];
    args.extend(user.map(OsString::from));
    let uid = run_checked(runner, "/usr/bin/id", &args)?;
    std::str::from_utf8(&uid)?
        .trim()
        .parse()
        .context("reading the user ID")
}

fn render(template: &str, label: &str, instance: &str, daemon: &Path) -> anyhow::Result<String> {
    let path = daemon.to_str().context("the daemon path must be UTF-8")?;
    anyhow::ensure!(
        !path.chars().any(char::is_control),
        "the daemon path contains control characters"
    );
    Ok(template
        .replace("org.ferrosky.daemon.default", label)
        .replace(
            "<string>default</string>",
            &format!("<string>{instance}</string>"),
        )
        .replace("/usr/local/bin/ferroskyd", &xml_escape(path)))
}

fn load(runner: &mut impl Runner, domain: &str, label: &str, file: &Path) -> anyhow::Result<()> {
    let subject = format!("{domain}/{label}");
    let present = runner.run("/bin/launchctl", &["print".into(), subject.into()])?;
    if !present.success {
        run_checked(
            runner,
            "/bin/launchctl",
            &[
                "bootstrap".into(),
                OsString::from(domain),
                file.as_os_str().into(),
            ],
        )?;
    }
    Ok(())
}

fn unload(
    runner: &mut impl Runner,
    domain: &str,
    label: &str,
    file: &Path,
    expected: &str,
) -> anyhow::Result<()> {
    let installed = match fs::read_to_string(file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    anyhow::ensure!(
        installed == expected,
        "refusing to remove a different launchd definition"
    );
    let subject = OsString::from(format!("{domain}/{label}"));
    let present = runner.run("/bin/launchctl", &["print".into(), subject.clone()])?;
    if present.success {
        run_checked(runner, "/bin/launchctl", &["bootout".into(), subject])?;
    }
    fs::remove_file(file).with_context(|| format!("removing {}", file.display()))
}

fn xml_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::{RecordingRunner, response};

    #[test]
    fn macos_keeps_the_instance_in_the_gui_domain() {
        let root = tempfile::tempdir().unwrap();
        let mut runner = RecordingRunner {
            calls: Vec::new(),
            responses: [
                response(true, b"501\n"),
                response(false, b""),
                response(true, b""),
                response(true, b"501\n"),
                response(true, b""),
                response(true, b"501\n"),
                response(true, b""),
                response(true, b""),
            ]
            .into(),
        };
        for _ in 0..2 {
            install_agent(
                &mut runner,
                root.path(),
                Path::new("/opt/Ferrosky & Co/ferroskyd"),
                "rig2",
            )
            .unwrap();
        }
        let path = root
            .path()
            .join("Library")
            .join("LaunchAgents")
            .join("org.ferrosky.daemon.rig2.plist");
        let plist = std::fs::read_to_string(&path).unwrap();
        assert!(plist.contains("<string>org.ferrosky.daemon.rig2</string>"));
        assert!(plist.contains("<string>/opt/Ferrosky &amp; Co/ferroskyd</string>"));
        assert!(plist.contains("<string>--instance</string>\n    <string>rig2</string>"));
        assert!(!plist.contains("--service"));
        assert_eq!(
            runner.calls[1].1,
            ["print", "gui/501/org.ferrosky.daemon.rig2"]
        );
        assert_eq!(runner.calls[2].1[0], "bootstrap");
        assert_eq!(runner.calls[2].1[1], "gui/501");
        assert_eq!(runner.calls[2].1[2], path.as_os_str());
        assert_eq!(runner.calls.len(), 5);
        uninstall_agent(
            &mut runner,
            root.path(),
            Path::new("/opt/Ferrosky & Co/ferroskyd"),
            "rig2",
        )
        .unwrap();
        assert_eq!(
            runner.calls[7].1,
            ["bootout", "gui/501/org.ferrosky.daemon.rig2"]
        );
        assert!(!path.exists());
    }

    #[test]
    fn macos_headless_uses_the_dedicated_account_and_system_domain() {
        let root = tempfile::tempdir().unwrap();
        let definitions = root.path().join("LaunchDaemons");
        let data = root.path().join("data");
        let daemon = Path::new("/Applications/Ferrosky.app/Contents/MacOS/ferroskyd");
        let mut runner = RecordingRunner {
            calls: Vec::new(),
            responses: [
                response(true, b"0\n"),
                response(true, b"259\n"),
                response(true, b""),
                response(true, b""),
                response(false, b""),
                response(true, b""),
                response(true, b"0\n"),
                response(true, b""),
                response(true, b""),
            ]
            .into(),
        };
        install_system(&mut runner, &definitions, &data, daemon, "rig2").unwrap();
        let file = definitions.join("org.ferrosky.daemon.rig2.plist");
        let installed = fs::read_to_string(&file).unwrap();
        assert!(installed.contains("<key>UserName</key>\n  <string>_ferrosky</string>"));
        assert!(installed.contains("<string>--service</string>"));
        assert_eq!(runner.calls[5].1[..2], ["bootstrap", "system"]);
        uninstall_system(&mut runner, &definitions, daemon, "rig2").unwrap();
        assert_eq!(
            runner.calls[8].1,
            ["bootout", "system/org.ferrosky.daemon.rig2"]
        );
        assert!(!file.exists());
        assert!(data.exists());
    }
}
