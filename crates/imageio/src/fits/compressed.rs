// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Unsigned 16-bit FITS image tiles in a binary-table extension.
//!
//! Format reference: FITS tiled image compression convention 2.3,
//! <https://fits.gsfc.nasa.gov/registry/tilecompression/tilecompression2.3.pdf>.

use super::header::{Card, CardValue, encode_header, fits_header_cards};
use super::reader::{bad, decode_pixels, find, num, raw_frame, read_header};
use super::{BLOCK, FitsWriteOptions, rice};
use ferrosky_core::frame::{FramePool, RawFrame};
use ferrosky_core::meta::ImageMetadata;
use flate2::{Compression, bufread::GzDecoder, write::GzEncoder};
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;

/// Most pixels of a FITS image that is read or written.
pub(super) const MAX_IMAGE_PIXELS: usize = 256 * 1024 * 1024;
const MAX_TILE_PIXELS: usize = 32 * 1024 * 1024;
const MAX_TILES: usize = 1 << 20;
const TARGET_TILE_BYTES: usize = 256 * 1024;

/// Lossless FITS tile compression for unsigned 16-bit frames.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FitsCompression {
    /// Rice differential encoding (`RICE_1`).
    Rice,
    /// GZIP encoding (`GZIP_1`).
    Gzip,
}

/// Write a tiled FITS image atomically and return its size in bytes.
pub fn write_compressed_fits(
    path: &Path,
    frame: &RawFrame,
    meta: &ImageMetadata,
    compression: FitsCompression,
    options: &FitsWriteOptions,
) -> io::Result<u64> {
    crate::write_atomic(path, options.sync, |file| {
        write_image(&mut BufWriter::new(file), frame, meta, compression)
    })
}

fn card(key: &str, value: CardValue) -> Card {
    Card {
        key: key.to_owned(),
        value,
        comment: String::new(),
    }
}

fn int(key: &str, value: i64) -> Card {
    card(key, CardValue::Int(value))
}

fn string(key: &str, value: &str) -> Card {
    card(key, CardValue::Str(value.to_owned()))
}

fn extension_header(
    frame: &RawFrame,
    meta: &ImageMetadata,
    tile_rows: i64,
    rows: i64,
    compression: FitsCompression,
) -> Vec<Card> {
    let mut cards = vec![
        string("XTENSION", "BINTABLE"),
        int("BITPIX", 8),
        int("NAXIS", 2),
        int("NAXIS1", 8),
        int("NAXIS2", rows),
        int("PCOUNT", 0),
        int("GCOUNT", 1),
        int("TFIELDS", 1),
        string("TTYPE1", "COMPRESSED_DATA"),
        string("TFORM1", "1PB"),
        card("ZIMAGE", CardValue::Bool(true)),
        string("ZTENSION", "IMAGE"),
        int("ZBITPIX", 16),
        int("ZNAXIS", 2),
        int("ZNAXIS1", i64::from(frame.width)),
        int("ZNAXIS2", i64::from(frame.height)),
        int("ZPCOUNT", 0),
        int("ZGCOUNT", 1),
        int("ZTILE1", i64::from(frame.width)),
        int("ZTILE2", tile_rows),
        string(
            "ZCMPTYPE",
            match compression {
                FitsCompression::Rice => "RICE_1",
                FitsCompression::Gzip => "GZIP_1",
            },
        ),
        string("EXTNAME", "COMPRESSED_IMAGE"),
    ];
    if compression == FitsCompression::Rice {
        cards.extend([
            string("ZNAME1", "BLOCKSIZE"),
            int("ZVAL1", i64::from(rice::BLOCK_SIZE_U8)),
            string("ZNAME2", "BYTEPIX"),
            int("ZVAL2", 2),
        ]);
    }
    for metadata in fits_header_cards(frame, meta) {
        if matches!(metadata.key.as_str(), "COMMENT" | "HISTORY" | "")
            || (!matches!(metadata.key.as_str(), "SIMPLE" | "EXTEND" | "END" | "THEAP")
                && !cards.iter().any(|entry| entry.key == metadata.key))
        {
            cards.push(metadata);
        }
    }
    cards
}

fn write_image(
    output: &mut (impl Write + Seek),
    frame: &RawFrame,
    meta: &ImageMetadata,
    compression: FitsCompression,
) -> io::Result<u64> {
    let width = frame.width as usize;
    let height = frame.height as usize;
    if width == 0
        || height == 0
        || width.checked_mul(height) != Some(frame.pixels.len())
        || frame.pixels.len() > MAX_IMAGE_PIXELS
        || width > MAX_TILE_PIXELS
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid compressed FITS dimensions",
        ));
    }
    let tile_rows = (TARGET_TILE_BYTES / (width * 2)).clamp(1, 32).min(height);
    let rows = height.div_ceil(tile_rows);
    if rows > MAX_TILES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "too many FITS tiles",
        ));
    }
    output.write_all(&encode_header(&[
        card("SIMPLE", CardValue::Bool(true)),
        int("BITPIX", 8),
        int("NAXIS", 0),
        card("EXTEND", CardValue::Bool(true)),
    ]))?;
    let header_start = output.stream_position()?;
    let mut cards = extension_header(
        frame,
        meta,
        i64::try_from(tile_rows).map_err(|_| bad("FITS tile height overflow"))?,
        i64::try_from(rows).map_err(|_| bad("FITS row count overflow"))?,
        compression,
    );
    output.write_all(&encode_header(&cards))?;
    let table_start = output.stream_position()?;
    let mut table = Vec::with_capacity(rows * 8);
    output.seek(SeekFrom::Start(table_start + rows as u64 * 8))?;
    let mut heap_size = 0_i32;
    let mut samples = Vec::new();
    let mut max_tile = 0;
    for tile in frame.pixels.chunks(width * tile_rows) {
        let encoded = match compression {
            FitsCompression::Rice => {
                samples.clear();
                samples.extend(
                    tile.iter()
                        .map(|pixel| i16::from_ne_bytes((pixel ^ 0x8000).to_ne_bytes())),
                );
                rice::encode(&samples)?
            }
            FitsCompression::Gzip => encode_gzip(tile)?,
        };
        let size = i32::try_from(encoded.len()).map_err(|_| bad("FITS tile too large"))?;
        table.extend_from_slice(&size.to_be_bytes());
        table.extend_from_slice(&heap_size.to_be_bytes());
        heap_size = heap_size
            .checked_add(size)
            .ok_or_else(|| bad("FITS heap exceeds P descriptor range"))?;
        max_tile = max_tile.max(size);
        output.write_all(&encoded)?;
    }
    let data_size =
        rows * 8 + usize::try_from(heap_size).map_err(|_| bad("invalid FITS heap size"))?;
    let padding = (BLOCK - data_size % BLOCK) % BLOCK;
    output.write_all(&[0; BLOCK][..padding])?;
    let size = output.stream_position()?;
    output.seek(SeekFrom::Start(table_start))?;
    output.write_all(&table)?;
    for entry in &mut cards {
        match entry.key.as_str() {
            "PCOUNT" => entry.value = CardValue::Int(i64::from(heap_size)),
            "TFORM1" => entry.value = CardValue::Str(format!("1PB({max_tile})")),
            _ => {}
        }
    }
    output.seek(SeekFrom::Start(header_start))?;
    output.write_all(&encode_header(&cards))?;
    output.flush()?;
    Ok(size)
}

fn encode_gzip(pixels: &[u16]) -> io::Result<Vec<u8>> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
    let mut bytes = [0; 8192];
    for chunk in pixels.chunks(bytes.len() / 2) {
        for (output, pixel) in bytes.as_chunks_mut::<2>().0.iter_mut().zip(chunk) {
            output.copy_from_slice(&(pixel ^ 0x8000).to_be_bytes());
        }
        encoder.write_all(&bytes[..chunk.len() * 2])?;
    }
    encoder.finish()
}

#[derive(Clone, Copy)]
enum Codec {
    Rice(usize),
    Gzip,
    ShuffledGzip,
}

fn nat(cards: &[Card], key: &str) -> io::Result<usize> {
    match find(cards, key) {
        Some(CardValue::Int(value)) => {
            usize::try_from(*value).map_err(|_| bad(format!("invalid {key}")))
        }
        _ => Err(bad(format!("missing {key}"))),
    }
}

fn keyword<'a>(cards: &'a [Card], key: &str) -> Option<&'a str> {
    match find(cards, key) {
        Some(CardValue::Str(value)) => Some(value.trim()),
        _ => None,
    }
}

fn rice_parameter(cards: &[Card], parameter: &str, default: usize) -> io::Result<usize> {
    for i in 1..=9 {
        if keyword(cards, &format!("ZNAME{i}")) == Some(parameter) {
            return nat(cards, &format!("ZVAL{i}"));
        }
    }
    Ok(default)
}

fn tile_codec(cards: &[Card]) -> io::Result<Codec> {
    match keyword(cards, "ZCMPTYPE") {
        Some("RICE_1") if rice_parameter(cards, "BYTEPIX", 4)? == 2 => {
            let block = rice_parameter(cards, "BLOCKSIZE", usize::from(rice::BLOCK_SIZE_U8))?;
            if block != 16 && block != usize::from(rice::BLOCK_SIZE_U8) {
                return Err(bad("unsupported FITS Rice block size"));
            }
            Ok(Codec::Rice(block))
        }
        Some("GZIP_1") => Ok(Codec::Gzip),
        Some("GZIP_2") => Ok(Codec::ShuffledGzip),
        _ => Err(bad("unsupported FITS tile compression")),
    }
}

struct Layout {
    width: usize,
    height: usize,
    tile_width: usize,
    tile_height: usize,
    rows: usize,
    row_width: usize,
    heap_offset: u64,
    heap_len: u64,
    codec: Codec,
}

impl Layout {
    fn parse(cards: &[Card]) -> io::Result<Self> {
        if keyword(cards, "XTENSION") != Some("BINTABLE")
            || find(cards, "ZIMAGE") != Some(&CardValue::Bool(true))
            || nat(cards, "BITPIX")? != 8
            || nat(cards, "NAXIS")? != 2
            || nat(cards, "ZBITPIX")? != 16
            || nat(cards, "ZNAXIS")? != 2
            || num(cards, "BZERO") != Some(32768.0)
            || num(cards, "BSCALE").unwrap_or(1.0).to_bits() != 1.0_f64.to_bits()
        {
            return Err(bad("expected a tiled unsigned 16-bit FITS image"));
        }
        let width = nat(cards, "ZNAXIS1")?;
        let height = nat(cards, "ZNAXIS2")?;
        if width == 0
            || height == 0
            || width
                .checked_mul(height)
                .is_none_or(|n| n > MAX_IMAGE_PIXELS)
        {
            return Err(bad("invalid FITS image dimensions"));
        }
        let tile_width = optional_nat(cards, "ZTILE1", width)?.min(width);
        let tile_height = optional_nat(cards, "ZTILE2", 1)?.min(height);
        if tile_width == 0 || tile_height == 0 || tile_width * tile_height > MAX_TILE_PIXELS {
            return Err(bad("invalid or unsupported FITS tile dimensions"));
        }
        let rows = width.div_ceil(tile_width) * height.div_ceil(tile_height);
        if rows > MAX_TILES {
            return Err(bad("too many FITS tiles"));
        }
        let row_width = match keyword(cards, "TFORM1").and_then(|value| value.split('(').next()) {
            Some("1PB" | "PB") => 8,
            Some("1QB" | "QB") => 16,
            _ => return Err(bad("expected a FITS variable-length byte array")),
        };
        if nat(cards, "NAXIS2")? != rows
            || nat(cards, "TFIELDS")? != 1
            || nat(cards, "NAXIS1")? != row_width
            || keyword(cards, "TTYPE1") != Some("COMPRESSED_DATA")
        {
            return Err(bad("unsupported FITS compressed image table layout"));
        }
        let table_end = rows as u64 * row_width as u64;
        let data_end = table_end
            .checked_add(nat(cards, "PCOUNT")? as u64)
            .ok_or_else(|| bad("FITS heap size overflow"))?;
        let heap_offset = optional_nat(cards, "THEAP", table_end as usize)? as u64;
        if !(table_end..=data_end).contains(&heap_offset) {
            return Err(bad("invalid FITS heap start"));
        }
        Ok(Self {
            width,
            height,
            tile_width,
            tile_height,
            rows,
            row_width,
            heap_offset,
            heap_len: data_end - heap_offset,
            codec: tile_codec(cards)?,
        })
    }

    fn tile(&self, row: usize) -> (usize, usize, usize, usize) {
        let across = self.width.div_ceil(self.tile_width);
        let x = (row % across) * self.tile_width;
        let y = (row / across) * self.tile_height;
        (
            x,
            y,
            self.tile_width.min(self.width - x),
            self.tile_height.min(self.height - y),
        )
    }

    fn descriptors(&self, source: &mut impl Read) -> io::Result<Vec<(usize, u64)>> {
        let mut descriptors = Vec::with_capacity(self.rows);
        for row in 0..self.rows {
            let (_, _, width, height) = self.tile(row);
            let (len, offset) = descriptor(source, self.row_width)?;
            if len == 0
                || len > (width * height * 4 + 65536) as u64
                || offset > self.heap_len
                || len > self.heap_len - offset
            {
                return Err(bad("invalid FITS tile byte range"));
            }
            descriptors.push((len as usize, offset));
        }
        Ok(descriptors)
    }
}

fn optional_nat(cards: &[Card], keyword: &str, default: usize) -> io::Result<usize> {
    if find(cards, keyword).is_some() {
        nat(cards, keyword)
    } else {
        Ok(default)
    }
}

fn descriptor(source: &mut impl Read, width: usize) -> io::Result<(u64, u64)> {
    let mut bytes = [0; 16];
    source.read_exact(&mut bytes[..width])?;
    let (len, offset) = if width == 8 {
        let [len, offset, ..] = bytes.as_chunks::<4>().0 else {
            return Err(bad("invalid FITS P descriptor"));
        };
        (
            i64::from(i32::from_be_bytes(*len)),
            i64::from(i32::from_be_bytes(*offset)),
        )
    } else {
        let [len, offset] = bytes.as_chunks::<8>().0 else {
            return Err(bad("invalid FITS Q descriptor"));
        };
        (i64::from_be_bytes(*len), i64::from_be_bytes(*offset))
    };
    Ok((
        u64::try_from(len).map_err(|_| bad("negative FITS tile length"))?,
        u64::try_from(offset).map_err(|_| bad("negative FITS tile offset"))?,
    ))
}

pub(super) fn read(
    source: &mut (impl Read + Seek),
    pool: &FramePool,
) -> io::Result<(RawFrame, Vec<Card>)> {
    let cards = read_header(source)?;
    let layout = Layout::parse(&cards)?;
    let table = source.stream_position()?;
    let length = source.seek(SeekFrom::End(0))?;
    let heap = table
        .checked_add(layout.heap_offset)
        .ok_or_else(|| bad("FITS heap offset overflow"))?;
    if heap > length || layout.heap_len > length - heap {
        return Err(bad("truncated FITS tile heap"));
    }
    source.seek(SeekFrom::Start(table))?;
    let descriptors = layout.descriptors(source)?;

    let mut pixels = pool.acquire(layout.width * layout.height);
    let mut encoded = Vec::new();
    let mut scratch = Vec::new();
    let mut tile = Vec::new();
    let mut samples = Vec::new();
    for (row, (len, offset)) in descriptors.into_iter().enumerate() {
        let (x, y, width, height) = layout.tile(row);
        source.seek(SeekFrom::Start(heap + offset))?;
        encoded.resize(len, 0);
        source.read_exact(&mut encoded)?;
        tile.resize(width * height, 0);
        match layout.codec {
            Codec::Rice(block) => {
                samples.resize(tile.len(), 0);
                rice::decode(&encoded, &mut samples, block)?;
                for (pixel, sample) in tile.iter_mut().zip(&samples) {
                    *pixel = u16::from_ne_bytes(sample.to_ne_bytes()) ^ 0x8000;
                }
            }
            Codec::Gzip | Codec::ShuffledGzip => {
                scratch.resize(tile.len() * 2, 0);
                let mut decoder = GzDecoder::new(encoded.as_slice());
                decoder.read_exact(&mut scratch)?;
                if decoder.read(&mut [0])? != 0 || !decoder.into_inner().is_empty() {
                    return Err(bad("excess FITS tile data"));
                }
                if matches!(layout.codec, Codec::ShuffledGzip) {
                    let (high, low) = scratch.split_at(tile.len());
                    for ((pixel, hi), lo) in tile.iter_mut().zip(high).zip(low) {
                        *pixel = u16::from_be_bytes([*hi, *lo]) ^ 0x8000;
                    }
                } else {
                    decode_pixels(&scratch, &mut tile);
                }
            }
        }
        for (dy, scanline) in tile.chunks_exact(width).enumerate() {
            let dst = (y + dy) * layout.width + x;
            pixels.as_mut_slice()[dst..dst + width].copy_from_slice(scanline);
        }
    }
    Ok((
        raw_frame(
            layout.width as u32,
            layout.height as u32,
            pixels.freeze(),
            &cards,
        ),
        cards,
    ))
}
