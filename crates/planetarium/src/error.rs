// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Errors of the planetarium clients.

/// Why a planetarium did not deliver a target, a site or a rotation.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum Error {
    /// The program is not running, refuses the connection or the link broke.
    #[error("cannot reach the planetarium at {address}: {detail}")]
    Unreachable {
        /// `host:port` that was tried.
        address: String,
        /// What the operating system or the HTTP client said.
        detail: String,
    },
    /// The program accepted the connection but did not answer in time.
    #[error("the planetarium at {address} did not answer within {seconds} s")]
    Timeout {
        /// `host:port` that was tried.
        address: String,
        /// The timeout that expired, in seconds.
        seconds: f64,
    },
    /// The program answered and nothing is selected.
    #[error("nothing is selected in the planetarium")]
    NoSelection,
    /// The answer is not what the protocol promises.
    #[error("the planetarium sent an unexpected answer: {0}")]
    BadAnswer(String),
}

impl Error {
    pub(crate) fn bad(detail: impl Into<String>) -> Self {
        Self::BadAnswer(detail.into())
    }
}

/// Result alias of this crate.
pub type Result<T> = std::result::Result<T, Error>;
