// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016–2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: https://github.com/isbeorn/nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Core/Utility/TcpRaw/BasicQuery.cs

//! One raw TCP question and one answer: connect, send the command, read once, close.
//!
//! NINA's `BasicQuery` reads a single chunk of up to 2048 bytes and decodes it as ASCII; the
//! planetaria answer in one packet. Bytes outside ASCII (the degree sign of Cartes du Ciel)
//! survive as replacement characters, which the parsers skip.

use crate::error::{Error, Result};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const BUFFER: usize = 2048;

fn unreachable(address: &str, error: &std::io::Error) -> Error {
    Error::Unreachable {
        address: address.to_owned(),
        detail: error.to_string(),
    }
}

/// Send `command` to `host:port` and return the first answer chunk. The whole exchange, the
/// connect included, must finish within `timeout`.
pub(crate) async fn query(
    host: &str,
    port: u16,
    command: &str,
    timeout: Duration,
) -> Result<String> {
    let address = format!("{host}:{port}");
    let exchange = async {
        let mut stream = TcpStream::connect((host, port))
            .await
            .map_err(|e| unreachable(&address, &e))?;
        stream
            .write_all(command.as_bytes())
            .await
            .map_err(|e| unreachable(&address, &e))?;
        let mut buffer = [0_u8; BUFFER];
        let length = stream
            .read(&mut buffer)
            .await
            .map_err(|e| unreachable(&address, &e))?;
        tracing::trace!(%address, length, "planetarium answered");
        Ok(String::from_utf8_lossy(&buffer[..length]).into_owned())
    };
    match tokio::time::timeout(timeout, exchange).await {
        Ok(result) => result,
        Err(_) => Err(Error::Timeout {
            address,
            seconds: timeout.as_secs_f64(),
        }),
    }
}
