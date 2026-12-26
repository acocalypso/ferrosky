// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Stretched PNG and JPEG previews of a stack and RGB composites of several stacks.

use crate::StackError;
use bytes::Bytes;
use ferrosky_image::downsample::{area_resample, scaled_height};
use ferrosky_image::encode;
use ferrosky_image::stretch::{StretchLut, StretchParams, linear_lut, stretch_lut};
use ferrosky_image::{Statistics, statistics};

/// Output encoding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreviewFormat {
    /// JPEG with the given quality (1 to 100).
    Jpeg {
        /// Quality 1 to 100.
        quality: u8,
    },
    /// 8-bit PNG.
    Png,
}

/// What to render.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PreviewOptions {
    /// Output width; larger values keep the stack's size.
    pub width: Option<u32>,
    /// Encoding.
    pub format: PreviewFormat,
    /// Auto-stretch, or `None` for a linear rendering.
    pub stretch: Option<StretchParams>,
}

fn lut_for(plane: &[u16], width: u32, height: u32, options: &PreviewOptions) -> StretchLut {
    match options.stretch {
        None => linear_lut(16),
        Some(params) => stretch_lut(&statistics(plane, width, height, 16), params),
    }
}

fn resized(
    data: &[u16],
    width: usize,
    height: usize,
    channels: usize,
    options: &PreviewOptions,
) -> (Vec<u16>, usize, usize) {
    match options.width {
        Some(target) if (target as usize) < width && target >= 1 => {
            let tw = target as usize;
            let th = scaled_height(width, height, tw);
            (area_resample(data, width, height, channels, tw, th), tw, th)
        }
        _ => (data.to_vec(), width, height),
    }
}

fn encode_bytes(
    bytes: &[u8],
    width: usize,
    height: usize,
    channels: usize,
    options: &PreviewOptions,
) -> Result<Bytes, StackError> {
    let (w, h) = (width as u32, height as u32);
    let out = match options.format {
        PreviewFormat::Png => encode::png(bytes, w, h, channels)?,
        PreviewFormat::Jpeg { quality } => encode::jpeg(bytes, w, h, channels, quality)?,
    };
    Ok(Bytes::from(out))
}

/// Render an interleaved stack of 1 or 3 channels. With `stretch.linked` a colour stack shares one
/// stretch; otherwise every channel gets its own.
///
/// # Errors
/// [`StackError::Dimensions`] when the buffer does not fit, [`StackError::Encode`] when the
/// encoder fails.
pub fn render_preview(
    data: &[u16],
    width: usize,
    height: usize,
    channels: usize,
    options: &PreviewOptions,
) -> Result<Bytes, StackError> {
    if !(channels == 1 || channels == 3)
        || width * height * channels != data.len()
        || data.is_empty()
    {
        return Err(StackError::Dimensions);
    }
    let (px, w, h) = resized(data, width, height, channels, options);
    let luts: Vec<StretchLut> = if channels == 1 {
        vec![lut_for(&px, w as u32, h as u32, options)]
    } else if options.stretch.is_none_or(|s| s.linked) {
        vec![lut_for(&px, (w * 3) as u32, h as u32, options)]
    } else {
        (0..3)
            .map(|c| {
                let plane: Vec<u16> = px.iter().skip(c).step_by(3).copied().collect();
                lut_for(&plane, w as u32, h as u32, options)
            })
            .collect()
    };
    let mut bytes = vec![0u8; px.len()];
    if luts.len() == 3 {
        for (out, v) in bytes
            .as_chunks_mut::<3>()
            .0
            .iter_mut()
            .zip(px.as_chunks::<3>().0)
        {
            for c in 0..3 {
                out[c] = luts[c].apply(v[c]);
            }
        }
    } else {
        let lut = luts[0].as_array();
        for (out, &v) in bytes.iter_mut().zip(&px) {
            *out = lut[usize::from(v)];
        }
    }
    encode_bytes(&bytes, w, h, channels, options)
}

/// Compose up to three mono stacks of the same size into one RGB image. A missing plane is black.
/// Every channel is stretched on its own, so filters of different depth balance.
///
/// # Errors
/// [`StackError::Dimensions`] when no plane is given or a plane has the wrong size.
pub fn composite_rgb(
    planes: [Option<&[u16]>; 3],
    width: usize,
    height: usize,
    options: &PreviewOptions,
) -> Result<Bytes, StackError> {
    if planes.iter().all(Option::is_none)
        || planes
            .iter()
            .flatten()
            .any(|plane| plane.len() != width * height)
    {
        return Err(StackError::Dimensions);
    }
    let mut interleaved = vec![0u16; width * height * 3];
    for (c, plane) in planes.iter().enumerate() {
        if let Some(plane) = plane {
            for (out, &v) in interleaved.as_chunks_mut::<3>().0.iter_mut().zip(*plane) {
                out[c] = v;
            }
        }
    }
    let mut unlinked = *options;
    if let Some(stretch) = unlinked.stretch.as_mut() {
        stretch.linked = false;
    }
    render_preview(&interleaved, width, height, 3, &unlinked)
}

/// Statistics of a stack plane, for the median and spread shown next to a preview.
#[must_use]
pub fn plane_statistics(plane: &[u16], width: u32, height: u32) -> Statistics {
    statistics(plane, width, height, 16)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(format: PreviewFormat) -> PreviewOptions {
        PreviewOptions {
            width: None,
            format,
            stretch: Some(StretchParams::default()),
        }
    }

    #[test]
    fn mono_png_and_jpeg() {
        let data: Vec<u16> = (0..64 * 48).map(|i| 1000 + (i % 200) as u16).collect();
        let png = render_preview(&data, 64, 48, 1, &options(PreviewFormat::Png)).unwrap();
        assert_eq!(&png[..4], b"\x89PNG");
        let jpeg = render_preview(
            &data,
            64,
            48,
            1,
            &options(PreviewFormat::Jpeg { quality: 80 }),
        )
        .unwrap();
        assert_eq!(&jpeg[..2], [0xFF, 0xD8]);
        let mut small = options(PreviewFormat::Png);
        small.width = Some(32);
        let png = render_preview(&data, 64, 48, 1, &small).unwrap();
        let info = png::Decoder::new(std::io::Cursor::new(&png[..]))
            .read_info()
            .map(|r| (r.info().width, r.info().height))
            .unwrap();
        assert_eq!(info, (32, 24));
    }

    #[test]
    fn composite_is_an_rgb_png() {
        let red: Vec<u16> = vec![3000; 32 * 32];
        let blue: Vec<u16> = (0..32 * 32).map(|i| 500 + (i % 50) as u16).collect();
        let png = composite_rgb(
            [Some(&red), None, Some(&blue)],
            32,
            32,
            &options(PreviewFormat::Png),
        )
        .unwrap();
        let reader = png::Decoder::new(std::io::Cursor::new(&png[..]))
            .read_info()
            .unwrap();
        assert_eq!(reader.info().color_type, png::ColorType::Rgb);
        assert!(composite_rgb([None, None, None], 4, 4, &options(PreviewFormat::Png)).is_err());
        assert!(
            composite_rgb([Some(&red), None, None], 8, 8, &options(PreviewFormat::Png)).is_err()
        );
    }

    #[test]
    fn bad_buffers_are_rejected() {
        assert_eq!(
            render_preview(&[1, 2, 3], 2, 2, 1, &options(PreviewFormat::Png)),
            Err(StackError::Dimensions)
        );
    }
}
