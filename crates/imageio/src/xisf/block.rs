// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! XISF data block codecs and checksums.

use super::{CHUNK, MAX_IMAGE_BYTES, XisfChecksum, XisfCompression, XisfWriteOptions, invalid};
use ferrosky_core::frame::{FramePool, Pixels};
use flate2::{Compression, bufread::ZlibDecoder, write::ZlibEncoder};
use lz4::block::CompressionMode;
use sha2::digest::DynDigest;
use sha2::{Digest, Sha256, Sha512};
use std::io::{self, BufReader, Read, Seek, SeekFrom, Write};

const MAX_SUBBLOCKS: usize = 16_384;
const HEX: &[u8; 16] = b"0123456789abcdef";

impl XisfCompression {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::None => "",
            Self::Zlib => "zlib",
            Self::Lz4 => "lz4",
            Self::Lz4Hc => "lz4hc",
            Self::Zstd => "zstd",
        }
    }

    pub(super) fn parse(label: &str) -> io::Result<Self> {
        match label {
            "zlib" => Ok(Self::Zlib),
            "lz4" => Ok(Self::Lz4),
            "lz4hc" => Ok(Self::Lz4Hc),
            "zstd" => Ok(Self::Zstd),
            _ => Err(invalid("unsupported XISF compression")),
        }
    }
}

impl XisfChecksum {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::None => "",
            Self::Sha1 => "sha-1",
            Self::Sha256 => "sha-256",
            Self::Sha512 => "sha-512",
            Self::Sha3_256 => "sha3-256",
            Self::Sha3_512 => "sha3-512",
        }
    }

    pub(super) fn parse(label: &str) -> io::Result<Self> {
        match label {
            "sha-1" | "sha1" => Ok(Self::Sha1),
            "sha-256" | "sha256" => Ok(Self::Sha256),
            "sha-512" | "sha512" => Ok(Self::Sha512),
            "sha3-256" | "sha3256" => Ok(Self::Sha3_256),
            "sha3-512" | "sha3512" => Ok(Self::Sha3_512),
            _ => Err(invalid("unsupported XISF checksum")),
        }
    }

    fn hasher(self) -> Option<Box<dyn DynDigest>> {
        Some(match self {
            Self::None => return None,
            Self::Sha1 => Box::new(sha1::Sha1::new()),
            Self::Sha256 => Box::new(Sha256::new()),
            Self::Sha512 => Box::new(Sha512::new()),
            Self::Sha3_256 => Box::new(sha3::Sha3_256::new()),
            Self::Sha3_512 => Box::new(sha3::Sha3_512::new()),
        })
    }
}

pub(super) fn hex(bytes: &[u8]) -> String {
    let mut result = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        result.push(char::from(HEX[usize::from(byte >> 4)]));
        result.push(char::from(HEX[usize::from(byte & 15)]));
    }
    result
}

pub(super) fn parse_hex(value: &str) -> io::Result<Vec<u8>> {
    let (pairs, tail) = value.as_bytes().as_chunks::<2>();
    if !tail.is_empty() {
        return Err(invalid("odd XISF hex length"));
    }
    pairs
        .iter()
        .map(|&[high, low]| {
            let digit = |byte| {
                char::from(byte)
                    .to_digit(16)
                    .map(|n| n as u8)
                    .ok_or_else(|| invalid("invalid XISF hex value"))
            };
            Ok(digit(high)? << 4 | digit(low)?)
        })
        .collect()
}

/// Serialized and decoded lengths for one contiguous compression chunk.
#[derive(Clone, Copy)]
pub(super) struct Subblock {
    pub(super) stored: usize,
    pub(super) decoded: usize,
}

pub(super) struct Encoded {
    pub(super) stored: usize,
    pub(super) blocks: Vec<Subblock>,
    pub(super) checksum: Option<String>,
}

pub(super) struct Block {
    pub(super) compression: XisfCompression,
    pub(super) shuffled: bool,
    pub(super) big_endian: bool,
    pub(super) decoded: Option<usize>,
    pub(super) checksum: Option<(XisfChecksum, Vec<u8>)>,
    pub(super) blocks: Vec<Subblock>,
}

impl Block {
    pub(super) fn subblocks(value: Option<&str>) -> io::Result<Vec<Subblock>> {
        let Some(value) = value else {
            return Ok(Vec::new());
        };
        value
            .split(':')
            .enumerate()
            .map(|(idx, pair)| {
                if idx >= MAX_SUBBLOCKS {
                    return Err(invalid("too many XISF compression subblocks"));
                }
                let (stored, decoded) = pair
                    .split_once(',')
                    .ok_or_else(|| invalid("invalid XISF subblock lengths"))?;
                let parse = |number: &str| number.parse::<usize>().map_err(io::Error::other);
                Ok(Subblock {
                    stored: parse(stored)?,
                    decoded: parse(decoded)?,
                })
            })
            .collect()
    }

    fn validated_blocks(&self, stored: usize, decoded: usize) -> io::Result<Vec<Subblock>> {
        if !(1..=MAX_IMAGE_BYTES.saturating_mul(2)).contains(&stored)
            || self.decoded.is_some_and(|declared| declared != decoded)
            || (self.compression == XisfCompression::None
                && (!self.blocks.is_empty() || stored != decoded))
        {
            return Err(invalid("XISF block length does not match geometry"));
        }
        if self.blocks.is_empty() {
            return Ok(vec![Subblock { stored, decoded }]);
        }
        let mut remaining = (stored, decoded);
        for block in &self.blocks {
            if block.stored == 0
                || block.decoded == 0
                || block.stored > remaining.0
                || block.decoded > remaining.1
            {
                return Err(invalid("invalid XISF subblock bounds"));
            }
            remaining.0 -= block.stored;
            remaining.1 -= block.decoded;
        }
        if remaining != (0, 0) {
            return Err(invalid("XISF subblock sizes do not cover the image"));
        }
        Ok(self.blocks.clone())
    }
}

pub(super) fn encode(
    mut output: impl Write,
    pixels: &[u16],
    options: XisfWriteOptions,
) -> io::Result<Encoded> {
    let mut result = Encoded {
        stored: 0,
        blocks: Vec::new(),
        checksum: None,
    };
    let mut hasher = options.checksum.hasher();
    let mut raw = Vec::with_capacity(CHUNK);
    let compressed = options.compression != XisfCompression::None;
    let size = pixels.len() * 2;
    for offset in (0..size).step_by(CHUNK) {
        raw.clear();
        let end = (offset + CHUNK).min(size);
        if compressed && options.shuffle {
            let split = end.min(pixels.len());
            if offset < split {
                raw.extend(
                    pixels[offset..split]
                        .iter()
                        .map(|pixel| pixel.to_le_bytes()[0]),
                );
            }
            if end > pixels.len() {
                let first = offset.saturating_sub(pixels.len());
                raw.extend(
                    pixels[first..end - pixels.len()]
                        .iter()
                        .map(|pixel| pixel.to_le_bytes()[1]),
                );
            }
        } else {
            raw.extend(
                pixels[offset / 2..end / 2]
                    .iter()
                    .flat_map(|pixel| pixel.to_le_bytes()),
            );
        }
        let encoded = if compressed {
            compress(&raw, options.compression)?
        } else {
            Vec::new()
        };
        let bytes = if compressed && encoded.len() < raw.len() {
            &encoded
        } else {
            &raw
        };
        output.write_all(bytes)?;
        if let Some(digest) = &mut hasher {
            digest.update(bytes);
        }
        if compressed {
            result.blocks.push(Subblock {
                stored: bytes.len(),
                decoded: raw.len(),
            });
        }
        result.stored += bytes.len();
    }
    result.checksum = hasher.map(|digest| hex(&digest.finalize()));
    Ok(result)
}

fn compress(bytes: &[u8], compression: XisfCompression) -> io::Result<Vec<u8>> {
    match compression {
        XisfCompression::None => Err(invalid("missing XISF compressor")),
        XisfCompression::Zlib => {
            let mut writer = ZlibEncoder::new(Vec::new(), Compression::fast());
            writer.write_all(bytes)?;
            writer.finish()
        }
        XisfCompression::Lz4 => lz4::block::compress(bytes, None, false),
        XisfCompression::Lz4Hc => {
            lz4::block::compress(bytes, Some(CompressionMode::HIGHCOMPRESSION(9)), false)
        }
        XisfCompression::Zstd => zstd::bulk::compress(bytes, 3),
    }
}

fn verify(
    source: &mut (impl Read + Seek),
    stored: usize,
    algorithm: XisfChecksum,
    expected: &[u8],
) -> io::Result<()> {
    let mut hasher = algorithm
        .hasher()
        .ok_or_else(|| invalid("missing XISF checksum algorithm"))?;
    if expected.len() != hasher.output_size() {
        return Err(invalid("invalid XISF checksum length"));
    }
    let offset = source.stream_position()?;
    let mut scratch = vec![0; CHUNK.min(stored)];
    let mut left = stored;
    while left != 0 {
        let len = left.min(scratch.len());
        source.read_exact(&mut scratch[..len])?;
        hasher.update(&scratch[..len]);
        left -= len;
    }
    if hasher.finalize().as_ref() != expected {
        return Err(invalid("XISF attachment checksum mismatch"));
    }
    source.seek(SeekFrom::Start(offset))?;
    Ok(())
}

struct Samples<'a> {
    pixels: &'a mut [u16],
    offset: usize,
    shuffle: bool,
    big_endian: bool,
}

impl Samples<'_> {
    fn copy(&mut self, bytes: &[u8]) {
        if !self.shuffle && (self.offset | bytes.len()).is_multiple_of(2) {
            let first = self.offset / 2;
            let pairs = bytes.as_chunks::<2>().0;
            for (sample, &pair) in self.pixels[first..].iter_mut().zip(pairs) {
                *sample = if self.big_endian {
                    u16::from_be_bytes(pair)
                } else {
                    u16::from_le_bytes(pair)
                };
            }
            self.offset += bytes.len();
            return;
        }
        let count = self.pixels.len();
        for &byte in bytes {
            let (sample, last) = if self.shuffle {
                (self.offset % count, self.offset >= count)
            } else {
                (self.offset / 2, !self.offset.is_multiple_of(2))
            };
            let pixel = &mut self.pixels[sample];
            if last ^ self.big_endian {
                *pixel = (*pixel & 0x00ff) | (u16::from(byte) << 8);
            } else {
                *pixel = (*pixel & 0xff00) | u16::from(byte);
            }
            self.offset += 1;
        }
    }

    fn read(
        &mut self,
        input: &mut impl Read,
        mut length: usize,
        scratch: &mut [u8],
    ) -> io::Result<()> {
        while length != 0 {
            let size = length.min(scratch.len());
            input.read_exact(&mut scratch[..size])?;
            self.copy(&scratch[..size]);
            length -= size;
        }
        Ok(())
    }
}

pub(super) fn decode(
    mut source: impl Read + Seek,
    stored: usize,
    decoded: usize,
    block: &Block,
    pool: &FramePool,
) -> io::Result<Pixels> {
    let chunks = block.validated_blocks(stored, decoded)?;
    if let Some((algorithm, expected)) = &block.checksum {
        verify(&mut source, stored, *algorithm, expected)?;
    }
    let mut pixels = pool.acquire(decoded / 2);
    let mut samples = Samples {
        pixels: pixels.as_mut_slice(),
        offset: 0,
        shuffle: block.shuffled,
        big_endian: block.big_endian,
    };
    let mut scratch = vec![0; CHUNK.min(decoded)];
    for chunk in chunks {
        decode_chunk(
            &mut source,
            chunk,
            block.compression,
            &mut samples,
            &mut scratch,
        )?;
    }
    Ok(pixels.freeze())
}

fn decode_chunk(
    source: &mut impl Read,
    chunk: Subblock,
    compression: XisfCompression,
    samples: &mut Samples<'_>,
    scratch: &mut [u8],
) -> io::Result<()> {
    if chunk.stored == chunk.decoded || compression == XisfCompression::None {
        return samples.read(source, chunk.decoded, scratch);
    }
    let input = source.take(chunk.stored as u64);
    match compression {
        XisfCompression::None => unreachable!("uncompressed data was handled above"),
        XisfCompression::Zlib => {
            let mut codec = ZlibDecoder::new(BufReader::new(input));
            samples.read(&mut codec, chunk.decoded, scratch)?;
            if codec.read(&mut [0; 1])? != 0 || codec.total_in() != chunk.stored as u64 {
                return Err(invalid("invalid XISF zlib block length"));
            }
        }
        XisfCompression::Lz4 | XisfCompression::Lz4Hc => {
            let mut bytes = vec![0; chunk.stored];
            let mut input = input;
            input.read_exact(&mut bytes)?;
            let size = i32::try_from(chunk.decoded).map_err(io::Error::other)?;
            let raw = lz4::block::decompress(&bytes, Some(size))?;
            if raw.len() != chunk.decoded {
                return Err(invalid("invalid XISF LZ4 block length"));
            }
            samples.copy(&raw);
        }
        XisfCompression::Zstd => {
            let mut codec = zstd::stream::read::Decoder::new(input)?;
            codec.window_log_max(27)?;
            samples.read(&mut codec, chunk.decoded, scratch)?;
            if codec.read(&mut [0; 1])? != 0 {
                return Err(invalid("invalid XISF Zstandard block length"));
            }
            let input = codec.finish();
            if !input.buffer().is_empty() || input.get_ref().limit() != 0 {
                return Err(invalid("trailing XISF Zstandard bytes"));
            }
        }
    }
    Ok(())
}
