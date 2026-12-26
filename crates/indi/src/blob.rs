// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.INDI/INDIClient.cs

//! Binary image delivery on a dedicated INDI connection.

use std::io;
use std::time::Duration;

use thiserror::Error;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpStream, ToSocketAddrs};
use tokio::task::{JoinError, JoinHandle};

use crate::property::{VectorKind, VectorUpdate};
use crate::protocol::{Blob, DecodeError, ServerMessage, decode};
use crate::transport::{
    BlobMode, FrameReader, InvalidHandshake, ReceiveError, enable_blob, get_properties,
};

/// Longest wait for a server to confirm an image subscription.
const SUBSCRIBE_GRACE: Duration = Duration::from_secs(2);

/// A camera update received on the camera's own connection.
#[derive(Debug)]
pub struct BlobUpdate {
    /// Vector state and BLOB metadata from the driver.
    pub vector: VectorUpdate,
    /// Image members, including empty or invalid payloads.
    pub blobs: Vec<Blob>,
}

/// Failure to open a camera BLOB connection.
#[derive(Debug, Error)]
pub enum BlobConnectError {
    /// Opening or subscribing exceeded the configured deadline.
    #[error("timed out opening the INDI camera connection")]
    Timeout,
    /// An invalid device name prevented subscription.
    #[error(transparent)]
    Handshake(#[from] InvalidHandshake),
    /// A socket operation failed.
    #[error("could not open the INDI camera connection: {0}")]
    Io(#[from] io::Error),
}

/// Failure while reading a camera BLOB connection.
#[derive(Debug, Error)]
pub enum BlobReceiveError {
    /// The connection was lost or the stream could no longer be framed.
    #[error(transparent)]
    Receive(#[from] ReceiveError),
    /// A framed message could not be decoded.
    #[error(transparent)]
    Decode(#[from] DecodeError),
    /// The decoding task did not complete.
    #[error("INDI BLOB decoding task failed: {0}")]
    DecodeTask(#[from] JoinError),
}

/// Owns one INDI BLOB connection for a camera.
///
/// Use a separate instance for each camera so large frames stay off the control connection.
pub struct BlobConnection<S = TcpStream> {
    reader: FrameReader<S>,
    device: String,
    max_blob_bytes: usize,
    decoding: Option<JoinHandle<Result<ServerMessage, DecodeError>>>,
}

impl BlobConnection<TcpStream> {
    /// Opens a dedicated TCP connection and subscribes to images within one deadline.
    ///
    /// Returns once the server has processed the subscription: an exposure started on the
    /// control connection before that can lose its image.
    pub async fn connect(
        address: impl ToSocketAddrs,
        device: String,
        max_frame_bytes: usize,
        max_blob_bytes: usize,
        timeout: Duration,
    ) -> Result<Self, BlobConnectError> {
        let open = async {
            let stream = TcpStream::connect(address).await?;
            Self::start(stream, device, max_frame_bytes, max_blob_bytes).await
        };
        let mut connection = tokio::time::timeout(timeout, open)
            .await
            .map_err(|_| BlobConnectError::Timeout)??;
        connection
            .wait_subscribed(SUBSCRIBE_GRACE.min(timeout))
            .await;
        Ok(connection)
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> BlobConnection<S> {
    /// Subscribes an established stream to BLOB traffic for exactly one camera.
    pub async fn start(
        mut stream: S,
        device: String,
        max_frame_bytes: usize,
        max_blob_bytes: usize,
    ) -> Result<Self, BlobConnectError> {
        // A server only sends a device's traffic to clients that asked for its properties.
        // The subscription goes first and keeps ordinary properties enabled, so the answer
        // to the property request proves that the subscription was processed.
        let mut request = enable_blob(&device, None, BlobMode::Also)?;
        request.push_str(&get_properties(Some(&device), None)?);
        stream.write_all(request.as_bytes()).await?;
        stream.flush().await?;
        Ok(Self {
            reader: FrameReader::new(stream, max_frame_bytes),
            device,
            max_blob_bytes,
            decoding: None,
        })
    }

    /// Waits until the server answers the property request sent after the subscription.
    ///
    /// A driver that is too busy to answer within `grace` does not fail the exposure, and a
    /// lost connection is reported by [`Self::next_update`].
    async fn wait_subscribed(&mut self, grace: Duration) {
        if !matches!(
            tokio::time::timeout(grace, self.reader.next_frame()).await,
            Ok(Ok(Some(_)))
        ) {
            tracing::debug!(device = %self.device, "INDI image subscription was not confirmed");
        }
    }

    /// Reads the next camera update, or returns `None` at clean EOF.
    ///
    /// A cancelled read preserves any partial frame or outstanding decode for the next call.
    /// A complete malformed frame returns an error after consuming only that frame.
    pub async fn next_update(&mut self) -> Result<Option<BlobUpdate>, BlobReceiveError> {
        loop {
            if let Some(decoding) = &mut self.decoding {
                let result = decoding.await;
                self.decoding = None;
                match result? {
                    Ok(ServerMessage::Set { update, blobs })
                        if update.kind == VectorKind::Blob && update.key.device == self.device =>
                    {
                        return Ok(Some(BlobUpdate {
                            vector: update,
                            blobs,
                        }));
                    }
                    Ok(_) | Err(DecodeError::Unsupported(_)) => {}
                    Err(error) => return Err(error.into()),
                }
            } else {
                let Some(frame) = self.reader.next_frame().await? else {
                    return Ok(None);
                };
                let limit = self.max_blob_bytes;
                self.decoding = Some(tokio::task::spawn_blocking(move || decode(&frame, limit)));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, duplex};

    use super::*;

    #[tokio::test]
    async fn subscribes_to_one_camera_and_preserves_its_image_order() {
        const EXPECTED: &[u8] = br#"<enableBLOB device="Cam &amp; A">Also</enableBLOB><getProperties version="1.7" device="Cam &amp; A"/>"#;
        let (client, mut driver) = duplex(1024);
        let mut camera = BlobConnection::start(client, "Cam & A".into(), 1024, 64)
            .await
            .unwrap();
        let mut request = [0; EXPECTED.len()];
        driver.read_exact(&mut request).await.unwrap();
        assert_eq!(&request, EXPECTED);
        driver.write_all(br#"
            <setBLOBVector device="Cam B" name="CCD1"><oneBLOB name="image">BAUG</oneBLOB></setBLOBVector>
            <setBLOBVector device="Cam &amp; A" name="CCD1"><oneBLOB name="image">AQID</oneBLOB></setBLOBVector>
            <setBLOBVector device="Cam &amp; A" name="CCD1"><oneBLOB name="image"/></setBLOBVector>
        "#).await.unwrap();
        drop(driver);

        let image = camera.next_update().await.unwrap().unwrap();
        assert_eq!(image.vector.key.device, "Cam & A");
        assert_eq!(
            image.blobs[0].data.as_ref().unwrap().as_deref(),
            Some(&[1, 2, 3][..])
        );
        let empty = camera.next_update().await.unwrap().unwrap();
        assert_eq!(empty.blobs[0].data, Ok(None));
        assert!(camera.next_update().await.unwrap().is_none());
    }

    #[tokio::test]
    async fn waits_for_the_server_to_process_the_subscription() {
        const DEFINITION: &[u8] = br#"<defSwitchVector device="Cam" name="CONNECTION" state="Ok" perm="rw" rule="OneOfMany"><defSwitch name="CONNECT">On</defSwitch></defSwitchVector>"#;
        const IMAGE: &[u8] = br#"<setBLOBVector device="Cam" name="CCD1"><oneBLOB name="image">AQID</oneBLOB></setBLOBVector>"#;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let connecting = tokio::spawn(BlobConnection::connect(
            address,
            "Cam".into(),
            1024,
            64,
            Duration::from_secs(5),
        ));
        let (mut server, _) = listener.accept().await.unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!connecting.is_finished());

        server.write_all(DEFINITION).await.unwrap();
        let mut camera = connecting.await.unwrap().unwrap();
        server.write_all(IMAGE).await.unwrap();
        let image = camera.next_update().await.unwrap().unwrap();
        assert_eq!(image.blobs.len(), 1);
    }
}
