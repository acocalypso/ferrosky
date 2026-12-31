// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Device error type shared by all backends.

use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::error::Error;

/// Broad error category.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ErrorKind {
    /// Device not connected.
    NotConnected,
    /// Device busy.
    Busy,
    /// Bad argument.
    InvalidArgument,
    /// Operation unsupported.
    NotSupported,
    /// Entity not found.
    NotFound,
    /// Timed out.
    Timeout,
    /// Cancelled by the caller.
    Cancelled,
    /// Conflicts with current state.
    Conflict,
    /// Hardware is exclusively claimed by another connection.
    DeviceClaimed,
    /// Device went away.
    Disconnected,
    /// Driver failure.
    Driver,
    /// I/O failure.
    Io,
    /// Internal bug.
    Internal,
    /// A follower attempted to move a mount it only mirrors (read-only peer device).
    PeerReadOnly,
}

/// A stable, translatable reason for an error.
///
/// `id` is a kebab-case identifier (`mount-parked`) that clients map to localized text; `args`
/// are the named values that text may use. The English [`DeviceError::message`] stays the
/// fallback detail.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorReason {
    /// Stable kebab-case id.
    pub id: Cow<'static, str>,
    /// Named string arguments of the localized text.
    pub args: BTreeMap<String, String>,
}

/// Error from a device operation.
#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct DeviceError {
    /// Category.
    pub kind: ErrorKind,
    /// Human readable message.
    pub message: String,
    /// Optional stable reason id with arguments, for localized client text.
    pub reason: Option<ErrorReason>,
    /// Underlying cause.
    #[source]
    pub source: Option<Box<dyn Error + Send + Sync>>,
}

impl DeviceError {
    /// New error without a source.
    pub fn new(kind: ErrorKind, msg: impl Into<String>) -> Self {
        Self {
            kind,
            message: msg.into(),
            reason: None,
            source: None,
        }
    }
    /// Attach a stable reason id (kebab-case) that clients can localize.
    #[must_use]
    pub fn with_reason(mut self, id: impl Into<Cow<'static, str>>) -> Self {
        self.reason = Some(ErrorReason {
            id: id.into(),
            args: BTreeMap::new(),
        });
        self
    }
    /// Add a named argument to the reason; ignored until [`DeviceError::with_reason`] was called.
    #[must_use]
    pub fn with_arg(mut self, name: &str, value: impl AsRef<str>) -> Self {
        if let Some(reason) = self.reason.as_mut() {
            reason
                .args
                .insert(name.to_owned(), value.as_ref().to_owned());
        }
        self
    }
    /// Attach a source error.
    #[must_use]
    pub fn with_source(mut self, source: impl Error + Send + Sync + 'static) -> Self {
        self.source = Some(Box::new(source));
        self
    }
    /// Device is not connected.
    #[must_use]
    pub fn not_connected() -> Self {
        Self::new(ErrorKind::NotConnected, "device not connected")
            .with_reason("device-not-connected")
    }
    /// Operation is not supported.
    #[must_use]
    pub fn not_supported(what: &str) -> Self {
        Self::new(ErrorKind::NotSupported, format!("{what} is not supported"))
    }
    /// Operation cancelled.
    #[must_use]
    pub fn cancelled() -> Self {
        Self::new(ErrorKind::Cancelled, "operation cancelled").with_reason("operation-cancelled")
    }
    /// Device busy.
    #[must_use]
    pub fn busy(msg: &str) -> Self {
        Self::new(ErrorKind::Busy, msg)
    }
    /// Invalid argument.
    pub fn invalid(msg: impl Into<String>) -> Self {
        Self::new(ErrorKind::InvalidArgument, msg)
    }
    /// The serial port `path` could not be opened. `missing`: the system reports no such device,
    /// which it also does for a port that another program holds (Linux, macOS and Windows).
    #[must_use]
    pub fn serial_port(path: &str, missing: bool, detail: impl std::fmt::Display) -> Self {
        let text = format!("cannot open serial port {path}: {detail}");
        let kind = if missing {
            ErrorKind::NotFound
        } else {
            ErrorKind::Io
        };
        let reason = if text.to_lowercase().contains("permission denied") {
            "device-port-denied"
        } else if missing && !port_is_held(path) {
            "device-port-missing"
        } else if missing || text.to_lowercase().contains("busy") {
            "device-port-busy"
        } else {
            return Self::new(kind, text);
        };
        Self::new(kind, text.as_str())
            .with_reason(reason)
            .with_arg("port", path)
            .with_arg("detail", text)
    }
    /// A write to a device that is only mirrored or opened read-only (`409 peer-read-only`).
    /// `leader` names the group leader the device belongs to, when there is one.
    #[must_use]
    pub fn peer_read_only(leader: Option<&str>) -> Self {
        Self::new(
            ErrorKind::PeerReadOnly,
            "the device is read-only on this instance",
        )
        .with_reason("peer-read-only")
        .with_arg("leader", leader.unwrap_or("-"))
    }
}

/// Whether a port that could not be opened is there, so another program must hold it.
fn port_is_held(path: &str) -> bool {
    if cfg!(windows) {
        // ERROR_ACCESS_DENIED. The text of the system is in its language and says nothing here.
        let device = format!(r"\\.\{}", path.trim_start_matches(r"\\.\"));
        std::fs::File::open(device).is_err_and(|error| error.raw_os_error() == Some(5))
    } else {
        std::path::Path::new(path).exists()
    }
}

impl From<std::io::Error> for DeviceError {
    fn from(e: std::io::Error) -> Self {
        Self::new(ErrorKind::Io, e.to_string()).with_source(e)
    }
}

/// Result alias for device operations.
pub type DeviceResult<T> = Result<T, DeviceError>;

/// Errors that expose an [`ErrorKind`].
pub trait HasErrorKind {
    /// The category.
    fn kind(&self) -> ErrorKind;
}

impl HasErrorKind for DeviceError {
    fn kind(&self) -> ErrorKind {
        self.kind
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constructors() {
        assert_eq!(DeviceError::not_connected().kind, ErrorKind::NotConnected);
        assert_eq!(
            HasErrorKind::kind(&DeviceError::not_supported("x")),
            ErrorKind::NotSupported
        );
        assert_eq!(DeviceError::cancelled().kind, ErrorKind::Cancelled);
        assert_eq!(DeviceError::busy("b").to_string(), "b");
        let e = DeviceError::from(std::io::Error::other("boom"));
        assert_eq!(e.kind, ErrorKind::Io);
        assert!(std::error::Error::source(&e).is_some());
    }

    #[test]
    fn a_serial_port_says_why_it_does_not_open() {
        let reason = |error: &DeviceError| error.reason.as_ref().map(|r| r.id.to_string());
        let gone = DeviceError::serial_port("no-such-port-77", true, "not there");
        assert_eq!(gone.kind, ErrorKind::NotFound);
        assert_eq!(reason(&gone).as_deref(), Some("device-port-missing"));
        let args = gone.reason.unwrap().args;
        assert_eq!(args["port"], "no-such-port-77");
        assert_eq!(
            args["detail"],
            "cannot open serial port no-such-port-77: not there"
        );
        let denied = DeviceError::serial_port("/dev/ttyUSB0", false, "Permission denied");
        assert_eq!(denied.kind, ErrorKind::Io);
        assert_eq!(reason(&denied).as_deref(), Some("device-port-denied"));
        let busy = DeviceError::serial_port("/dev/ttyUSB0", false, "Device or resource busy");
        assert_eq!(reason(&busy).as_deref(), Some("device-port-busy"));
        assert_eq!(reason(&DeviceError::serial_port("COM1", false, "?")), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_missing_device_that_exists_is_held_by_a_program() {
        let error = DeviceError::serial_port("/dev/null", true, "busy");
        assert_eq!(error.reason.unwrap().id, "device-port-busy");
    }

    #[test]
    fn reason_and_args() {
        let e = DeviceError::busy("the mount is busy: polar")
            .with_reason("mount-busy")
            .with_arg("job", "polar");
        let r = e.reason.as_ref().unwrap();
        assert_eq!(r.id, "mount-busy");
        assert_eq!(r.args["job"], "polar");
        assert!(DeviceError::busy("b").with_arg("a", "1").reason.is_none());
    }
}
