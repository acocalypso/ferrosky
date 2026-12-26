// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! PNG and JPEG encoders for 8-bit gray (1 channel) and RGB (3 channel) buffers.

use crate::ImageError;

/// Encode 8-bit `channels` (1 or 3) interleaved data as PNG (fast compression).
pub fn png(data: &[u8], w: u32, h: u32, channels: usize) -> Result<Vec<u8>, ImageError> {
    let color = match channels {
        1 => png::ColorType::Grayscale,
        3 => png::ColorType::Rgb,
        _ => return Err(ImageError::Dimensions),
    };
    if data.len() != w as usize * h as usize * channels {
        return Err(ImageError::Dimensions);
    }
    let mut out = Vec::with_capacity(data.len() / 4 + 256);
    let mut enc = png::Encoder::new(&mut out, w, h);
    enc.set_color(color);
    enc.set_depth(png::BitDepth::Eight);
    enc.set_compression(png::Compression::Fast);
    let mut wr = enc
        .write_header()
        .map_err(|e| ImageError::Encode(e.to_string()))?;
    wr.write_image_data(data)
        .map_err(|e| ImageError::Encode(e.to_string()))?;
    wr.finish().map_err(|e| ImageError::Encode(e.to_string()))?;
    Ok(out)
}

/// Encode 8-bit `channels` (1 or 3) interleaved data as JPEG (`quality` 1..=100).
pub fn jpeg(
    data: &[u8],
    w: u32,
    h: u32,
    channels: usize,
    quality: u8,
) -> Result<Vec<u8>, ImageError> {
    let color = match channels {
        1 => jpeg_encoder::ColorType::Luma,
        3 => jpeg_encoder::ColorType::Rgb,
        _ => return Err(ImageError::Dimensions),
    };
    if data.len() != w as usize * h as usize * channels {
        return Err(ImageError::Dimensions);
    }
    let (Ok(w16), Ok(h16)) = (u16::try_from(w), u16::try_from(h)) else {
        return Err(ImageError::Dimensions);
    };
    let mut out = Vec::with_capacity(data.len() / 8 + 1024);
    jpeg_encoder::Encoder::new(&mut out, quality.clamp(1, 100))
        .encode(data, w16, h16, color)
        .map_err(|e| ImageError::Encode(e.to_string()))?;
    Ok(out)
}
