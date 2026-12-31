// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Reasons for the errors of drivers.
//!
//! Drivers pass on what a library, an operating system or a server says, in English and often
//! without a word about what to do. Every error that leaves a device actor or the device manager
//! goes through [`explain`], which finds the common causes and gives them a stable reason with a
//! text in every language. The words of the driver stay in the message and in the argument
//! `detail`.

use std::error::Error;
use std::io;

use ferrosky_core::error::{DeviceError, ErrorKind, ErrorReason};

/// Give an error without a reason the one that fits its cause.
///
/// An I/O error of a device becomes a driver error: the API hides the text of the former, because
/// it may tell about the files of the daemon.
#[must_use]
pub fn explain(mut error: DeviceError) -> DeviceError {
    error.reason = reason(&error);
    if error.kind == ErrorKind::Io {
        error.kind = ErrorKind::Driver;
    }
    error
}

/// The reason of an error, or the one that fits its cause. Cancelled operations and internal
/// faults have none.
#[must_use]
pub fn reason(error: &DeviceError) -> Option<ErrorReason> {
    if error.reason.is_some() {
        return error.reason.clone();
    }
    let id = match (error.kind, system_error(error)) {
        (
            ErrorKind::Cancelled
            | ErrorKind::Internal
            | ErrorKind::DeviceClaimed
            | ErrorKind::PeerReadOnly,
            _,
        ) => return None,
        (_, Some(io::ErrorKind::ConnectionRefused)) => "device-connection-refused",
        (_, Some(io::ErrorKind::HostUnreachable | io::ErrorKind::NetworkUnreachable)) => {
            "device-unreachable"
        }
        (ErrorKind::NotFound, _) => "device-missing",
        (ErrorKind::Busy, _) => "device-busy",
        (ErrorKind::NotSupported, _) => "device-function-unsupported",
        (ErrorKind::NotConnected, _) => "device-not-connected",
        (ErrorKind::Timeout, _) | (_, Some(io::ErrorKind::TimedOut)) => "device-no-answer",
        (ErrorKind::Disconnected, _) if never_connected(&error.message) => "device-unreachable",
        (ErrorKind::Disconnected, _)
        | (
            _,
            Some(
                io::ErrorKind::ConnectionReset
                | io::ErrorKind::ConnectionAborted
                | io::ErrorKind::BrokenPipe
                | io::ErrorKind::UnexpectedEof,
            ),
        ) => "device-connection-lost",
        _ => "device-error",
    };
    let detail = error.message.trim();
    let detail = if detail.is_empty() { "-" } else { detail };
    DeviceError::new(error.kind, "")
        .with_reason(id)
        .with_arg("detail", detail)
        .reason
}

/// What the operating system said, from the chain of causes or from the text: a driver in a
/// helper process passes on the text only.
fn system_error(error: &DeviceError) -> Option<io::ErrorKind> {
    let mut cause = error.source();
    while let Some(current) = cause {
        if let Some(io) = current.downcast_ref::<io::Error>()
            && io.kind() != io::ErrorKind::Other
        {
            return Some(io.kind());
        }
        cause = current.source();
    }
    let text = error.message.to_lowercase();
    if let Some((_, rest)) = text.split_once("(os error ")
        && let Some(code) = rest.split(')').next().and_then(|code| code.parse().ok())
    {
        return Some(io::Error::from_raw_os_error(code).kind());
    }
    [
        ("connection refused", io::ErrorKind::ConnectionRefused),
        ("no route to host", io::ErrorKind::HostUnreachable),
        ("network is unreachable", io::ErrorKind::NetworkUnreachable),
        ("timed out", io::ErrorKind::TimedOut),
    ]
    .into_iter()
    .find_map(|(words, kind)| text.contains(words).then_some(kind))
}

/// Whether the text tells about a connection that never came about.
fn never_connected(message: &str) -> bool {
    let text = message.to_lowercase();
    ["could not connect", "cannot connect", "could not reach"]
        .iter()
        .any(|words| text.contains(words))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(error: &DeviceError) -> Option<String> {
        reason(error).map(|reason| reason.id.into_owned())
    }

    #[test]
    fn common_causes_get_a_reason_and_keep_the_words_of_the_driver() {
        let refused = io::Error::from(io::ErrorKind::ConnectionRefused);
        let refused = DeviceError::new(ErrorKind::Disconnected, "could not connect to X")
            .with_source(refused);
        for (error, wanted) in [
            (refused, "device-connection-refused"),
            (
                DeviceError::new(ErrorKind::Io, "Connection refused"),
                "device-connection-refused",
            ),
            (
                DeviceError::new(ErrorKind::Disconnected, "could not reach the INDI server"),
                "device-unreachable",
            ),
            (
                DeviceError::new(ErrorKind::Disconnected, "INDI camera connection was lost"),
                "device-connection-lost",
            ),
            (
                DeviceError::new(ErrorKind::Timeout, "no response to :GVP#"),
                "device-no-answer",
            ),
            (
                DeviceError::new(ErrorKind::NotFound, "camera not found"),
                "device-missing",
            ),
            (
                DeviceError::not_supported("gain"),
                "device-function-unsupported",
            ),
            (DeviceError::busy("exposing"), "device-busy"),
            (
                DeviceError::new(ErrorKind::Driver, "ASI error 7"),
                "device-error",
            ),
            (DeviceError::invalid("bad position"), "device-error"),
        ] {
            assert_eq!(id(&error).as_deref(), Some(wanted), "{error}");
            let reason = reason(&error).unwrap();
            assert_eq!(reason.args["detail"], error.message);
        }
    }

    #[test]
    fn the_number_of_the_system_counts_in_every_language() {
        // 10061 is WSAECONNREFUSED, 111 ECONNREFUSED on Linux and 61 on macOS.
        let code = if cfg!(windows) {
            10061
        } else if cfg!(target_os = "macos") {
            61
        } else {
            111
        };
        let error = DeviceError::new(
            ErrorKind::Io,
            format!("cannot connect to mount:9999: Verbindung verweigert (os error {code})"),
        );
        assert_eq!(id(&error).as_deref(), Some("device-connection-refused"));
    }

    #[test]
    fn given_reasons_and_cancelled_operations_stay_as_they_are() {
        let parked = DeviceError::busy("parked").with_reason("mount-parked");
        assert_eq!(id(&parked).as_deref(), Some("mount-parked"));
        assert_eq!(
            id(&DeviceError::cancelled()).as_deref(),
            Some("operation-cancelled")
        );
        assert_eq!(id(&DeviceError::new(ErrorKind::Internal, "bug")), None);
        // The API shows no text of an I/O error.
        let io = explain(DeviceError::serial_port(
            "no-such-port-77",
            false,
            "strange",
        ));
        assert_eq!(io.kind, ErrorKind::Driver);
        assert_eq!(io.reason.unwrap().id, "device-error");
    }
}
