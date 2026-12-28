// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.INDI/INDIClient.cs

//! Instance-owned Linux `indiserver` and its driver command channel.

use std::ffi::OsString;
use std::num::NonZeroU16;
use std::path::{Path, PathBuf};

use thiserror::Error;

// POSIX guarantees that writes of at most 512 bytes to a FIFO are atomic.
const MAX_COMMAND_BYTES: usize = 512;

/// Configuration for one locally managed INDI server.
#[derive(Debug, Clone)]
pub struct ServerConfig {
    /// The executable to start. A bare name is looked up in PATH.
    pub program: PathBuf,
    /// An existing Ferrosky instance directory in which to create the private FIFO directory.
    pub instance_dir: PathBuf,
    /// The TCP port reserved for this server.
    pub port: NonZeroU16,
}

impl ServerConfig {
    /// Configures the default `indiserver` executable.
    #[must_use]
    pub fn new(instance_dir: PathBuf, port: NonZeroU16) -> Self {
        Self {
            program: "indiserver".into(),
            instance_dir,
            port,
        }
    }

    /// Command-line arguments. `local_socket` is the private path for INDI 2's local
    /// connection socket (`-u`), used only when the installed `indiserver` supports it.
    fn args(&self, fifo: &Path, local_socket: Option<&Path>) -> Vec<OsString> {
        let mut args: Vec<OsString> = vec![
            "-p".into(),
            self.port.to_string().into(),
            "-m".into(),
            "1000".into(),
            "-f".into(),
            fifo.as_os_str().to_owned(),
        ];
        if let Some(socket) = local_socket {
            args.push("-u".into());
            args.push(socket.as_os_str().to_owned());
        }
        args
    }
}

/// Whether `indiserver --help` offers `-u` for the local connection socket.
///
/// INDI 2 servers also bind a local socket, by default `/tmp/indiserver`. A second server on
/// the same host (for example one owned by Ekos or PI.N.S.) then fails with "Local server:
/// bind: Address already in use" unless it gets its own path. Servers before INDI 2 have
/// neither the socket nor the option, and reject unknown options.
#[cfg(any(target_os = "linux", test))]
fn supports_local_socket(help: &str) -> bool {
    help.lines()
        .any(|line| line.trim_start().starts_with("-u "))
}

/// An operation sent to the owned server's driver FIFO.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DriverAction {
    /// Load the named executable.
    Start,
    /// Unload the named executable.
    Stop,
}

/// The driver executable cannot be represented as one FIFO command.
#[derive(Debug, Error, Eq, PartialEq)]
pub enum DriverCommandError {
    /// The name must contain only ASCII letters, digits, slashes, dots, dashes, or underscores.
    #[error("invalid INDI driver executable token")]
    InvalidDriver,
    /// The command would exceed the atomic FIFO write limit.
    #[error("INDI driver command exceeds {MAX_COMMAND_BYTES} bytes")]
    TooLong,
}

impl DriverAction {
    pub(crate) fn command(self, driver: &str) -> Result<String, DriverCommandError> {
        if driver.is_empty()
            || !driver.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.' | b'/')
            })
        {
            return Err(DriverCommandError::InvalidDriver);
        }

        let operation = match self {
            Self::Start => "start",
            Self::Stop => "stop",
        };
        if driver.len() > MAX_COMMAND_BYTES - operation.len() - 2 {
            return Err(DriverCommandError::TooLong);
        }
        Ok(format!("{operation} {driver}\n"))
    }
}

#[cfg(target_os = "linux")]
pub use linux::{ManagedServer, ManagedServerError};

#[cfg(target_os = "linux")]
mod linux {
    use std::collections::BTreeSet;
    use std::fs::Permissions;
    use std::io;
    use std::os::fd::OwnedFd;
    use std::os::unix::fs::PermissionsExt;
    use std::process::{ExitStatus, Stdio};
    use std::time::Duration;

    use rustix::fs::{CWD, Mode, OFlags, mkfifoat, openat};
    use rustix::io::Errno;
    use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, kill_process_group, waitid};
    use tempfile::{Builder, TempDir};
    use tokio::io::{AsyncBufReadExt as _, AsyncRead, AsyncWrite, BufReader};
    use tokio::net::unix::pipe::Sender;
    use tokio::process::{Child, Command};
    use tokio::runtime::Handle;
    use tokio::signal::unix::{SignalKind, signal};
    use tokio::time::{Instant, sleep, timeout};

    use super::{DriverAction, DriverCommandError, Path, PathBuf, ServerConfig};
    use crate::discovery::device_for_driver;
    use crate::session::{ControlSession, DriverDiscoveryError};

    const RETRY_DELAY: Duration = Duration::from_millis(25);

    /// Failure to start, communicate with, or stop the owned INDI server.
    #[derive(Debug, thiserror::Error)]
    pub enum ManagedServerError {
        /// The driver command is invalid.
        #[error(transparent)]
        InvalidCommand(#[from] DriverCommandError),
        /// The server exited before the command could be sent.
        #[error("managed INDI server exited with {0}")]
        Exited(ExitStatus),
        /// The FIFO was unavailable or unwritable within the allotted time.
        #[error("timed out writing to the managed INDI server FIFO")]
        Timeout,
        /// The control connection did not discover the requested driver.
        #[error(transparent)]
        Discovery(#[from] DriverDiscoveryError),
        /// A filesystem, subprocess, or FIFO operation failed.
        #[error("managed INDI server I/O failed: {0}")]
        Io(#[from] io::Error),
    }

    /// Lines of the server and its drivers logged per minute. A noisy driver must not fill the disk.
    const MAX_LINES_PER_MINUTE: u32 = 120;

    /// Copy what the server and its drivers say into the log until they end. Reading goes on when
    /// lines are left out, because a full pipe would stop the drivers.
    async fn log_messages(messages: impl AsyncRead + Unpin) {
        let mut lines = BufReader::new(messages).split(b'\n');
        let (mut minute, mut count) = (Instant::now(), 0_u32);
        while let Ok(Some(line)) = lines.next_segment().await {
            if minute.elapsed() >= Duration::from_mins(1) {
                if count > MAX_LINES_PER_MINUTE {
                    tracing::info!(target: "ferrosky_indi::server", "{} lines left out", count - MAX_LINES_PER_MINUTE);
                }
                (minute, count) = (Instant::now(), 0);
            }
            count = count.saturating_add(1);
            let text = String::from_utf8_lossy(&line);
            let text = text.trim();
            if count <= MAX_LINES_PER_MINUTE && !text.is_empty() {
                let text: String = text.chars().take(500).collect();
                tracing::info!(target: "ferrosky_indi::server", "{text}");
            }
        }
    }

    /// Owns an `indiserver` child and a private FIFO directory.
    ///
    /// Use [`Self::shutdown`] to terminate the process group and reap the child explicitly.
    /// Dropping the handle also requests termination. Each start creates a new FIFO even when
    /// the port is reused.
    pub struct ManagedServer {
        child: Child,
        fifo: PathBuf,
        directory: Option<TempDir>,
        requested_drivers: BTreeSet<String>,
    }

    impl ManagedServer {
        /// Creates the private FIFO and spawns the server in its own process group.
        ///
        /// Successful spawn does not imply that the control socket is ready.
        pub async fn start(config: &ServerConfig) -> Result<Self, ManagedServerError> {
            let config = config.clone();
            Ok(tokio::task::spawn_blocking(move || {
                let (directory, fifo) = prepare_fifo(&config.instance_dir)?;
                let help = std::process::Command::new(&config.program)
                    .arg("--help")
                    .stdin(Stdio::null())
                    .output()
                    .map_or_else(
                        |_| String::new(),
                        |out| {
                            let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
                            text.push_str(&String::from_utf8_lossy(&out.stderr));
                            text
                        },
                    );
                let socket = directory.path().join("indiserver.sock");
                let local_socket = super::supports_local_socket(&help).then_some(socket.as_path());
                let mut child = Command::new(&config.program)
                    .args(config.args(&fifo, local_socket))
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::piped())
                    .process_group(0)
                    .kill_on_drop(true)
                    .spawn()?;
                if let Some(messages) = child.stderr.take() {
                    tokio::spawn(log_messages(messages));
                }
                Ok::<_, io::Error>(Self {
                    child,
                    fifo,
                    directory: Some(directory),
                    requested_drivers: BTreeSet::new(),
                })
            })
            .await
            .map_err(io::Error::other)??)
        }

        /// Reports whether the owned child has exited.
        ///
        /// If the server exited, terminate any drivers remaining in its process group before
        /// reaping it.
        pub fn try_wait(&mut self) -> Result<Option<ExitStatus>, ManagedServerError> {
            let Some(group) = self.child_group() else {
                return Ok(self.child.try_wait()?);
            };
            loop {
                match waitid(
                    WaitId::Pid(group),
                    WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT,
                ) {
                    Ok(Some(_)) => {
                        terminate_group(group)?;
                        return Ok(self.child.try_wait()?);
                    }
                    Ok(None) => return Ok(None),
                    Err(Errno::INTR) => {}
                    Err(error) => return Err(io::Error::from(error).into()),
                }
            }
        }

        /// Waits for the owned process to exit.
        pub async fn wait(&mut self) -> Result<ExitStatus, ManagedServerError> {
            let mut exited = signal(SignalKind::child())?;
            loop {
                if let Some(status) = self.try_wait()? {
                    return Ok(status);
                }
                if exited.recv().await.is_none() {
                    return Err(io::Error::other("SIGCHLD listener closed").into());
                }
            }
        }

        /// Stops and reaps the owned server.
        pub async fn shutdown(mut self) -> Result<ExitStatus, ManagedServerError> {
            if let Some(group) = self.child_group() {
                terminate_group(group)?;
            }
            let status = self.child.wait().await?;
            if let Some(directory) = self.directory.take() {
                tokio::task::spawn_blocking(move || directory.close())
                    .await
                    .map_err(io::Error::other)??;
            }
            Ok(status)
        }

        // An unreaped child keeps its PID reserved, so this process group cannot belong to
        // another server. Tokio returns no ID after reaping.
        fn child_group(&self) -> Option<Pid> {
            let raw = i32::try_from(self.child.id()?).ok()?;
            Pid::from_raw(raw)
        }

        /// Queues one complete driver command without blocking on FIFO readers.
        ///
        /// The call is safe to cancel while waiting for a reader or a writable FIFO. Driver
        /// readiness is confirmed separately by INDI control messages.
        pub async fn send(
            &mut self,
            action: DriverAction,
            driver: &str,
            limit: Duration,
        ) -> Result<(), ManagedServerError> {
            let command = action.command(driver)?;
            let started = Instant::now();
            timeout(limit, self.send_until(command.as_bytes(), started, limit))
                .await
                .map_err(|_| ManagedServerError::Timeout)??;
            match action {
                DriverAction::Start => {
                    self.requested_drivers.insert(driver.to_owned());
                }
                DriverAction::Stop => {
                    self.requested_drivers.remove(driver);
                }
            }
            Ok(())
        }

        /// Requests a driver once and waits for a device advertising its executable.
        ///
        /// A retry after discovery timeout waits for the original request. Send an explicit
        /// stop command to unload a driver before requesting it again.
        pub async fn load_driver<S: AsyncRead + AsyncWrite + Unpin>(
            &mut self,
            control: &mut ControlSession<S>,
            driver: &str,
            limit: Duration,
        ) -> Result<String, ManagedServerError> {
            DriverAction::Start.command(driver)?;
            if let Some(status) = self.try_wait()? {
                return Err(ManagedServerError::Exited(status));
            }
            if let Some(device) = device_for_driver(control.properties(), driver) {
                return Ok(device.to_owned());
            }
            let started = Instant::now();
            if !self.requested_drivers.contains(driver) {
                self.send(DriverAction::Start, driver, limit).await?;
            }
            tokio::select! {
                biased;
                status = self.wait() => Err(ManagedServerError::Exited(status?)),
                device = control.wait_for_driver(driver, limit.saturating_sub(started.elapsed())) => Ok(device?),
            }
        }

        async fn send_until(
            &mut self,
            command: &[u8],
            started: Instant,
            limit: Duration,
        ) -> Result<(), ManagedServerError> {
            let sender = loop {
                if let Some(status) = self.try_wait()? {
                    return Err(ManagedServerError::Exited(status));
                }
                let path = self.fifo.clone();
                // A queued open only obtains an FD. It cannot send a stale command after cancellation.
                match tokio::task::spawn_blocking(move || open_fifo(&path))
                    .await
                    .map_err(io::Error::other)?
                {
                    Ok(fd) => break Sender::from_owned_fd(fd)?,
                    Err(Errno::NXIO) => sleep(RETRY_DELAY).await,
                    Err(error) => return Err(io::Error::from(error).into()),
                }
            };
            loop {
                sender.writable().await?;
                if started.elapsed() >= limit {
                    return Err(ManagedServerError::Timeout);
                }
                match sender.try_write(command) {
                    Ok(written) if written == command.len() => return Ok(()),
                    Ok(_) => {
                        return Err(io::Error::new(
                            io::ErrorKind::WriteZero,
                            "short INDI FIFO write",
                        )
                        .into());
                    }
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                    Err(error) => return Err(error.into()),
                }
            }
        }
    }

    impl Drop for ManagedServer {
        fn drop(&mut self) {
            if let Some(group) = self.child_group() {
                let _ = terminate_group(group);
            }
            if let Some(directory) = self.directory.take()
                && let Ok(runtime) = Handle::try_current()
            {
                runtime.spawn_blocking(move || drop(directory));
            }
        }
    }

    fn terminate_group(group: Pid) -> io::Result<()> {
        match kill_process_group(group, Signal::KILL) {
            Ok(()) | Err(Errno::SRCH) => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    fn prepare_fifo(instance_dir: &Path) -> io::Result<(TempDir, PathBuf)> {
        let directory = Builder::new()
            .prefix("indi-")
            .permissions(Permissions::from_mode(0o700))
            .tempdir_in(instance_dir)?;
        let fifo = directory.path().join("drivers.fifo");
        mkfifoat(CWD, &fifo, Mode::RUSR | Mode::WUSR)?;
        Ok((directory, fifo))
    }

    fn open_fifo(path: &Path) -> rustix::io::Result<OwnedFd> {
        openat(
            CWD,
            path,
            OFlags::WRONLY | OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn process_plan_keeps_fifo_path_as_one_argument() {
        let config = ServerConfig::new("instance data".into(), NonZeroU16::new(7625).unwrap());
        let fifo = Path::new("instance data/indi-a/drivers.fifo");

        assert_eq!(config.program, Path::new("indiserver"));
        assert_eq!(
            config.args(fifo, None),
            [
                "-p",
                "7625",
                "-m",
                "1000",
                "-f",
                "instance data/indi-a/drivers.fifo"
            ]
            .map(OsString::from)
        );
        let socket = Path::new("instance data/indi-a/indiserver.sock");
        assert_eq!(
            config.args(fifo, Some(socket))[6..],
            ["-u", "instance data/indi-a/indiserver.sock"].map(OsString::from)
        );
    }

    #[test]
    fn local_socket_option_is_detected_from_the_help_text() {
        let indi2 = "Options:
 -l d     : log driver messages
 -u path  : Path for the local connection socket (abstract), default /tmp/indiserver
 -p p     : alternate IP port";
        let indi1 = "Options:
 -l d     : log driver messages
 -p p     : alternate IP port
 -f path  : Path to fifo";
        assert!(supports_local_socket(indi2));
        assert!(!supports_local_socket(indi1));
        assert!(!supports_local_socket(""));
    }

    #[test]
    fn driver_command_is_one_bounded_line() {
        assert_eq!(
            DriverAction::Start.command("indi_simulator_ccd").unwrap(),
            "start indi_simulator_ccd\n"
        );
        assert_eq!(
            DriverAction::Stop
                .command("/usr/bin/indi_simulator_ccd")
                .unwrap(),
            "stop /usr/bin/indi_simulator_ccd\n"
        );
        for invalid in [
            "",
            "a b",
            "a\nstop b",
            "a\r",
            "a\0",
            "\"driver\"",
            "a;other",
        ] {
            assert_eq!(
                DriverAction::Start.command(invalid),
                Err(DriverCommandError::InvalidDriver)
            );
        }
        let maximum = "a".repeat(MAX_COMMAND_BYTES - "start \n".len());
        assert_eq!(
            DriverAction::Start.command(&maximum).unwrap().len(),
            MAX_COMMAND_BYTES
        );
        assert_eq!(
            DriverAction::Start.command(&(maximum + "a")),
            Err(DriverCommandError::TooLong)
        );
    }
}
