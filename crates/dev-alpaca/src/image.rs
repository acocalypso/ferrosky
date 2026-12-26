// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Stream Alpaca `ImageBytes` into the Ferrosky pixel pool.

use crate::transport::{AlpacaClient, DeviceAddress, json_value, limited_body, next_chunk, send};
use bytes::{Buf, Bytes};
use ferrosky_ascom_model::AscomError;
use ferrosky_core::{
    error::{DeviceError, DeviceResult, ErrorKind},
    frame::{FramePool, Pixels},
};
use reqwest::{Method, Response, header};
use tokio_util::sync::CancellationToken;

const IMAGE_BYTES: &str = "application/imagebytes";
const HEADER_SIZE: usize = 44;
const MAX_DATA_OFFSET: usize = 64 * 1024;
const MAX_ERROR_BYTES: usize = 8 * 1024;

/// A decoded ASCOM image. Pixels are row-major, with interleaved RGB when present.
#[derive(Debug)]
pub struct Image {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Samples per pixel, one for mono or Bayer data and three for RGB.
    pub channels: u8,
    /// Pooled pixel samples.
    pub pixels: Pixels,
}

impl AlpacaClient {
    /// Download the current camera image into a pooled buffer with a sample count limit.
    ///
    /// The integer samples must be representable as `u16`. A server that does not support
    /// `ImageBytes` can reply with the standard integer JSON array.
    pub async fn image_array(
        &self,
        device: &DeviceAddress,
        pool: &FramePool,
        max_samples: usize,
        cancel: &CancellationToken,
    ) -> DeviceResult<Image> {
        let (request, tx) = self.device_request(Method::GET, device, "imagearray", &[])?;
        // The deadline covers the whole body, which takes long over Wi-Fi.
        let request = request
            .header(header::ACCEPT, IMAGE_BYTES)
            .timeout(self.long_timeout());
        let response = send(request, cancel).await?;
        let binary = response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split(';').next())
            .is_some_and(|value| value.trim().eq_ignore_ascii_case(IMAGE_BYTES));
        if binary {
            return decode_image_bytes(response, tx, pool, max_samples, cancel).await;
        }
        let limit = max_samples.saturating_mul(16).saturating_add(64 * 1024);
        let body = limited_body(response, limit, cancel).await?;
        let pool = pool.clone();
        let decode =
            tokio::task::spawn_blocking(move || decode_json_image(&body, tx, &pool, max_samples));
        tokio::select! {
            biased;
            () = cancel.cancelled() => Err(DeviceError::cancelled()),
            result = decode => result.map_err(|error| {
                DeviceError::new(ErrorKind::Internal, "Alpaca image decoder panicked").with_source(error)
            })?,
        }
    }
}

struct Layout {
    width: u32,
    height: u32,
    channels: u8,
    samples: usize,
}

impl Layout {
    fn new(width: u32, height: u32, channels: u8, max_samples: usize) -> DeviceResult<Self> {
        let samples = (width as usize)
            .checked_mul(height as usize)
            .and_then(|count| count.checked_mul(usize::from(channels)))
            .filter(|count| *count != 0 && *count <= max_samples)
            .ok_or_else(|| invalid_image("Alpaca image dimensions exceed the sample limit"))?;
        Ok(Self {
            width,
            height,
            channels,
            samples,
        })
    }

    fn into_image(self, pixels: Pixels) -> Image {
        Image {
            width: self.width,
            height: self.height,
            channels: self.channels,
            pixels,
        }
    }
}

struct Stream<'a> {
    response: Response,
    pending: Bytes,
    cancel: &'a CancellationToken,
}

impl Stream<'_> {
    async fn ready(&mut self) -> DeviceResult<bool> {
        while self.pending.is_empty() {
            let Some(chunk) = next_chunk(&mut self.response, self.cancel).await? else {
                return Ok(false);
            };
            self.pending = chunk;
        }
        Ok(true)
    }

    async fn read_exact(&mut self, mut output: &mut [u8]) -> DeviceResult<()> {
        while !output.is_empty() {
            if !self.ready().await? {
                return Err(invalid_image("Alpaca ImageBytes response is truncated"));
            }
            let count = output.len().min(self.pending.len());
            self.pending.copy_to_slice(&mut output[..count]);
            output = &mut output[count..];
        }
        Ok(())
    }

    async fn driver_error(mut self, number: i32) -> DeviceResult<Image> {
        let mut message = Vec::new();
        while self.ready().await? && message.len() < MAX_ERROR_BYTES {
            let count = self.pending.len().min(MAX_ERROR_BYTES - message.len());
            message.extend_from_slice(&self.pending[..count]);
            self.pending.advance(count);
        }
        Err(AscomError::new(number, String::from_utf8_lossy(&message)).into())
    }
}

// Relative indices in the ASCOM ImageBytes metadata v1 fields.
async fn decode_image_bytes(
    response: Response,
    tx: u32,
    pool: &FramePool,
    max_samples: usize,
    cancel: &CancellationToken,
) -> DeviceResult<Image> {
    let mut stream = Stream {
        response,
        pending: Bytes::new(),
        cancel,
    };
    let mut header = [0; HEADER_SIZE];
    stream.read_exact(&mut header).await?;
    let mut fields = [0; HEADER_SIZE / 4];
    for (value, bytes) in fields.iter_mut().zip(header.as_chunks::<4>().0) {
        *value = u32::from_le_bytes(*bytes);
    }
    let [
        version,
        error,
        client,
        _,
        offset,
        element,
        transmitted,
        rank,
        width,
        height,
        depth,
    ] = fields;
    if version != 1 || client != tx || !(HEADER_SIZE..=MAX_DATA_OFFSET).contains(&(offset as usize))
    {
        return Err(invalid_image(
            "invalid Alpaca ImageBytes version, transaction, or data offset",
        ));
    }
    let extension = offset as usize - HEADER_SIZE;
    if extension != 0 {
        stream.read_exact(&mut vec![0; extension]).await?;
    }
    if error != 0 {
        return stream.driver_error(error.cast_signed()).await;
    }
    if !(1..=9).contains(&element) {
        return Err(invalid_image("invalid Alpaca image element type"));
    }
    let channels = match (rank, depth) {
        (2, 0) => 1,
        (3, 3) => 3,
        _ => {
            return Err(invalid_image(
                "unsupported Alpaca image rank or channel count",
            ));
        }
    };
    let layout = Layout::new(width, height, channels, max_samples)?;
    let size = sample_size(transmitted)?;
    let mut pixels = pool.acquire(layout.samples);
    decode_samples(
        &mut stream,
        &layout,
        transmitted,
        size,
        pixels.as_mut_slice(),
    )
    .await?;
    Ok(layout.into_image(pixels.freeze()))
}

async fn decode_samples(
    stream: &mut Stream<'_>,
    layout: &Layout,
    element_type: u32,
    sample_size: usize,
    output: &mut [u16],
) -> DeviceResult<()> {
    let channels = usize::from(layout.channels);
    let row_stride = layout.width as usize * channels;
    let mut buffer = vec![0; 32 * 1024];
    let mut remaining = layout.samples;
    let (mut x, mut row, mut channel) = (0, 0, 0);
    while remaining != 0 {
        if stream.cancel.is_cancelled() {
            return Err(DeviceError::cancelled());
        }
        let count = remaining.min(buffer.len() / sample_size);
        let block = &mut buffer[..count * sample_size];
        stream.read_exact(block).await?;
        for sample in block.chunks_exact(sample_size) {
            output[row + x + channel] = integer_sample(element_type, sample)?;
            channel += 1;
            if channel == channels {
                channel = 0;
                row += row_stride;
                if row == layout.samples {
                    row = 0;
                    x += channels;
                }
            }
        }
        remaining -= count;
        tokio::task::consume_budget().await;
    }
    if stream.ready().await? {
        return Err(invalid_image(
            "Alpaca ImageBytes response has extra samples",
        ));
    }
    Ok(())
}

fn sample_size(kind: u32) -> DeviceResult<usize> {
    match kind {
        6 => Ok(1),
        1 | 8 => Ok(2),
        2 | 9 => Ok(4),
        5 | 7 => Ok(8),
        3 | 4 => Err(DeviceError::not_supported("floating-point Alpaca pixels")),
        _ => Err(invalid_image("invalid Alpaca transmission element type")),
    }
}

fn integer_sample(kind: u32, bytes: &[u8]) -> DeviceResult<u16> {
    let value = match kind {
        6 => return Ok(u16::from(u8::from_le_bytes(sample_bytes(bytes)?))),
        1 => u16::try_from(i16::from_le_bytes(sample_bytes(bytes)?)),
        8 => return Ok(u16::from_le_bytes(sample_bytes(bytes)?)),
        2 => u16::try_from(i32::from_le_bytes(sample_bytes(bytes)?)),
        9 => u16::try_from(u32::from_le_bytes(sample_bytes(bytes)?)),
        5 => u16::try_from(u64::from_le_bytes(sample_bytes(bytes)?)),
        7 => u16::try_from(i64::from_le_bytes(sample_bytes(bytes)?)),
        _ => return Err(invalid_image("invalid Alpaca integer sample width")),
    };
    value.map_err(|error| {
        invalid_image("Alpaca pixel is outside the unsigned 16-bit range").with_source(error)
    })
}

fn sample_bytes<const N: usize>(bytes: &[u8]) -> DeviceResult<[u8; N]> {
    bytes
        .try_into()
        .map_err(|_| invalid_image("invalid Alpaca integer sample width"))
}

fn decode_json_image(
    bytes: &[u8],
    tx: u32,
    pool: &FramePool,
    max_samples: usize,
) -> DeviceResult<Image> {
    let data = json_value(bytes, Some(tx))?;
    let rgb = data
        .bytes()
        .filter(|byte| !byte.is_ascii_whitespace())
        .nth(2)
        == Some(b'[');
    let invalid = |error| invalid_image("invalid Alpaca JSON image array").with_source(error);
    if rgb {
        let columns = serde_json::from_str::<Vec<Vec<[u16; 3]>>>(data).map_err(invalid)?;
        copy_json::<3, _>(columns, pool, max_samples, |value| value)
    } else {
        let columns = serde_json::from_str::<Vec<Vec<u16>>>(data).map_err(invalid)?;
        copy_json::<1, _>(columns, pool, max_samples, |value| [value])
    }
}

fn copy_json<const N: usize, T>(
    columns: Vec<Vec<T>>,
    pool: &FramePool,
    max_samples: usize,
    pixel: impl Fn(T) -> [u16; N],
) -> DeviceResult<Image> {
    let width =
        u32::try_from(columns.len()).map_err(|_| invalid_image("Alpaca image is too wide"))?;
    let height = columns.first().map_or(0, Vec::len);
    if columns.iter().any(|column| column.len() != height) {
        return Err(invalid_image(
            "Alpaca JSON image has inconsistent column lengths",
        ));
    }
    let height_u32 =
        u32::try_from(height).map_err(|_| invalid_image("Alpaca image is too tall"))?;
    let layout = Layout::new(width, height_u32, N as u8, max_samples)?;
    let mut pixels = pool.acquire(layout.samples);
    for (x, column) in columns.into_iter().enumerate() {
        for (y, sample) in column.into_iter().enumerate() {
            let offset = (y * width as usize + x) * N;
            pixels.as_mut_slice()[offset..offset + N].copy_from_slice(&pixel(sample));
        }
    }
    Ok(layout.into_image(pixels.freeze()))
}

fn invalid_image(detail: &str) -> DeviceError {
    DeviceError::new(ErrorKind::Driver, detail)
}
