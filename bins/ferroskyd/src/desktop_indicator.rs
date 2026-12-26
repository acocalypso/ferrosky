// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Launch the current user's background indicator only for a bundled GUI session.

use std::path::Path;

#[cfg(any(windows, target_os = "macos"))]
pub(super) fn launch(endpoint: &Path) {
    let Some(gui) = std::env::var_os("FERROSKY_DESKTOP_GUI") else {
        return;
    };
    let Some(mut command) = platform_command() else {
        return;
    };
    command
        .env("FERROSKY_INDICATOR_GUI", gui)
        .env("FERROSKY_INDICATOR_ENDPOINT", endpoint)
        .env("FERROSKY_INDICATOR_PID", std::process::id().to_string())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    match command.spawn() {
        Ok(mut child) => {
            // The helper exits when the private endpoint record disappears. Reap it if it
            // exits earlier, without holding up runtime shutdown.
            drop(
                std::thread::Builder::new()
                    .name("desktop-indicator".into())
                    .spawn(move || {
                        let _ = child.wait();
                    }),
            );
        }
        Err(error) => tracing::warn!(%error, "could not start desktop background indicator"),
    }
}

#[cfg(windows)]
fn platform_command() -> Option<std::process::Command> {
    use std::os::windows::process::CommandExt;
    let system = std::path::PathBuf::from(std::env::var_os("SystemRoot")?);
    let mut command =
        std::process::Command::new(system.join("System32/WindowsPowerShell/v1.0/powershell.exe"));
    command.creation_flags(0x0800_0000).args([
        "-NoLogo",
        "-NoProfile",
        "-NonInteractive",
        "-STA",
        "-Command",
        include_str!("desktop_indicator/windows.ps1"),
    ]);
    Some(command)
}

#[cfg(target_os = "macos")]
fn platform_command() -> Option<std::process::Command> {
    let interpreter = Path::new("/usr/bin/osascript");
    if !interpreter.is_file() {
        return None;
    }
    let mut command = std::process::Command::new(interpreter);
    command.args([
        "-l",
        "JavaScript",
        "-e",
        include_str!("desktop_indicator/macos.js"),
    ]);
    Some(command)
}

#[cfg(not(any(windows, target_os = "macos")))]
pub(super) fn launch(_endpoint: &Path) {}
