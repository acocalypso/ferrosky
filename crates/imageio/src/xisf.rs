// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! XISF 1.0 monolithic image I/O for 16-bit monochrome and Bayer captures.

mod block;
mod header;

use crate::Card;
use crate::fits::reader::raw_frame;
use ferrosky_core::frame::{FramePool, RawFrame};
use ferrosky_core::meta::ImageMetadata;
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Cursor, Read, Seek, SeekFrom, Write};
use std::path::Path;

const SIGNATURE: &[u8; 8] = b"XISF0100";
const PREAMBLE: u64 = 16;
const MAX_HEADER: usize = 16 * 1024 * 1024;
const MAX_IMAGE_BYTES: usize = 512 * 1024 * 1024;
const CHUNK: usize = 1024 * 1024;
const ALIGNMENT: usize = 4096;

/// Lossless XISF attachment encoding.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum XisfCompression {
    /// No compression.
    #[default]
    None,
    /// Deflate with a zlib header and trailer.
    Zlib,
    /// LZ4 block compression.
    Lz4,
    /// High-compression LZ4 block encoding.
    Lz4Hc,
    /// Zstandard frame compression.
    Zstd,
}

/// Checksum applied to the serialized XISF attachment.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum XisfChecksum {
    /// Omit the checksum.
    #[default]
    None,
    /// SHA-1.
    Sha1,
    /// SHA-256.
    Sha256,
    /// SHA-512.
    Sha512,
    /// SHA3-256.
    Sha3_256,
    /// SHA3-512.
    Sha3_512,
}

/// Options for a monolithic XISF capture.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct XisfWriteOptions {
    /// Image attachment compression.
    pub compression: XisfCompression,
    /// Checksum computed over stored attachment bytes.
    pub checksum: XisfChecksum,
    /// Group corresponding bytes of `UInt16` samples before compression.
    pub shuffle: bool,
    /// Synchronize the partial file before publishing it.
    pub sync: bool,
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn image_bytes(width: u32, height: u32) -> io::Result<usize> {
    (width as usize)
        .checked_mul(height as usize)
        .and_then(|samples| samples.checked_mul(2))
        .filter(|size| (2..=MAX_IMAGE_BYTES).contains(size))
        .ok_or_else(|| invalid("invalid or oversized XISF geometry"))
}

/// Read the first image and its FITS keywords from a monolithic XISF file.
pub fn read_xisf(path: &Path, pool: &FramePool) -> io::Result<(RawFrame, Vec<Card>)> {
    read_xisf_from(BufReader::new(File::open(path)?), pool)
}

/// Read the first `UInt16` image from an XISF source positioned at the start of the unit.
pub fn read_xisf_from(
    mut source: impl Read + Seek,
    pool: &FramePool,
) -> io::Result<(RawFrame, Vec<Card>)> {
    let start = source.stream_position()?;
    let mut signature = [0; 8];
    source.read_exact(&mut signature)?;
    if &signature != SIGNATURE {
        return Err(invalid("invalid XISF signature"));
    }
    let mut length = [0; 4];
    source.read_exact(&mut length)?;
    let length = u32::from_le_bytes(length) as usize;
    if !(1..=MAX_HEADER).contains(&length) {
        return Err(invalid("invalid XISF header length"));
    }
    source.read_exact(&mut [0; 4])?;
    let mut xml = vec![0; length];
    source.read_exact(&mut xml)?;
    let xml = std::str::from_utf8(&xml).map_err(io::Error::other)?;
    let header = header::parse(xml)?;
    let size = image_bytes(header.width, header.height)?;
    let pixels = match header.location {
        header::Location::Attachment {
            position,
            size: stored,
        } => {
            let file_end = source.seek(SeekFrom::End(0))?;
            let offset = start
                .checked_add(position)
                .ok_or_else(|| invalid("XISF offset overflow"))?;
            let end = offset
                .checked_add(stored as u64)
                .ok_or_else(|| invalid("XISF size overflow"))?;
            if position < PREAMBLE + length as u64 || end > file_end {
                return Err(invalid("XISF attachment is outside the data area"));
            }
            source.seek(SeekFrom::Start(offset))?;
            block::decode(source, stored, size, &header.block, pool)?
        }
        header::Location::Embedded(bytes) => {
            let stored = bytes.len();
            block::decode(Cursor::new(bytes), stored, size, &header.block, pool)?
        }
    };
    let mut frame = raw_frame(header.width, header.height, pixels, &header.cards);
    if let Some(start) = header.exposure_start {
        frame.exposure_start = start;
    }
    Ok((frame, header.cards))
}

/// Write one image atomically as a monolithic XISF file.
pub fn write_xisf(
    path: &Path,
    frame: &RawFrame,
    meta: &ImageMetadata,
    options: &XisfWriteOptions,
) -> io::Result<u64> {
    crate::write_atomic(path, options.sync, |file| {
        write_xisf_to(&mut BufWriter::new(file), frame, meta, options)
    })
}

/// Write one image at the start of a seekable XISF destination.
///
/// Pixel bytes are streamed through bounded compression chunks and the final header is
/// written after attachment size and checksum are known.
pub fn write_xisf_to(
    output: &mut (impl Write + Seek),
    frame: &RawFrame,
    meta: &ImageMetadata,
    options: &XisfWriteOptions,
) -> io::Result<u64> {
    let size = image_bytes(frame.width, frame.height)?;
    if frame.pixels.len() != size / 2 {
        return Err(invalid("XISF sample count does not match geometry"));
    }
    let cards = crate::fits_header_cards(frame, meta);
    let start_time = meta.image.exposure_start.unwrap_or(frame.exposure_start);
    let xml = header::ImageXml::new(frame, &cards, meta, start_time, *options)?;
    let start = output.stream_position()?;
    let position = xml.reserve(size)?;
    let attachment = start
        .checked_add(position)
        .ok_or_else(|| invalid("XISF offset overflow"))?;
    output.seek(SeekFrom::Start(attachment))?;
    let block = block::encode(&mut *output, &frame.pixels, *options)?;
    let xml = xml.finish(position, size, &block)?;
    if xml.len() as u64 + PREAMBLE > position || xml.len() > MAX_HEADER {
        return Err(invalid("XISF header exceeds its reserved area"));
    }
    output.seek(SeekFrom::Start(start))?;
    output.write_all(SIGNATURE)?;
    let header_size = u32::try_from(xml.len()).map_err(io::Error::other)?;
    output.write_all(&header_size.to_le_bytes())?;
    output.write_all(&[0; 4])?;
    output.write_all(xml.as_bytes())?;
    let size = position
        .checked_add(block.stored as u64)
        .ok_or_else(|| invalid("XISF size overflow"))?;
    let end = start
        .checked_add(size)
        .ok_or_else(|| invalid("XISF offset overflow"))?;
    output.seek(SeekFrom::Start(end))?;
    output.flush()?;
    Ok(size)
}
