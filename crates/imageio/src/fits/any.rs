// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! FITS pictures of other programs, stacked ones above all: signed, floating point and colour
//! images become unsigned 16-bit light, good enough to find stars.

#![allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]

use super::compressed::MAX_IMAGE_PIXELS;
use super::header::{Card, CardValue};
use super::reader::{bad, find, num, raw_frame, read_fits_from, read_header};
use ferrosky_core::frame::{FramePool, RawFrame, SensorType};
use std::io::{self, Read, Seek, SeekFrom};

/// Values decoded at a time.
const PART: usize = 1 << 16;

/// Read any FITS picture in the primary image as unsigned 16-bit light with its header cards.
///
/// Files this crate writes come back unchanged. All other sample formats are stretched from
/// their lowest to their highest value, so the numbers only say where the stars are. A colour
/// image gives its green plane. The size is checked before anything is allocated.
pub fn read_any_fits_from(
    mut source: impl Read + Seek,
    pool: &FramePool,
) -> io::Result<(RawFrame, Vec<Card>)> {
    let start = source.stream_position()?;
    let cards = read_header(&mut source)?;
    if find(&cards, "SIMPLE") != Some(&CardValue::Bool(true)) {
        return Err(bad("not a FITS file"));
    }
    let int = |key: &str| match find(&cards, key) {
        Some(CardValue::Int(value)) => Some(*value),
        _ => None,
    };
    let plain = int("BITPIX") == Some(16)
        && int("NAXIS") == Some(2)
        && num(&cards, "BZERO") == Some(32768.0)
        && num(&cards, "BSCALE").is_none_or(|scale| (scale - 1.0).abs() < f64::EPSILON);
    if plain || int("NAXIS") == Some(0) {
        if plain {
            size(&cards)?;
        }
        source.seek(SeekFrom::Start(start))?;
        return read_fits_from(source, pool);
    }
    let decode: fn(&[u8]) -> f64 = match int("BITPIX") {
        Some(8) => |b| f64::from(b[0]),
        Some(16) => |b| f64::from(i16::from_be_bytes([b[0], b[1]])),
        Some(32) => |b| f64::from(i32::from_be_bytes([b[0], b[1], b[2], b[3]])),
        Some(-32) => |b| f64::from(f32::from_be_bytes([b[0], b[1], b[2], b[3]])),
        Some(-64) => |b| f64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]),
        _ => return Err(bad("unsupported FITS sample format")),
    };
    let sample = int("BITPIX").unwrap_or(8).unsigned_abs() as usize / 8;
    let (width, height) = size(&cards)?;
    let len = width as usize * height as usize;
    let planes = match (int("NAXIS"), int("NAXIS3")) {
        (Some(2), _) => 1,
        (Some(3), Some(planes @ 1..=4)) => planes as u64,
        _ => return Err(bad("unsupported number of FITS axes")),
    };
    // Green carries the most light of a colour picture.
    let plane = u64::from(planes >= 3);
    let bytes = len as u64 * sample as u64;
    let data = source.stream_position()?;
    if source.seek(SeekFrom::End(0))?.saturating_sub(data) < bytes * planes {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "truncated FITS image data",
        ));
    }
    let first = data + plane * bytes;
    let mut buffer = vec![0_u8; PART.min(len) * sample];
    let mut walk = |each: &mut dyn FnMut(f64)| -> io::Result<()> {
        source.seek(SeekFrom::Start(first))?;
        let mut left = len;
        while left > 0 {
            let part = &mut buffer[..left.min(PART) * sample];
            source.read_exact(part)?;
            part.chunks_exact(sample)
                .for_each(|value| each(decode(value)));
            left -= part.len() / sample;
        }
        Ok(())
    };
    let (mut low, mut high) = (f64::INFINITY, f64::NEG_INFINITY);
    walk(&mut |value| {
        if value.is_finite() {
            low = low.min(value);
            high = high.max(value);
        }
    })?;
    if low >= high {
        return Err(bad("the FITS image is empty"));
    }
    let scale = f64::from(u16::MAX) / (high - low);
    let mut pixels = pool.acquire(len);
    let mut target = pixels.as_mut_slice().iter_mut();
    walk(&mut |value| {
        if let Some(pixel) = target.next() {
            // Places without data are NaN in stacked pictures; they become the darkest value.
            *pixel = ((value - low) * scale).round() as u16;
        }
    })?;
    let mut frame = raw_frame(width, height, pixels.freeze(), &cards);
    frame.bit_depth = 16;
    if planes > 1 {
        frame.sensor_type = SensorType::Monochrome;
    }
    Ok((frame, cards))
}

/// Width and height, both within what this program works with.
fn size(cards: &[Card]) -> io::Result<(u32, u32)> {
    let side = |key: &str| match find(cards, key) {
        Some(CardValue::Int(value)) => u32::try_from(*value).ok().filter(|value| *value > 0),
        _ => None,
    };
    let (width, height) = side("NAXIS1")
        .zip(side("NAXIS2"))
        .ok_or_else(|| bad("invalid FITS image dimensions"))?;
    if u64::from(width) * u64::from(height) > MAX_IMAGE_PIXELS as u64 {
        return Err(io::Error::new(
            io::ErrorKind::FileTooLarge,
            "the FITS image has too many pixels",
        ));
    }
    Ok((width, height))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fits::{BLOCK, CARD_LEN};

    fn fits(bitpix: i32, axes: &[u32], data: &[u8]) -> io::Cursor<Vec<u8>> {
        let mut lines = vec![
            "SIMPLE  = T".to_owned(),
            format!("BITPIX  = {bitpix}"),
            format!("NAXIS   = {}", axes.len()),
        ];
        for (n, axis) in axes.iter().enumerate() {
            lines.push(format!("NAXIS{}  = {axis}", n + 1));
        }
        lines.push("BAYERPAT= 'RGGB    '".to_owned());
        lines.push("END".to_owned());
        let mut bytes = vec![b' '; BLOCK];
        for (card, line) in bytes.as_chunks_mut::<CARD_LEN>().0.iter_mut().zip(lines) {
            card[..line.len()].copy_from_slice(line.as_bytes());
        }
        bytes.extend_from_slice(data);
        io::Cursor::new(bytes)
    }

    fn read(file: io::Cursor<Vec<u8>>) -> io::Result<(RawFrame, Vec<Card>)> {
        read_any_fits_from(file, &FramePool::new(1))
    }

    #[test]
    fn floating_point_and_integer_samples_are_stretched() {
        let floats = [0.0_f32, 0.5, 1.0, f32::NAN];
        let file = fits(-32, &[2, 2], &floats.map(f32::to_be_bytes).concat());
        let (frame, cards) = read(file).unwrap();
        assert_eq!((frame.width, frame.height), (2, 2));
        assert_eq!(&*frame.pixels, &[0, 32768, 65535, 0]);
        assert_ne!(cards.len(), 0);
        let doubles = [-1.0_f64, 1.0].map(f64::to_be_bytes).concat();
        let (frame, _) = read(fits(-64, &[2, 1], &doubles)).unwrap();
        assert_eq!(&*frame.pixels, &[0, 65535]);
        let signed = [-100_i16, 100].map(i16::to_be_bytes).concat();
        let (frame, _) = read(fits(16, &[2, 1], &signed)).unwrap();
        assert_eq!(&*frame.pixels, &[0, 65535]);
        let long = [0_i32, 1 << 30].map(i32::to_be_bytes).concat();
        let (frame, _) = read(fits(32, &[2, 1], &long)).unwrap();
        assert_eq!(&*frame.pixels, &[0, 65535]);
    }

    #[test]
    fn a_colour_picture_gives_its_green_plane() {
        let file = fits(8, &[2, 1, 3], &[9, 9, 10, 20, 7, 7]);
        let (frame, _) = read(file).unwrap();
        assert_eq!(&*frame.pixels, &[0, 65535]);
        // A colour picture has no filter pattern, whatever its header kept.
        assert_eq!(frame.sensor_type, SensorType::Monochrome);
    }

    #[test]
    fn broken_and_huge_files_are_refused_before_the_pixels() {
        let huge = read(fits(-32, &[400_000, 400_000], &[])).unwrap_err();
        assert_eq!(huge.kind(), io::ErrorKind::FileTooLarge);
        let short = read(fits(-32, &[2, 2], &[0; 8])).unwrap_err();
        assert_eq!(short.kind(), io::ErrorKind::UnexpectedEof);
        for axes in [&[2, 0][..], &[2, 1, 9], &[2, 1, 1, 1]] {
            assert!(read(fits(8, axes, &[1, 2])).is_err(), "{axes:?}");
        }
        assert!(read(fits(8, &[2, 1], &[5, 5])).is_err());
        assert!(read(io::Cursor::new(b"no picture".to_vec())).is_err());
    }
}
