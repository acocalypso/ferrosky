// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Optional host power requests through the operating system's authorization policy.

use thiserror::Error;

/// The only host power operations exposed by the daemon.
#[derive(Debug, Clone, Copy)]
pub enum HostPower {
    /// Shut down the operating system.
    Shutdown,
    /// Reboot the operating system.
    Reboot,
}

/// Why a host power operation could not be submitted.
#[derive(Debug, Error)]
pub enum HostPowerError {
    /// Host power is disabled in the daemon configuration.
    #[error("host power is disabled")]
    Disabled,
    /// No supported operating system mechanism exists.
    #[error("this system has no supported way to shut down")]
    NotSupported,
    /// The operating system refused the operation or could not be reached.
    #[error("the operating system did not accept the host power request")]
    Refused,
}

/// Submits an explicitly enabled host power request without interactive authorization.
pub async fn request(enabled: bool, action: HostPower) -> Result<(), HostPowerError> {
    if !enabled {
        return Err(HostPowerError::Disabled);
    }
    submit(action).await
}

/// Whether this build knows how to shut down the operating system it runs on.
pub const SUPPORTED: bool = cfg!(any(
    target_os = "linux",
    target_os = "windows",
    target_os = "macos"
));

/// A program that asks an operating system, with its arguments.
#[cfg_attr(
    not(test),
    allow(dead_code, reason = "each system uses one constructor")
)]
#[derive(Debug, PartialEq, Eq)]
struct Request {
    program: std::path::PathBuf,
    arguments: Vec<&'static str>,
    /// How long the answer may take.
    patience: std::time::Duration,
}

#[cfg_attr(
    not(test),
    allow(dead_code, reason = "each system uses one constructor")
)]
impl Request {
    /// systemd-logind. Polkit decides, without asking anyone.
    fn linux(action: HostPower) -> Self {
        Self {
            program: "/usr/bin/busctl".into(),
            arguments: vec![
                "--system",
                "--allow-interactive-authorization=no",
                "call",
                "org.freedesktop.login1",
                "/org/freedesktop/login1",
                "org.freedesktop.login1.Manager",
                match action {
                    HostPower::Shutdown => "PowerOff",
                    HostPower::Reboot => "Reboot",
                },
                "b",
                "false",
            ],
            patience: std::time::Duration::from_secs(4),
        }
    }

    /// The five seconds let the answer reach the client. A delay also closes programs that would
    /// stop the shutdown with a question nobody sees.
    fn windows(system_root: &std::path::Path, action: HostPower) -> Self {
        Self {
            program: system_root.join("System32").join("shutdown.exe"),
            arguments: vec![
                match action {
                    HostPower::Shutdown => "/s",
                    HostPower::Reboot => "/r",
                },
                "/t",
                "5",
            ],
            patience: std::time::Duration::from_secs(10),
        }
    }

    /// The session of the user. macOS asks that user once whether Ferrosky may do it.
    fn macos(action: HostPower) -> Self {
        Self {
            program: "/usr/bin/osascript".into(),
            arguments: vec![
                "-e",
                match action {
                    HostPower::Shutdown => "tell application \"System Events\" to shut down",
                    HostPower::Reboot => "tell application \"System Events\" to restart",
                },
            ],
            patience: std::time::Duration::from_secs(60),
        }
    }
}

fn plan(action: HostPower) -> Option<Request> {
    if cfg!(test) {
        None // a test must never turn off the computer it runs on
    } else if cfg!(target_os = "linux") {
        Some(Request::linux(action))
    } else if cfg!(target_os = "windows") {
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        Some(Request::windows(std::path::Path::new(&root), action))
    } else if cfg!(target_os = "macos") {
        Some(Request::macos(action))
    } else {
        None
    }
}

async fn submit(action: HostPower) -> Result<(), HostPowerError> {
    use std::process::Stdio;
    let Some(request) = plan(action) else {
        return Err(HostPowerError::NotSupported);
    };
    let mut process = tokio::process::Command::new(&request.program);
    process
        .args(&request.arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    process.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    match tokio::time::timeout(request.patience, process.output()).await {
        Ok(Ok(output)) if output.status.success() => {
            tracing::info!(?action, "the computer shuts down on request");
            Ok(())
        }
        Ok(Ok(output)) => {
            tracing::warn!(
                ?action,
                status = %output.status,
                "the operating system refused: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            );
            Err(HostPowerError::Refused)
        }
        Ok(Err(error)) if error.kind() == std::io::ErrorKind::NotFound => {
            Err(HostPowerError::NotSupported)
        }
        Ok(Err(error)) => {
            tracing::warn!(?action, %error, "could not ask the operating system");
            Err(HostPowerError::Refused)
        }
        Err(_) => {
            tracing::warn!(?action, "the operating system did not answer");
            Err(HostPowerError::Refused)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn disabled_never_submits() {
        for action in [HostPower::Shutdown, HostPower::Reboot] {
            assert!(matches!(
                request(false, action).await,
                Err(HostPowerError::Disabled)
            ));
            // Even an enabled test leaves the computer alone.
            assert!(plan(action).is_none());
        }
    }

    #[test]
    fn asks_each_system_in_its_way() {
        let linux = Request::linux(HostPower::Reboot);
        assert_eq!(linux.arguments[1], "--allow-interactive-authorization=no");
        assert_eq!(linux.arguments[6..], ["Reboot", "b", "false"]);
        let off = Request::linux(HostPower::Shutdown);
        assert_eq!(off.arguments[6], "PowerOff");

        let root = std::path::Path::new("root");
        let windows = Request::windows(root, HostPower::Shutdown);
        assert!(windows.program.ends_with("System32/shutdown.exe"));
        assert_eq!(windows.arguments, ["/s", "/t", "5"]);
        let again = Request::windows(root, HostPower::Reboot);
        assert_eq!(again.arguments[0], "/r");

        assert!(Request::macos(HostPower::Shutdown).arguments[1].ends_with("to shut down"));
        assert!(Request::macos(HostPower::Reboot).arguments[1].ends_with("to restart"));
    }
}
