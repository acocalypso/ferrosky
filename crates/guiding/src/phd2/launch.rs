// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016-2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyGuider/PHD2/PHD2Guider.cs

//! PHD2 process launch and shutdown (PINS `StartPHD2Process`, `WaitForPhd2SocketAsync`).
//!
//! Unlike PINS, "already running" is detected by probing the instance's event-server port
//! instead of scanning process names and window titles, which works on every platform and
//! for every instance number. A launched process is killed (and reaped by tokio) if it is
//! dropped without [`Phd2Process::shutdown`], so no zombie or orphan is left behind.

use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use tokio::net::TcpStream;
use tokio::process::{Child, Command};

use super::client::{Phd2Client, Phd2Error};

/// Event-server port of instance 1.
pub const DEFAULT_BASE_PORT: u16 = 4400;

/// Port of `instance` (1-based): `base + instance − 1`, saturating.
#[must_use]
pub fn instance_port(base: u16, instance: u32) -> u16 {
    let offset = u16::try_from(instance.saturating_sub(1)).unwrap_or(u16::MAX);
    base.saturating_add(offset)
}

/// Platform default PHD2 executable.
#[must_use]
pub fn default_exe_path() -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(r"C:\Program Files (x86)\PHDGuiding2\phd2.exe")
    } else if cfg!(target_os = "macos") {
        PathBuf::from("/Applications/PHD2.app/Contents/MacOS/PHD2")
    } else {
        PathBuf::from("phd2")
    }
}

/// True for `localhost` and loopback addresses (PINS only launches PHD2 for those).
#[must_use]
pub fn is_loopback_host(host: &str) -> bool {
    let h = host.trim().trim_start_matches('[').trim_end_matches(']');
    h.eq_ignore_ascii_case("localhost") || h.parse::<IpAddr>().is_ok_and(|a| a.is_loopback())
}

/// Resolve `host:port`, IPv4 first. PHD2 listens on IPv4 only, and on Windows a refused
/// connect to `::1` takes about two seconds, so `localhost` must try `127.0.0.1` first.
pub async fn resolve(host: &str, port: u16) -> std::io::Result<Vec<SocketAddr>> {
    let mut addrs: Vec<SocketAddr> = tokio::net::lookup_host((host, port)).await?.collect();
    addrs.sort_by_key(SocketAddr::is_ipv6);
    addrs.dedup();
    Ok(addrs)
}

/// Connect to the first reachable address of `host:port` (IPv4 first), each attempt bounded
/// by `timeout`.
pub async fn connect_tcp(host: &str, port: u16, timeout: Duration) -> std::io::Result<TcpStream> {
    let addrs = match tokio::time::timeout(timeout, resolve(host, port)).await {
        Ok(r) => r?,
        Err(_) => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                format!("resolving {host} timed out"),
            ));
        }
    };
    let mut last = std::io::Error::new(
        std::io::ErrorKind::NotFound,
        format!("{host} did not resolve"),
    );
    for a in addrs {
        match tokio::time::timeout(timeout, TcpStream::connect(a)).await {
            Ok(Ok(s)) => return Ok(s),
            Ok(Err(e)) => last = e,
            Err(_) => {
                last = std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    format!("connect to {a} timed out"),
                );
            }
        }
    }
    Err(last)
}

/// One TCP connect attempt.
pub async fn probe_port(host: &str, port: u16, timeout: Duration) -> bool {
    connect_tcp(host, port, timeout).await.is_ok()
}

/// Poll the port until it accepts connections or `timeout` passes.
pub async fn wait_for_port(host: &str, port: u16, timeout: Duration, poll: Duration) -> bool {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if probe_port(host, port, poll.max(Duration::from_millis(200))).await {
            return true;
        }
        tokio::time::sleep(poll).await;
    }
    false
}

/// A PHD2 process started by Ferrosky.
#[derive(Debug)]
pub struct Phd2Process {
    child: Child,
    instance: u32,
}

impl Phd2Process {
    /// Start `exe -i <instance>`.
    pub fn spawn(exe: &Path, instance: u32) -> Result<Self, Phd2Error> {
        if exe.components().count() > 1 && !exe.is_file() {
            return Err(Phd2Error::Launch(format!(
                "PHD2 executable not found: {}",
                exe.display()
            )));
        }
        let child = Command::new(exe)
            .arg("-i")
            .arg(instance.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| Phd2Error::Launch(format!("{}: {e}", exe.display())))?;
        tracing::info!(exe = %exe.display(), instance, pid = child.id(), "started PHD2");
        Ok(Self { child, instance })
    }

    /// Instance number.
    #[must_use]
    pub fn instance(&self) -> u32 {
        self.instance
    }

    /// OS process id (while running).
    #[must_use]
    pub fn id(&self) -> Option<u32> {
        self.child.id()
    }

    /// The process has exited.
    pub fn has_exited(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(Some(_)))
    }

    /// Close PHD2: `shutdown` over `client` when connected, wait up to `grace` for the exit,
    /// then kill. The child is always reaped.
    pub async fn shutdown(
        mut self,
        client: Option<&Phd2Client>,
        grace: Duration,
    ) -> Result<(), Phd2Error> {
        if let Some(c) = client.filter(|c| c.is_connected())
            && let Err(e) = c.shutdown().await
        {
            tracing::warn!(error = %e, "PHD2 shutdown request failed");
        }
        if let Ok(Ok(status)) = tokio::time::timeout(grace, self.child.wait()).await {
            tracing::info!(%status, "PHD2 exited");
            return Ok(());
        }
        tracing::warn!("PHD2 did not exit after shutdown; killing it");
        self.child
            .kill()
            .await
            .map_err(|e| Phd2Error::Launch(format!("kill PHD2: {e}")))
    }

    /// Kill and reap.
    pub async fn kill(mut self) {
        let _ = self.child.kill().await;
    }
}

/// Start PHD2 and wait until its event server accepts connections (PINS waits 2 s, then up
/// to 10 s for the socket). Fails, killing the process, when it exits or never listens.
pub async fn launch(
    exe: &Path,
    instance: u32,
    host: &str,
    port: u16,
    timeout: Duration,
) -> Result<Phd2Process, Phd2Error> {
    let mut p = Phd2Process::spawn(exe, instance)?;
    let start = Instant::now();
    let poll = Duration::from_millis(500);
    while start.elapsed() < timeout {
        if p.has_exited() {
            return Err(Phd2Error::Launch(format!(
                "PHD2 exited during start-up (instance {instance})"
            )));
        }
        if probe_port(host, port, poll).await {
            return Ok(p);
        }
        tokio::time::sleep(poll).await;
    }
    p.kill().await;
    Err(Phd2Error::Launch(format!(
        "PHD2 did not open port {port} within {} s",
        timeout.as_secs()
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ports_and_hosts() {
        assert_eq!(instance_port(4400, 1), 4400);
        assert_eq!(instance_port(4400, 3), 4402);
        assert_eq!(instance_port(4400, 0), 4400);
        assert!(is_loopback_host("localhost"));
        assert!(is_loopback_host("127.0.0.1"));
        assert!(is_loopback_host("[::1]"));
        assert!(!is_loopback_host("192.168.1.2"));
    }

    #[tokio::test]
    async fn missing_exe_fails() {
        let r = Phd2Process::spawn(Path::new("/definitely/not/here/phd2"), 2);
        assert!(matches!(r, Err(Phd2Error::Launch(_))));
    }
}
