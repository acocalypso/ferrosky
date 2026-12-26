// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025 Nico Trost <nico.trost57@gmail.com> and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/SDK/CameraSDKs/GPSDK/GPSDK.cs

//! The safe boundary between the driver logic and `libgphoto2`.

use std::fmt;
use std::time::Duration;

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};

/// A negative `libgphoto2` result code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct GpError(pub(crate) i32);

pub(crate) type GpResult<T> = Result<T, GpError>;

impl GpError {
    pub(crate) const BAD_PARAMETERS: Self = Self(-2);
    pub(crate) const NOT_SUPPORTED: Self = Self(-6);
    pub(crate) const TIMEOUT: Self = Self(-10);
    pub(crate) const USB_CLAIM: Self = Self(-53);
    pub(crate) const LOCK: Self = Self(-60);
    pub(crate) const CORRUPTED: Self = Self(-102);
    pub(crate) const BUSY: Self = Self(-110);

    const fn name(self) -> &'static str {
        match self.0 {
            -2 => "GP_ERROR_BAD_PARAMETERS",
            -3 => "GP_ERROR_NO_MEMORY",
            -4 => "GP_ERROR_LIBRARY",
            -5 => "GP_ERROR_UNKNOWN_PORT",
            -6 => "GP_ERROR_NOT_SUPPORTED",
            -7 => "GP_ERROR_IO",
            -8 => "GP_ERROR_FIXED_LIMIT_EXCEEDED",
            -10 => "GP_ERROR_TIMEOUT",
            -20 => "GP_ERROR_IO_SUPPORTED_SERIAL",
            -21 => "GP_ERROR_IO_SUPPORTED_USB",
            -31 => "GP_ERROR_IO_INIT",
            -34 => "GP_ERROR_IO_READ",
            -35 => "GP_ERROR_IO_WRITE",
            -37 => "GP_ERROR_IO_UPDATE",
            -41 => "GP_ERROR_IO_SERIAL_SPEED",
            -51 => "GP_ERROR_IO_USB_CLEAR_HALT",
            -52 => "GP_ERROR_IO_USB_FIND",
            -53 => "GP_ERROR_IO_USB_CLAIM",
            -60 => "GP_ERROR_IO_LOCK",
            -70 => "GP_ERROR_HAL",
            -102 => "GP_ERROR_CORRUPTED_DATA",
            -103 => "GP_ERROR_FILE_EXISTS",
            -105 => "GP_ERROR_MODEL_NOT_FOUND",
            -107 => "GP_ERROR_DIRECTORY_NOT_FOUND",
            -108 => "GP_ERROR_FILE_NOT_FOUND",
            -109 => "GP_ERROR_DIRECTORY_EXISTS",
            -110 => "GP_ERROR_CAMERA_BUSY",
            -111 => "GP_ERROR_PATH_NOT_ABSOLUTE",
            -112 => "GP_ERROR_CANCEL",
            -113 => "GP_ERROR_CAMERA_ERROR",
            -114 => "GP_ERROR_OS_FAILURE",
            -115 => "GP_ERROR_NO_SPACE",
            _ => "GP_ERROR",
        }
    }

    /// The USB transfer itself failed, as after unplugging or switching off the camera.
    pub(crate) const fn is_transport(self) -> bool {
        matches!(self.0, -7 | -34 | -35 | -51 | -52)
    }

    /// The error of a failed `action`, such as "set the ISO".
    pub(crate) fn during(self, action: &str) -> DeviceError {
        if matches!(self, Self::USB_CLAIM | Self::LOCK) {
            return DeviceError::new(ErrorKind::DeviceClaimed, format!("{CLAIMED} ({self})"))
                .with_reason("camera-usb-claimed");
        }
        let kind = match self.0 {
            -2 | -6 => ErrorKind::NotSupported,
            -5 | -105 | -108 => ErrorKind::NotFound,
            -7 | -31 | -34 | -35 | -37 | -51 => ErrorKind::Io,
            -10 => ErrorKind::Timeout,
            -52 => ErrorKind::Disconnected,
            -110 => ErrorKind::Busy,
            _ => ErrorKind::Driver,
        };
        DeviceError::new(kind, format!("could not {action}: {self}"))
    }
}

#[cfg(not(target_os = "macos"))]
const CLAIMED: &str = "another program holds the camera, or Ferrosky may not access its USB \
    device. On a Linux desktop this is usually gvfs: eject the camera in the file manager, or run \
    'systemctl --user mask --now gvfs-gphoto2-volume-monitor.service', then replug the camera and \
    connect again";
#[cfg(target_os = "macos")]
const CLAIMED: &str = "another program holds the camera. On macOS this is usually the system's \
    camera service: quit Photos and Image Capture, end the process 'ptpcamerad', then connect \
    again";

impl fmt::Display for GpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "libgphoto2 error {} {}", self.0, self.name())
    }
}

/// A camera seen by the USB autodetection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Detected {
    pub(crate) model: String,
    /// `libgphoto2` port path, for example `usb:001,005`.
    pub(crate) port: String,
}

/// A file in the memory or on the card of a camera.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CameraFile {
    pub(crate) folder: String,
    pub(crate) name: String,
}

impl CameraFile {
    pub(crate) fn is_jpeg(&self) -> bool {
        let extension = self.name.rsplit_once('.').map_or("", |(_, ext)| ext);
        extension.eq_ignore_ascii_case("jpg") || extension.eq_ignore_ascii_case("jpeg")
    }
}

impl fmt::Display for CameraFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.folder.trim_end_matches('/'), self.name)
    }
}

/// What the camera reported while the driver waited.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CameraEvent {
    Timeout,
    FileAdded(CameraFile),
    Other,
}

/// An opened camera. It stays on its device thread; dropping it closes the connection.
pub(crate) trait CameraIo {
    /// Read a setting as text.
    fn get(&mut self, name: &str) -> GpResult<String>;
    /// Allowed values of a setting. An existing setting without choices is `NOT_SUPPORTED`.
    fn choices(&mut self, name: &str) -> GpResult<Vec<String>>;
    /// Write a setting.
    fn set(&mut self, name: &str, value: &str) -> GpResult<()>;
    /// Take a picture with the set shutter speed; returns after the camera has stored it.
    fn capture(&mut self) -> GpResult<CameraFile>;
    /// Wait for the next event for at most `timeout`.
    fn wait_event(&mut self, timeout: Duration) -> GpResult<CameraEvent>;
    /// Transfer a file and pass its content to `sink` once.
    fn read_file(&mut self, file: &CameraFile, sink: &mut dyn FnMut(&[u8])) -> GpResult<()>;
    /// Delete a file from the camera.
    fn delete_file(&mut self, file: &CameraFile) -> GpResult<()>;
}

/// Access to the cameras of this computer. Every method blocks.
pub(crate) trait Backend: Send + Sync + 'static {
    /// Still cameras on USB, without opening them.
    fn autodetect(&self) -> DeviceResult<Vec<Detected>>;
    /// Open the camera on `port`.
    fn open(&self, port: &str) -> DeviceResult<Box<dyn CameraIo>>;
    /// Library version for display.
    fn version(&self) -> String;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_claimed_usb_device_tells_what_to_do() {
        let error = GpError::USB_CLAIM.during("open the camera");
        assert_eq!(error.kind, ErrorKind::DeviceClaimed);
        assert!(error.message.contains("GP_ERROR_IO_USB_CLAIM"));
        #[cfg(not(target_os = "macos"))]
        assert!(error.message.contains("gvfs-gphoto2-volume-monitor"));
    }

    #[test]
    fn errors_keep_their_category() {
        for (code, kind) in [
            (GpError::BUSY, ErrorKind::Busy),
            (GpError(-52), ErrorKind::Disconnected),
            (GpError(-7), ErrorKind::Io),
            (GpError::NOT_SUPPORTED, ErrorKind::NotSupported),
            (GpError(-1), ErrorKind::Driver),
        ] {
            assert_eq!(code.during("x").kind, kind);
        }
        assert_eq!(
            GpError::BUSY.during("set the ISO").message,
            "could not set the ISO: libgphoto2 error -110 GP_ERROR_CAMERA_BUSY"
        );
    }
}
