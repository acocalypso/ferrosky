// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use ferrosky_core::error::{DeviceError, ErrorKind};

/// Failure returned by an ASCOM driver.
#[derive(Debug, thiserror::Error)]
#[error("ASCOM error {raw:#x}: {detail}")]
pub struct AscomError {
    raw: i32,
    detail: String,
}

impl AscomError {
    /// Create an error from an Alpaca error number or a COM HRESULT.
    pub fn new(raw: i32, detail: impl Into<String>) -> Self {
        Self {
            raw,
            detail: detail.into(),
        }
    }

    /// Unmodified Alpaca error number or COM HRESULT.
    #[must_use]
    pub const fn raw(&self) -> i32 {
        self.raw
    }

    /// Shared classification of the ASCOM code.
    #[must_use]
    pub const fn kind(&self) -> ErrorKind {
        let bits = self.raw.cast_unsigned();
        let code = match bits {
            0x8004_0400..=0x8004_0fff => bits & 0x0fff,
            _ => bits,
        };
        match code {
            0x400 | 0x40c => ErrorKind::NotSupported,
            0x401 => ErrorKind::InvalidArgument,
            0x402 | 0x408 | 0x409 | 0x40b => ErrorKind::Conflict,
            0x407 => ErrorKind::NotConnected,
            0x40e => ErrorKind::Cancelled,
            _ => ErrorKind::Driver,
        }
    }
}

impl From<AscomError> for DeviceError {
    fn from(error: AscomError) -> Self {
        let message = if error.detail.is_empty() {
            format!("ASCOM driver error {:#x}", error.raw)
        } else {
            error.detail.clone()
        };
        Self::new(error.kind(), message).with_source(error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::error::Error as _;

    #[test]
    fn alpaca_and_com_keep_raw_codes_and_share_classification() {
        let alpaca = AscomError::new(0x407, "not connected");
        let hresult = 0x8004_0407_u32.cast_signed();
        let com = AscomError::new(hresult, "not connected");
        assert_eq!(alpaca.kind(), com.kind());
        let error = DeviceError::from(com);
        assert_eq!(error.kind, ErrorKind::NotConnected);
        assert_eq!(
            error
                .source()
                .unwrap()
                .downcast_ref::<AscomError>()
                .unwrap()
                .raw(),
            hresult
        );
        assert_eq!(
            AscomError::new(0x50c, "vendor error").kind(),
            ErrorKind::Driver
        );
        assert_eq!(AscomError::new(0x40c, "").kind(), ErrorKind::NotSupported);
    }
}
