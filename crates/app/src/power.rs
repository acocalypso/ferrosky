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
    #[error("host power requires Linux with systemd-logind")]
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

#[cfg(any(target_os = "linux", test))]
fn command(action: HostPower) -> [&'static str; 9] {
    [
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
    ]
}

#[cfg(target_os = "linux")]
async fn submit(action: HostPower) -> Result<(), HostPowerError> {
    use std::{io, process::Stdio, time::Duration};
    let mut process = tokio::process::Command::new("/usr/bin/busctl");
    process
        .args(command(action))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    match tokio::time::timeout(Duration::from_secs(4), process.status()).await {
        Ok(Ok(status)) if status.success() => Ok(()),
        Ok(Err(error)) if error.kind() == io::ErrorKind::NotFound => {
            Err(HostPowerError::NotSupported)
        }
        _ => Err(HostPowerError::Refused),
    }
}

#[cfg(not(target_os = "linux"))]
async fn submit(_action: HostPower) -> Result<(), HostPowerError> {
    std::future::ready(Err(HostPowerError::NotSupported)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn disabled_never_submits_and_plans_noninteractive_requests() {
        for (action, name) in [
            (HostPower::Shutdown, "PowerOff"),
            (HostPower::Reboot, "Reboot"),
        ] {
            assert!(matches!(
                request(false, action).await,
                Err(HostPowerError::Disabled)
            ));
            let args = command(action);
            assert_eq!(&args[6..], &[name, "b", "false"]);
            assert_eq!(args[1], "--allow-interactive-authorization=no");
        }
    }
}
