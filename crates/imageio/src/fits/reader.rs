// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! FITS reader for the files this crate writes (and compatible 16-bit unsigned images).

#![allow(
    clippy::float_cmp,
    clippy::enum_glob_use,
    clippy::cast_sign_loss,
    clippy::chunks_exact_to_as_chunks
)]

use super::header::{Card, CardValue, parse_card};
use super::{BLOCK, CARD_LEN};
use ferrosky_core::frame::{FramePool, Pixels, RawFrame, SensorType};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;
use std::time::Duration;

const CHUNK: usize = 1 << 20;

pub(super) fn bad(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.into())
}

pub(super) fn find<'a>(cards: &'a [Card], key: &str) -> Option<&'a CardValue> {
    cards.iter().find(|c| c.key == key).map(|c| &c.value)
}

pub(super) fn num(cards: &[Card], key: &str) -> Option<f64> {
    match find(cards, key)? {
        CardValue::Int(i) => Some(*i as f64),
        CardValue::Float(f) => Some(*f),
        _ => None,
    }
}

fn dim(cards: &[Card], key: &str) -> io::Result<u32> {
    match find(cards, key) {
        Some(CardValue::Int(i)) => u32::try_from(*i).map_err(|_| bad(format!("bad {key}"))),
        _ => Err(bad(format!("missing {key}"))),
    }
}

fn sensor(name: &str) -> Option<SensorType> {
    use SensorType::*;
    Some(match name {
        "RGGB" => Rggb,
        "CMYG" => Cmyg,
        "CMYG2" => Cmyg2,
        "LRGB" => Lrgb,
        "BGGR" => Bggr,
        "GBRG" => Gbrg,
        "GRBG" => Grbg,
        "GRGB" => Grgb,
        "GBGR" => Gbgr,
        "RGBG" => Rgbg,
        "BGRG" => Bgrg,
        _ => return None,
    })
}

/// Read the cards of one FITS header, up to its `END`.
pub fn read_header(r: &mut impl Read) -> io::Result<Vec<Card>> {
    let mut cards = Vec::new();
    let mut block = [0u8; BLOCK];
    for _ in 0..=100_000 / (BLOCK / CARD_LEN) {
        r.read_exact(&mut block)?;
        for line in block.chunks_exact(CARD_LEN) {
            if line.starts_with(b"END     ") {
                return Ok(cards);
            }
            if let Some(c) = parse_card(line) {
                cards.push(c);
            }
        }
    }
    Err(bad("FITS header too long"))
}

/// Read a 2-D unsigned 16-bit FITS file into a pooled frame, returning the image header cards.
/// Sensor type, Bayer offsets, start time and exposure are recovered from the header when present.
pub fn read_fits(path: &Path, pool: &FramePool) -> io::Result<(RawFrame, Vec<Card>)> {
    read_fits_from(File::open(path)?, pool)
}

/// Read a FITS image from an already-open seekable source without copying the entire file.
pub fn read_fits_from(
    mut source: impl Read + Seek,
    pool: &FramePool,
) -> io::Result<(RawFrame, Vec<Card>)> {
    let cards = read_header(&mut source)?;
    if empty_primary(&cards) {
        return super::compressed::read(&mut source, pool);
    }
    let (width, height, len) = image_dimensions(&cards)?;
    let data_bytes = image_bytes(len)?;
    let image_start = source.stream_position()?;
    if source.seek(SeekFrom::End(0))?.saturating_sub(image_start) < data_bytes as u64 {
        return Err(truncated_image());
    }
    source.seek(SeekFrom::Start(image_start))?;
    let mut pixels = pool.acquire(len);
    let mut buf = vec![0u8; CHUNK.min(data_bytes)];
    for part in pixels.as_mut_slice().chunks_mut(CHUNK / 2) {
        let bytes = &mut buf[..part.len() * 2];
        source.read_exact(bytes)?;
        decode_pixels(bytes, part);
    }
    let frame = raw_frame(width, height, pixels.freeze(), &cards);
    Ok((frame, cards))
}

/// Read an in-memory 2-D unsigned 16-bit FITS image directly into a pooled frame.
///
/// The input must contain the complete primary header and image data. The declared dimensions
/// are checked against the available data before acquiring the frame buffer.
pub fn read_fits_bytes(mut bytes: &[u8], pool: &FramePool) -> io::Result<(RawFrame, Vec<Card>)> {
    let cards = read_header(&mut bytes)?;
    if empty_primary(&cards) {
        return super::compressed::read(&mut io::Cursor::new(bytes), pool);
    }
    let (width, height, len) = image_dimensions(&cards)?;
    let data = bytes.get(..image_bytes(len)?).ok_or_else(truncated_image)?;
    let mut pixels = pool.acquire(len);
    decode_pixels(data, pixels.as_mut_slice());
    let frame = raw_frame(width, height, pixels.freeze(), &cards);
    Ok((frame, cards))
}

fn empty_primary(cards: &[Card]) -> bool {
    find(cards, "SIMPLE") == Some(&CardValue::Bool(true))
        && find(cards, "NAXIS") == Some(&CardValue::Int(0))
}

fn image_dimensions(cards: &[Card]) -> io::Result<(u32, u32, usize)> {
    if find(cards, "SIMPLE") != Some(&CardValue::Bool(true)) {
        return Err(bad("not a FITS file"));
    }
    if find(cards, "BITPIX") != Some(&CardValue::Int(16)) {
        return Err(bad("only BITPIX=16 supported"));
    }
    if find(cards, "NAXIS") != Some(&CardValue::Int(2)) {
        return Err(bad("only 2-D images supported"));
    }
    if num(cards, "BZERO") != Some(32768.0) || num(cards, "BSCALE").unwrap_or(1.0) != 1.0 {
        return Err(bad(
            "only unsigned 16-bit (BZERO=32768, BSCALE=1) supported",
        ));
    }
    let (width, height) = (dim(cards, "NAXIS1")?, dim(cards, "NAXIS2")?);
    let len = (width as usize)
        .checked_mul(height as usize)
        .ok_or_else(|| bad("image too large"))?;
    if len == 0 {
        return Err(bad("empty FITS image"));
    }

    Ok((width, height, len))
}

fn image_bytes(len: usize) -> io::Result<usize> {
    len.checked_mul(2).ok_or_else(|| bad("image too large"))
}

fn truncated_image() -> io::Error {
    io::Error::new(io::ErrorKind::UnexpectedEof, "truncated FITS image data")
}

pub(super) fn decode_pixels(bytes: &[u8], output: &mut [u16]) {
    for (pixel, bytes) in output.iter_mut().zip(bytes.as_chunks::<2>().0) {
        *pixel = u16::from_be_bytes(*bytes) ^ 0x8000;
    }
}

/// Apply acquisition metadata from FITS keywords to decoded unsigned pixels.
pub(crate) fn raw_frame(width: u32, height: u32, pixels: Pixels, cards: &[Card]) -> RawFrame {
    let bit_depth = match find(cards, "BITDEPTH") {
        Some(CardValue::Int(i)) if (1..=16).contains(i) => *i as u8,
        _ => 16,
    };
    let sensor_type = match find(cards, "BAYERPAT") {
        Some(CardValue::Str(s)) => sensor(s.trim()).unwrap_or(SensorType::Monochrome),
        _ => SensorType::Monochrome,
    };
    let off = |k| match find(cards, k) {
        Some(CardValue::Int(i)) => u8::try_from(*i).unwrap_or(0),
        _ => 0,
    };
    let exposure_start = match find(cards, "DATE-OBS") {
        Some(CardValue::Str(s)) => s
            .parse::<jiff::Timestamp>()
            .ok()
            .or_else(|| {
                s.parse::<jiff::civil::DateTime>()
                    .ok()?
                    .to_zoned_datetime(jiff::tz::TimeZone::UTC)
                    .ok()
                    .map(|z| z.timestamp())
            })
            .unwrap_or(jiff::Timestamp::UNIX_EPOCH),
        _ => jiff::Timestamp::UNIX_EPOCH,
    };
    let exposure_duration = num(cards, "EXPTIME")
        .and_then(|seconds| Duration::try_from_secs_f64(seconds).ok())
        .unwrap_or(Duration::ZERO);

    RawFrame {
        width,
        height,
        bit_depth,
        pixels,
        sensor_type,
        bayer_offset: (off("XBAYROFF"), off("YBAYROFF")),
        exposure_start,
        exposure_duration,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(width: u32, height: u32) -> Vec<u8> {
        let lines = [
            "SIMPLE  = T".to_owned(),
            "BITPIX  = 16".to_owned(),
            "NAXIS   = 2".to_owned(),
            format!("NAXIS1  = {width}"),
            format!("NAXIS2  = {height}"),
            "BZERO   = 32768".to_owned(),
            "END".to_owned(),
        ];
        let mut data = vec![b' '; BLOCK];
        for (card, line) in data.chunks_exact_mut(CARD_LEN).zip(lines) {
            card[..line.len()].copy_from_slice(line.as_bytes());
        }
        data
    }

    #[test]
    fn readers_reject_invalid_dimensions_before_pool_allocation() {
        let pool = FramePool::new(1);
        for (width, height) in [(1_000_000, 1_000_000), (u32::MAX, u32::MAX), (0, 1)] {
            let bytes = header(width, height);
            assert!(read_fits_bytes(&bytes, &pool).is_err());
            assert!(read_fits_from(io::Cursor::new(bytes), &pool).is_err());
            assert_eq!(pool.allocations(), 0);
        }
    }

    #[test]
    fn slice_reader_decodes_unsigned_pixels_into_the_pool() {
        let pool = FramePool::new(1);
        let mut bytes = header(2, 1);
        bytes.extend_from_slice(&[0x80, 0x00, 0x7f, 0xff]);
        let (frame, _) = read_fits_bytes(&bytes, &pool).unwrap();
        assert_eq!((frame.width, frame.height), (2, 1));
        assert_eq!(&*frame.pixels, &[0, u16::MAX]);
        assert_eq!(pool.allocations(), 1);
    }
}
