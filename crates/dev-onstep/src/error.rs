// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2026 Nico Trost <nico.trost57@gmail.com> and the PI.N.S. contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/SDK/TelescopeSDKs/OnStepXSDK/OnStepXCommandError.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/SDK/TelescopeSDKs/OnStepXSDK/OnStepXGotoError.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/SDK/TelescopeSDKs/OnStepXSDK/OnStepXDevice.cs

//! Failures of a command and the reasons a controller gives for refusing one.

use std::borrow::Cow;
use std::io;

use ferrosky_core::error::{DeviceError, ErrorKind};
use thiserror::Error;

/// The controller's last command error as `:GE#` reports it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CommandError(pub(crate) u32);

impl CommandError {
    pub(crate) const PARKED: Self = Self(9);
    pub(crate) const IN_PARK: Self = Self(18);

    pub(crate) fn describe(self) -> Cow<'static, str> {
        Cow::Borrowed(match self.0 {
            0 => "no error",
            1 => "refused",
            2 => "unknown command",
            3 => "invalid reply",
            4 => "parameter out of range",
            5 => "bad parameter format",
            6 => "align failed",
            7 => "align not active",
            8 => "not parked or at home",
            9 => "already parked",
            10 => "park failed or already parking",
            11 => "not parked",
            12 => "no park position set",
            13 => "goto failed",
            14 => "library full",
            15 => "below the horizon limit",
            16 => "above the overhead limit",
            17 => "controller in standby (motors off, or date and time not set)",
            18 => "mount is parked",
            19 => "a slew is in progress",
            20 => "outside limits",
            21 => "hardware fault",
            22 => "mount in motion",
            23 => "unspecified error",
            code => return Cow::Owned(format!("error {code}")),
        })
    }
}

/// The answer to `:MS#` (goto) and the code in `:CM#`'s `E<n>` (sync).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct GotoError(pub(crate) u32);

impl GotoError {
    pub(crate) const NONE: Self = Self(0);
    pub(crate) const BELOW_HORIZON: Self = Self(1);
    pub(crate) const PARKED: Self = Self(4);

    pub(crate) fn describe(self) -> &'static str {
        match self.0 {
            0 => "no error",
            1 => "below the horizon limit",
            2 => "above the overhead limit",
            3 => "controller in standby (turn tracking on)",
            4 => "mount is parked",
            5 => "goto in progress",
            6 => {
                "outside limits (declination, under pole or meridian limit, sync to the wrong \
                 pier side, or date and time not set)"
            }
            7 => "hardware fault",
            8 => "already in motion",
            _ => "unspecified error",
        }
    }

    /// The error of a refused `action`.
    pub(crate) fn refusal(self, action: &str) -> DeviceError {
        if self == Self::PARKED {
            return parked();
        }
        DeviceError::new(
            ErrorKind::Conflict,
            format!("the mount refused the {action}: {}", self.describe()),
        )
    }
}

/// A command that did not do what it should.
#[derive(Debug, Error)]
pub(crate) enum OnStepError {
    /// The port is gone or closed.
    #[error("the connection to the mount on {port} was lost: {source}")]
    Port { port: String, source: io::Error },
    /// The process was stalled; the command most likely never went out.
    #[error("writing {0} timed out")]
    WriteTimeout(String),
    /// Answered with `0`.
    #[error("the mount refused {command}: {reason}")]
    Refused {
        command: String,
        code: Option<CommandError>,
        reason: Cow<'static, str>,
    },
    #[error("the mount did not answer {0}")]
    NoReply(String),
    #[error("the mount gave an invalid reply to {command}: {reply:?}")]
    InvalidReply { command: String, reply: String },
    /// A stop went out after this motion was asked for and before it was sent.
    #[error("{0} was not sent: the mount was stopped meanwhile")]
    Stopped(String),
    /// Something else answers on the port.
    #[error("{0}")]
    WrongDevice(String),
}

impl OnStepError {
    pub(crate) fn refused(command: &str, code: Option<CommandError>) -> Self {
        Self::Refused {
            command: command.to_owned(),
            code,
            reason: code.map_or(Cow::Borrowed("reason unknown"), CommandError::describe),
        }
    }

    pub(crate) fn is_port(&self) -> bool {
        matches!(self, Self::Port { .. })
    }
}

impl From<OnStepError> for DeviceError {
    fn from(error: OnStepError) -> Self {
        let kind = match &error {
            OnStepError::Port { .. } => ErrorKind::Disconnected,
            OnStepError::WriteTimeout(_) | OnStepError::NoReply(_) => ErrorKind::Timeout,
            OnStepError::Refused {
                code: Some(CommandError::IN_PARK),
                ..
            } => return parked(),
            OnStepError::Refused { .. } => ErrorKind::Conflict,
            OnStepError::InvalidReply { .. } | OnStepError::WrongDevice(_) => ErrorKind::Driver,
            OnStepError::Stopped(_) => ErrorKind::Cancelled,
        };
        Self::new(kind, error.to_string())
    }
}

/// The refusal of a motion while parked.
pub(crate) fn parked() -> DeviceError {
    DeviceError::new(ErrorKind::Conflict, "mount is parked").with_reason("mount-parked")
}
