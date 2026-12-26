// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The access password: set once in the first-time setup, then used by every further device to
//! sign in. Signing in creates a token of its own for the device.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// Fewest characters of an access password.
pub const PASSWORD_MIN_CHARS: usize = 8;
/// Most UTF-8 bytes of an access password.
pub const PASSWORD_MAX_BYTES: usize = 256;
/// Most UTF-8 bytes of a client name.
pub const CLIENT_NAME_MAX_BYTES: usize = 25;

/// Whether `password` may be used as the access password.
#[must_use]
pub fn valid_password(password: &str) -> bool {
    password.chars().count() >= PASSWORD_MIN_CHARS
        && password.len() <= PASSWORD_MAX_BYTES
        && !password.chars().any(char::is_control)
}

/// How a device gets in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AccessStatusDto {
    /// The access password is set: sign in with it.
    pub password_set: bool,
    /// This device may set the password now (first-time setup). When both values are false, the
    /// password has to be set on the computer Ferrosky runs on, or by an admin client.
    pub setup_open: bool,
}

/// The password and the name of the device that signs in.
#[derive(Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AccessLoginRequest {
    /// Access password: at least 8 characters, at most 256 UTF-8 bytes.
    #[schema(format = Password)]
    pub password: String,
    /// Device label shown in the list of tokens (1 to 25 UTF-8 bytes).
    pub client_name: String,
}

/// A new access password.
#[derive(Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AccessPasswordRequest {
    /// Access password: at least 8 characters, at most 256 UTF-8 bytes.
    #[schema(format = Password)]
    pub password: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn password_rules() {
        assert!(valid_password("12345678"));
        assert!(valid_password("Öäü sternklar"));
        assert!(!valid_password("1234567"));
        assert!(!valid_password("öäüöäüö"));
        assert!(!valid_password("12345678\n"));
        assert!(!valid_password(&"x".repeat(257)));
    }
}
