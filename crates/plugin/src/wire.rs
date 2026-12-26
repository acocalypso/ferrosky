// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The connection to the daemon: JSON messages behind their length.

use ferrosky_proto::plugin::MAX_FRAME_LEN;
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::io;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub(crate) trait Stream: AsyncRead + AsyncWrite + Unpin + Send + 'static {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send + 'static> Stream for T {}

/// Open the socket or pipe the daemon listens on.
pub(crate) async fn connect(address: &str) -> io::Result<Box<dyn Stream>> {
    #[cfg(unix)]
    let stream = tokio::net::UnixStream::connect(address).await?;
    #[cfg(windows)]
    let stream = {
        // Async so that both systems have the same signature.
        tokio::task::yield_now().await;
        tokio::net::windows::named_pipe::ClientOptions::new().open(address)?
    };
    Ok(Box::new(stream))
}

/// The next message, or `None` when the daemon closed the connection.
pub(crate) async fn read<T: DeserializeOwned>(
    stream: &mut (impl AsyncRead + Unpin),
) -> io::Result<Option<T>> {
    let mut len = [0; 4];
    match stream.read_exact(&mut len).await {
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(error) => return Err(error),
    }
    let len = usize::try_from(u32::from_le_bytes(len)).map_err(io::Error::other)?;
    if len > MAX_FRAME_LEN {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "message too large",
        ));
    }
    let mut text = vec![0; len];
    stream.read_exact(&mut text).await?;
    serde_json::from_slice(&text)
        .map(Some)
        .map_err(io::Error::from)
}

/// The message as bytes, or `None` when it is larger than the channel allows.
pub(crate) fn encode(message: &impl Serialize) -> Option<Vec<u8>> {
    let text = serde_json::to_vec(message).ok()?;
    let len = u32::try_from(text.len()).ok()?;
    if text.len() > MAX_FRAME_LEN {
        return None;
    }
    let mut bytes = len.to_le_bytes().to_vec();
    bytes.extend_from_slice(&text);
    Some(bytes)
}

pub(crate) async fn write(
    stream: &mut (impl AsyncWrite + Unpin),
    message: &impl Serialize,
) -> io::Result<()> {
    let bytes = encode(message)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "message too large"))?;
    stream.write_all(&bytes).await?;
    stream.flush().await
}
