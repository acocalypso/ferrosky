// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.INDI/INDIClient.cs

//! Asynchronous wire framing and the INDI connection handshakes.

use std::io;

use bytes::{BufMut, Bytes, BytesMut};
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt};

use crate::framing::{FrameError, Framer};
use crate::xml::escape;

const READ_BYTES: usize = 16 * 1024;

/// An asynchronous reader for a single INDI connection.
///
/// Frames remain in wire order. The reader holds its position across cancelled read futures.
/// Decode the frames separately so BLOB inflation can run on a blocking worker.
pub struct FrameReader<R> {
    reader: R,
    buffer: BytesMut,
    framer: Framer,
}

/// Failure while receiving a wire frame.
#[derive(Debug, Error)]
pub enum ReceiveError {
    /// The connection failed.
    #[error("INDI read failed: {0}")]
    Io(#[from] io::Error),
    /// The connection ended before a partial frame was complete.
    #[error("INDI stream ended during an XML element")]
    Truncated,
    /// The connection yielded invalid framing.
    #[error(transparent)]
    Frame(#[from] FrameError),
}

impl<R: AsyncRead + Unpin> FrameReader<R> {
    /// Wraps the receive half of a connection with a per-frame byte limit.
    pub fn new(reader: R, max_frame_bytes: usize) -> Self {
        Self {
            reader,
            buffer: BytesMut::new(),
            framer: Framer::new(max_frame_bytes),
        }
    }

    pub(crate) fn stream_mut(&mut self) -> &mut R {
        &mut self.reader
    }

    pub(crate) fn take_buffered(&mut self) -> Result<Option<Bytes>, FrameError> {
        self.framer.next_frame(&mut self.buffer)
    }

    pub(crate) fn has_partial_frame(&self) -> bool {
        self.buffer
            .get(1)
            .is_some_and(|byte| byte.is_ascii_alphabetic() || *byte == b'_')
    }

    /// Reads the next frame, or returns `None` for clean EOF between elements.
    pub async fn next_frame(&mut self) -> Result<Option<Bytes>, ReceiveError> {
        loop {
            if let Some(frame) = self.take_buffered()? {
                return Ok(Some(frame));
            }
            self.buffer.reserve(READ_BYTES);
            if self
                .reader
                .read_buf(&mut (&mut self.buffer).limit(READ_BYTES))
                .await?
                == 0
            {
                return if self.buffer.is_empty() {
                    Ok(None)
                } else {
                    Err(ReceiveError::Truncated)
                };
            }
        }
    }
}

/// INDI delivery mode for one device on the current connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlobMode {
    /// Receive property updates only.
    Never,
    /// Receive both property updates and BLOBs.
    Also,
    /// Receive BLOBs only.
    Only,
}

/// A handshake attribute contains a character forbidden in XML 1.0.
#[derive(Debug, Error, PartialEq, Eq)]
#[error("invalid XML character in INDI handshake")]
pub struct InvalidHandshake;

/// Encodes a property discovery request for the given device or for all devices.
pub fn get_properties(
    device: Option<&str>,
    name: Option<&str>,
) -> Result<String, InvalidHandshake> {
    let mut xml = String::from("<getProperties version=\"1.7\"");
    if let Some(device) = device {
        attribute(&mut xml, "device", device)?;
    }
    if let Some(name) = name {
        attribute(&mut xml, "name", name)?;
    }
    xml.push_str("/>");
    Ok(xml)
}

/// Encodes a BLOB subscription for a device and optional vector on the current connection.
pub fn enable_blob(
    device: &str,
    name: Option<&str>,
    mode: BlobMode,
) -> Result<String, InvalidHandshake> {
    let mut xml = String::from("<enableBLOB");
    attribute(&mut xml, "device", device)?;
    if let Some(name) = name {
        attribute(&mut xml, "name", name)?;
    }
    xml.push('>');
    xml.push_str(match mode {
        BlobMode::Never => "Never",
        BlobMode::Also => "Also",
        BlobMode::Only => "Only",
    });
    xml.push_str("</enableBLOB>");
    Ok(xml)
}

fn attribute(xml: &mut String, name: &str, value: &str) -> Result<(), InvalidHandshake> {
    xml.push(' ');
    xml.push_str(name);
    xml.push_str("=\"");
    escape(xml, value).map_err(|_| InvalidHandshake)?;
    xml.push('"');
    Ok(())
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncWriteExt, duplex};

    use super::*;

    #[tokio::test]
    async fn resumes_partial_frame_after_cancellation_and_preserves_wire_order() {
        let (mut writer, reader) = duplex(128);
        let mut input = FrameReader::new(reader, 128);
        writer.write_all(b"<message message='\xc2").await.unwrap();
        tokio::select! {
            biased;
            frame = input.next_frame() => panic!("expected a pending partial frame, got {frame:?}"),
            () = std::future::ready(()) => {}
        }
        writer.write_all(b"\xb0'/><message/>   ").await.unwrap();
        drop(writer);
        assert_eq!(
            input.next_frame().await.unwrap().unwrap(),
            "<message message='°'/>"
        );
        assert_eq!(input.next_frame().await.unwrap().unwrap(), "<message/>");
        assert_eq!(input.next_frame().await.unwrap(), None);
    }

    #[tokio::test]
    async fn reports_a_truncated_element_on_eof() {
        let mut reader = FrameReader::new(&b"<message"[..], 128);
        assert!(matches!(
            reader.next_frame().await,
            Err(ReceiveError::Truncated)
        ));
    }

    #[test]
    fn escapes_handshake_attributes() {
        assert_eq!(
            get_properties(None, None).unwrap(),
            r#"<getProperties version="1.7"/>"#
        );
        assert_eq!(
            enable_blob("A & B", Some("CCD\"1"), BlobMode::Only).unwrap(),
            r#"<enableBLOB device="A &amp; B" name="CCD&quot;1">Only</enableBLOB>"#,
        );
        assert_eq!(
            get_properties(Some("bad\0device"), None),
            Err(InvalidHandshake)
        );
    }
}
