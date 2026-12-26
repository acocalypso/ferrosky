// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Errors of the imaging service.

use ferrosky_core::error::{DeviceError, ErrorKind, HasErrorKind};
use ferrosky_core::kind::DeviceKind;
use ferrosky_image::ImageError;
use uuid::Uuid;

/// Errors returned by [`crate::ImagingService`].
#[derive(Debug, thiserror::Error)]
pub enum ImagingError {
    /// The required device slot is empty or not connected.
    #[error("no connected {0:?}")]
    NoDevice(DeviceKind),
    /// A device operation failed.
    #[error(transparent)]
    Device(DeviceError),
    /// Camera failed while exposing or downloading a frame.
    #[error("{source}")]
    Exposure {
        /// Camera identity of the failed acquisition.
        camera_id: String,
        /// Underlying device error.
        #[source]
        source: DeviceError,
    },
    /// The capture was cancelled.
    #[error("capture cancelled")]
    Cancelled,
    /// No image with this id.
    #[error("image {0} not found")]
    NotFound(Uuid),
    /// The image was not saved and has left memory.
    #[error("image {0} is not saved and no longer in memory")]
    Gone(Uuid),
    /// The request is invalid.
    #[error("invalid request: {0}")]
    Invalid(String),
    /// The feature is not available in this build.
    #[error("not supported: {0}")]
    Unsupported(String),
    /// File IO failed.
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    /// Rendering failed.
    #[error("render failed: {0}")]
    Render(#[from] ImageError),
    /// A background task failed.
    #[error("internal error: {0}")]
    Internal(String),
}

impl From<DeviceError> for ImagingError {
    fn from(e: DeviceError) -> Self {
        if e.kind == ErrorKind::Cancelled {
            Self::Cancelled
        } else {
            Self::Device(e)
        }
    }
}

impl ImagingError {
    pub(crate) fn from_exposure(error: DeviceError, camera_id: &str) -> Self {
        if error.kind == ErrorKind::Cancelled {
            Self::Cancelled
        } else {
            Self::Exposure {
                camera_id: camera_id.to_owned(),
                source: error,
            }
        }
    }

    /// Camera that failed during acquisition and may be repaired by reconnecting it.
    #[must_use]
    pub fn recoverable_camera_id(&self) -> Option<&str> {
        match self {
            Self::Exposure {
                camera_id,
                source:
                    DeviceError {
                        kind:
                            ErrorKind::NotConnected
                            | ErrorKind::Timeout
                            | ErrorKind::Disconnected
                            | ErrorKind::Driver
                            | ErrorKind::Io,
                        ..
                    },
            } => Some(camera_id),
            _ => None,
        }
    }
}

impl HasErrorKind for ImagingError {
    fn kind(&self) -> ErrorKind {
        match self {
            Self::NoDevice(_) => ErrorKind::NotConnected,
            Self::Device(e) | Self::Exposure { source: e, .. } => e.kind,
            Self::Cancelled => ErrorKind::Cancelled,
            Self::NotFound(_) | Self::Gone(_) => ErrorKind::NotFound,
            Self::Invalid(_) => ErrorKind::InvalidArgument,
            Self::Unsupported(_) => ErrorKind::NotSupported,
            Self::Io(_) => ErrorKind::Io,
            Self::Render(_) | Self::Internal(_) => ErrorKind::Internal,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_timeout_is_recoverable_only_during_acquisition() {
        let timeout = || DeviceError::new(ErrorKind::Timeout, "driver timeout");
        assert_eq!(ImagingError::from(timeout()).recoverable_camera_id(), None);
        assert_eq!(
            ImagingError::from_exposure(timeout(), "sim:camera").recoverable_camera_id(),
            Some("sim:camera")
        );
        assert_eq!(
            ImagingError::from_exposure(DeviceError::invalid("invalid light frame"), "sim:camera")
                .recoverable_camera_id(),
            None
        );
        assert!(matches!(
            ImagingError::from_exposure(DeviceError::cancelled(), "sim:camera"),
            ImagingError::Cancelled
        ));
    }
}
