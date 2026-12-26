// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Messages between the daemon and a helper.
//!
//! The helper starts with a line that names its version. Then each message is a `u32` length in
//! little endian and that many bytes of CBOR. Both sides are the same program, so another
//! version is refused instead of translated.

use std::io::{self, Read};

use ferrosky_core::error::{DeviceError, ErrorKind, ErrorReason};
use ferrosky_core::frame::SensorType;
use ferrosky_core::kind::DeviceKind;
use ferrosky_equipment::DeviceDescriptor;
use ferrosky_equipment::remote::{DriverCall, DriverReply};
use jiff::Timestamp;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::time::Duration;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncReadExt};

const MAGIC: &str = "FERROSKY-SDK-HOST ";
pub(crate) const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Pixels do not travel here, so a longer message is a broken one.
const MAX_MESSAGE: usize = 16 << 20;
/// Output of the program before its hello that is skipped.
const MAX_PREAMBLE: u64 = 4096;

/// Daemon to helper.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Request {
    pub id: u64,
    pub ask: Ask,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) enum Ask {
    /// Always the first request.
    Setup(Setup),
    Discover(DeviceKind),
    /// Open `descriptor` as device number `device`.
    Open {
        device: u32,
        descriptor: Box<DeviceDescriptor>,
    },
    /// A new call gives up the one before, as if its future was dropped.
    Call {
        device: u32,
        call: DriverCall,
    },
    /// Drop the driver. There is no answer.
    Close(u32),
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Setup {
    /// What the helper's provider is made from.
    pub library: serde_json::Value,
    /// The daemon's instance, for the names of shared memory.
    pub instance: String,
    /// Name of the vendor's backend.
    pub vendor: String,
    /// Most detailed level to log.
    pub log: String,
}

/// Helper to daemon.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Response {
    pub id: u64,
    pub result: Result<Answer, WireError>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) enum Answer {
    Done,
    Devices(Vec<DeviceDescriptor>),
    Driver(DriverReply<FrameRef>),
    /// The call was given up for a newer one.
    Superseded,
}

/// A frame whose pixels are in shared memory.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct FrameRef {
    pub region: String,
    /// Number of the frame in the region.
    pub seq: u64,
    pub width: u32,
    pub height: u32,
    pub bit_depth: u8,
    pub sensor_type: SensorType,
    pub bayer_offset: (u8, u8),
    pub exposure_start: Timestamp,
    pub exposure_duration: Duration,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct WireError {
    kind: ErrorKind,
    message: String,
    reason: Option<ErrorReason>,
}

impl From<DeviceError> for WireError {
    fn from(error: DeviceError) -> Self {
        Self {
            kind: error.kind,
            message: error.message,
            reason: error.reason,
        }
    }
}

impl From<WireError> for DeviceError {
    fn from(error: WireError) -> Self {
        let mut device = Self::new(error.kind, error.message);
        device.reason = error.reason;
        device
    }
}

fn invalid(detail: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, detail)
}

/// The first line of the helper.
pub(crate) fn hello() -> String {
    format!("\n{MAGIC}{VERSION}\n")
}

/// Wait for the hello and return the version in it.
pub(crate) async fn read_hello(reader: &mut (impl AsyncBufRead + Unpin)) -> io::Result<String> {
    let mut reader = reader.take(MAX_PREAMBLE);
    let mut line = Vec::new();
    while reader.read_until(b'\n', &mut line).await? > 0 {
        if let Some(version) = line.strip_prefix(MAGIC.as_bytes()) {
            return Ok(String::from_utf8_lossy(version).trim().to_owned());
        }
        line.clear();
    }
    Err(io::ErrorKind::UnexpectedEof.into())
}

pub(crate) fn encode(message: &impl Serialize) -> io::Result<Vec<u8>> {
    let mut bytes = vec![0; 4];
    ciborium::into_writer(message, &mut bytes).map_err(invalid)?;
    let len = u32::try_from(bytes.len() - 4)
        .ok()
        .filter(|len| *len as usize <= MAX_MESSAGE)
        .ok_or_else(|| invalid("message is too long"))?;
    bytes[..4].copy_from_slice(&len.to_le_bytes());
    Ok(bytes)
}

fn body(head: [u8; 4]) -> io::Result<Vec<u8>> {
    let len = u32::from_le_bytes(head) as usize;
    if len > MAX_MESSAGE {
        return Err(invalid("message is too long"));
    }
    Ok(vec![0; len])
}

fn decode<T: DeserializeOwned>(bytes: &[u8]) -> io::Result<T> {
    ciborium::from_reader(bytes).map_err(invalid)
}

pub(crate) fn read<T: DeserializeOwned>(reader: &mut impl Read) -> io::Result<T> {
    let mut head = [0; 4];
    reader.read_exact(&mut head)?;
    let mut bytes = body(head)?;
    reader.read_exact(&mut bytes)?;
    decode(&bytes)
}

pub(crate) async fn read_async<T: DeserializeOwned>(
    reader: &mut (impl AsyncRead + Unpin),
) -> io::Result<T> {
    let mut head = [0; 4];
    reader.read_exact(&mut head).await?;
    let mut bytes = body(head)?;
    reader.read_exact(&mut bytes).await?;
    decode(&bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrosky_equipment::{
        CameraCaps, CameraStatus, DeviceProperty, ExposureRequest, PropertyType,
    };

    fn round_trip<T: Serialize + DeserializeOwned>(value: &T) -> T {
        read(&mut encode(value).unwrap().as_slice()).unwrap()
    }

    #[test]
    fn calls_and_answers_arrive_unchanged() {
        let values = serde_json::json!({"fan": 3, "ratio": 0.1, "mode": "fast", "off": null});
        let serde_json::Value::Object(values) = values else {
            unreachable!()
        };
        for call in [
            DriverCall::Connect,
            DriverCall::SetProperties(values),
            DriverCall::StartExposure(ExposureRequest::light(Duration::from_nanos(1_000_000_001))),
            DriverCall::SetTargetTemperature(-10.3),
        ] {
            assert_eq!(round_trip(&call), call);
        }
        let caps = CameraCaps {
            pixel_size_um: 3.76,
            sensor_type: SensorType::Rggb,
            binning_modes: vec![1, 2, 4],
            ..CameraCaps::default()
        };
        let status = CameraStatus {
            temperature_c: Some(0.1 + 0.2),
            ..CameraStatus::default()
        };
        let property = DeviceProperty {
            name: "fan".to_owned(),
            label: "Fan".to_owned(),
            ty: PropertyType::Integer,
            value: 3.into(),
            writable: true,
            min: Some(0.0),
            max: None,
            step: None,
            choices: None,
            unit: None,
        };
        for reply in [
            DriverReply::<()>::CameraCaps(Box::new(caps)),
            DriverReply::CameraStatus(Box::new(status)),
            DriverReply::Properties(vec![property]),
        ] {
            assert_eq!(round_trip(&reply), reply);
        }
        // A reading that is no number must not break the connection.
        match round_trip(&DriverCall::SetTargetTemperature(f64::NAN)) {
            DriverCall::SetTargetTemperature(value) => assert!(value.is_nan()),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn errors_keep_their_kind_and_reason() {
        let error = DeviceError::busy("the camera is busy")
            .with_reason("camera-busy")
            .with_arg("job", "flat");
        let reason = error.reason.clone();
        let error = DeviceError::from(round_trip(&WireError::from(error)));
        assert_eq!(error.kind, ErrorKind::Busy);
        assert_eq!(error.message, "the camera is busy");
        assert_eq!(error.reason, reason);
    }

    #[test]
    fn broken_messages_are_errors() {
        let read = |bytes: &[u8]| read::<Request>(&mut &*bytes);
        assert!(read(&[1, 0]).is_err());
        assert!(read(&[255, 255, 255, 255, 0]).is_err());
        assert!(read(&[2, 0, 0, 0, 0xff, 0xff]).is_err());
    }

    #[tokio::test]
    async fn the_hello_is_found_behind_other_output() {
        let output = format!("running 1 test\ntest helper ... {}rest", hello());
        let mut reader = output.as_bytes();
        assert_eq!(read_hello(&mut reader).await.unwrap(), VERSION);
        assert_eq!(reader, b"rest");
        assert!(read_hello(&mut &b"something else\n"[..]).await.is_err());
        let endless = vec![b'x'; 10_000];
        assert!(read_hello(&mut endless.as_slice()).await.is_err());
    }
}
