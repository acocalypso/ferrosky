// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The commands that replace the packages on Linux. Everything here runs as root.

use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use semver::Version;

use super::helper::Host;

/// The settings as they were before the update. Belongs to the user of the daemon.
const SAVED: &str = "/var/lib/ferrosky/before-update.tar.gz";
/// How long the new version has to keep running.
const SETTLE: Duration = Duration::from_secs(10);

/// Large or temporary directories that an update never changes.
const NOT_SAVED: [&str; 13] = [
    "etc/ferrosky/setup.toml",
    "var/lib/ferrosky/before-update.tar.gz",
    "var/lib/ferrosky/images",
    "var/lib/ferrosky/surveys",
    "var/lib/ferrosky/*/logs",
    "var/lib/ferrosky/*/run",
    "var/lib/ferrosky/*/catalog",
    "var/lib/ferrosky/*/solvers",
    "var/lib/ferrosky/*/platesolve",
    "var/lib/ferrosky/*/plugins",
    "var/lib/ferrosky/*/autofocus",
    "var/lib/ferrosky/*/flat-training",
    "var/lib/ferrosky/*/reports",
];

/// A computer with systemd and packages of a distribution.
pub struct Linux {
    /// The packages are for pacman, else for apt.
    pub pacman: bool,
}

type Done<T = ()> = std::result::Result<T, String>;

fn run(command: &mut Command) -> Done<String> {
    let name = command.get_program().to_string_lossy().into_owned();
    let output = command
        .stdin(std::process::Stdio::null())
        .env("LC_ALL", "C")
        .output()
        .map_err(|error| format!("{name}: {error}"))?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
    }
    let text = String::from_utf8_lossy(&output.stderr);
    // The last lines carry the reason.
    let lines: Vec<&str> = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    let last = lines[lines.len().saturating_sub(4)..].join(" ");
    tracing::error!(%name, status = %output.status, output = %text, "command failed");
    Err(format!("{name}: {last}"))
}

/// Works on the files of the daemon with the rights of the daemon. As root, a link in its
/// directories could lead a write anywhere.
fn as_daemon(program: &str) -> Command {
    let mut command = Command::new("runuser");
    command
        .args(["-u", "ferrosky", "--", program])
        .current_dir("/");
    command
}

fn tar(args: &[&str]) -> Command {
    let mut command = as_daemon("tar");
    command.args(["-C", "/"]).args(args);
    command
}

fn systemctl(verb: &str, units: &[String]) -> Done {
    if units.is_empty() {
        return Ok(());
    }
    run(Command::new("systemctl").arg(verb).args(units)).map(drop)
}

impl Host for Linux {
    fn running(&mut self) -> Done<Vec<String>> {
        let list = run(Command::new("systemctl").args([
            "list-units",
            "--state=active",
            "--plain",
            "--no-legend",
            "--no-pager",
            "ferroskyd@*.service",
        ]))?;
        Ok(list
            .lines()
            .filter_map(|line| line.split_whitespace().next())
            .map(str::to_owned)
            .collect())
    }

    fn stop(&mut self, units: &[String]) -> Done {
        systemctl("stop", units)
    }

    fn start(&mut self, units: &[String]) -> Done {
        run(Command::new("systemctl").arg("daemon-reload"))?;
        systemctl("restart", units)
    }

    fn save(&mut self) -> Done {
        let data = ["etc/ferrosky", "var/lib/ferrosky"];
        if !data.iter().all(|dir| PathBuf::from("/").join(dir).is_dir()) {
            return Ok(());
        }
        // A new file changes the directory that `tar` reads at that moment, and then `tar` gives up.
        run(as_daemon("touch").arg(SAVED))?;
        let mut command = tar(&["--ignore-failed-read", "-czf", SAVED]);
        for path in NOT_SAVED {
            command.arg(format!("--exclude={path}"));
        }
        run(command.args(data)).map(drop)
    }

    fn restore(&mut self) -> Done {
        if !PathBuf::from(SAVED).is_file() {
            return Ok(());
        }
        run(&mut tar(&["-xzf", SAVED])).map(drop)
    }

    fn install(&mut self, files: &[PathBuf]) -> Done {
        let mut command = if self.pacman {
            let mut command = Command::new("pacman");
            command.args(["-U", "--noconfirm"]);
            command
        } else {
            let mut command = Command::new("apt-get");
            command
                .args(["install", "-y", "--allow-downgrades"])
                .args(["-o", "Dpkg::Options::=--force-confold"])
                .args(["-o", "DPkg::Lock::Timeout=300"])
                .env("DEBIAN_FRONTEND", "noninteractive")
                // Only say which other services should restart; the equipment is connected.
                .env("NEEDRESTART_MODE", "l");
            command
        };
        run(command.args(files)).map(drop)
    }

    fn verify(&mut self, units: &[String], version: &Version) -> Done {
        let text = run(Command::new("/usr/bin/ferroskyd").arg("--version"))?;
        if text.split_whitespace().last() != Some(&version.to_string()) {
            return Err(format!("the installed program says {}", text.trim()));
        }
        if units.is_empty() {
            return Ok(());
        }
        std::thread::sleep(SETTLE);
        for unit in units {
            let state = run(Command::new("systemctl")
                .args(["show", "--property=ActiveState,NRestarts"])
                .arg(unit))?;
            let good = ["ActiveState=active", "NRestarts=0"];
            if !good.iter().all(|line| state.lines().any(|l| l == *line)) {
                return Err(format!(
                    "{unit} does not keep running ({})",
                    state.trim().replace('\n', ", ")
                ));
            }
        }
        Ok(())
    }
}
