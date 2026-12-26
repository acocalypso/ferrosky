// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Single-channel unsigned 16-bit TIFF with optional Bayer and exposure metadata.

use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::time::Duration;

use ::tiff::decoder::{ChunkType, Decoder, DecodingBuffer, Limits};
use ::tiff::encoder::{TiffEncoder, colortype::Gray16};
use ::tiff::tags::{SampleFormat, Tag};
use ::tiff::{ColorType, TiffError};
use ferrosky_core::frame::{FramePool, RawFrame, SensorType};
use jiff::Timestamp;

const DESCRIPTION: &str = "Ferrosky RawFrame 1";
const MAX_IMAGE_BYTES: usize = 512 * 1024 * 1024;
const CFA_DIMENSIONS: Tag = Tag::Unknown(33421);
const CFA_PATTERN: Tag = Tag::Unknown(33422);
const BAYER_LAYOUTS: [(SensorType, [u8; 4]); 8] = [
    (SensorType::Rggb, [0, 1, 1, 2]),
    (SensorType::Bggr, [2, 1, 1, 0]),
    (SensorType::Gbrg, [1, 2, 0, 1]),
    (SensorType::Grbg, [1, 0, 2, 1]),
    (SensorType::Grgb, [1, 0, 1, 2]),
    (SensorType::Gbgr, [1, 2, 1, 0]),
    (SensorType::Rgbg, [0, 1, 2, 1]),
    (SensorType::Bgrg, [2, 1, 0, 1]),
];
const SENSOR_TYPES: [SensorType; 13] = [
    SensorType::Monochrome,
    SensorType::Color,
    SensorType::Rggb,
    SensorType::Cmyg,
    SensorType::Cmyg2,
    SensorType::Lrgb,
    SensorType::Bggr,
    SensorType::Gbrg,
    SensorType::Grbg,
    SensorType::Grgb,
    SensorType::Gbgr,
    SensorType::Rgbg,
    SensorType::Bgrg,
];

/// Reads the first unsigned 16-bit grayscale raster into a pooled frame.
pub fn read_tiff(path: &Path, pool: &FramePool) -> io::Result<RawFrame> {
    read_tiff_from(BufReader::new(File::open(path)?), pool)
}

/// Reads an unsigned 16-bit grayscale raster from a seekable source.
///
/// Bayer metadata written by Ferrosky, or recognized 2×2 CFA tags, identifies raw mosaics
/// stored as grayscale TIFFs.
/// Ordinary grayscale TIFFs retain the stored sample order and default to monochrome.
pub fn read_tiff_from(mut reader: impl Read + Seek, pool: &FramePool) -> io::Result<RawFrame> {
    let start = reader.stream_position()?;
    let input_len = reader.seek(SeekFrom::End(0))?;
    reader.seek(SeekFrom::Start(start))?;
    let mut limits = Limits::default();
    limits.decoding_buffer_size = MAX_IMAGE_BYTES;
    let mut decoder = Decoder::new(reader)
        .map_err(decode_error)?
        .with_limits(limits);
    let (width, height) = decoder.dimensions().map_err(decode_error)?;
    let bytes = image_bytes(width, height)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "unsupported TIFF dimensions"))?;
    let layout = decoder.image_buffer_layout().map_err(decode_error)?;
    if decoder.colortype().map_err(decode_error)? != ColorType::Gray(16)
        || layout.sample_format != SampleFormat::Uint
        || layout.planes != 1
        || layout.complete_len != bytes
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "expected unsigned 16-bit grayscale TIFF samples",
        ));
    }
    check_chunk_ranges(&mut decoder, input_len)?;

    let mut metadata = FrameMetadata {
        sensor_type: read_cfa(&mut decoder).unwrap_or(SensorType::Monochrome),
        ..FrameMetadata::default()
    };
    if let Ok(description) = decoder.get_tag_ascii_string(Tag::ImageDescription) {
        metadata.read_description(&description);
    }
    let mut pixels = pool.acquire(bytes / size_of::<u16>());
    let mut native = DecodingBuffer::U16(pixels.as_mut_slice());
    decoder
        .read_image_bytes(native.as_bytes_mut())
        .map_err(decode_error)?;
    Ok(RawFrame {
        width,
        height,
        bit_depth: metadata.bit_depth,
        pixels: pixels.freeze(),
        sensor_type: metadata.sensor_type,
        bayer_offset: metadata.bayer_offset,
        exposure_start: metadata.exposure_start,
        exposure_duration: metadata.exposure_duration,
    })
}

/// Writes a TIFF to an empty seekable writer and returns its byte length.
///
/// The encoder streams strips from the original frame buffer. Bayer images remain single-channel
/// mosaics, with their raster layout in the TIFF CFA tags.
pub fn write_tiff_to(writer: &mut (impl Write + Seek), frame: &RawFrame) -> io::Result<u64> {
    let bytes = image_bytes(frame.width, frame.height).ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "unsupported TIFF dimensions")
    })?;
    if frame.pixels.len() != bytes / size_of::<u16>() || !(1..=16).contains(&frame.bit_depth) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid TIFF frame layout",
        ));
    }
    if writer.stream_position()? != 0 || writer.seek(SeekFrom::End(0))? != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "TIFF writer must be empty and at its start",
        ));
    }

    {
        let mut encoder = TiffEncoder::new(&mut *writer).map_err(encode_error)?;
        let mut image = encoder
            .new_image::<Gray16>(frame.width, frame.height)
            .map_err(encode_error)?;
        let description = description(frame);
        image
            .encoder()
            .write_tag(Tag::ImageDescription, description.as_str())
            .map_err(encode_error)?;
        if let Some(pattern) = cfa_for_frame(frame) {
            image
                .encoder()
                .write_tag(CFA_DIMENSIONS, &[2u16, 2][..])
                .map_err(encode_error)?;
            image
                .encoder()
                .write_tag(CFA_PATTERN, &pattern[..])
                .map_err(encode_error)?;
        }
        image.write_data(&frame.pixels).map_err(encode_error)?;
    }

    writer.flush()?;
    writer.seek(SeekFrom::End(0))
}

fn image_bytes(width: u32, height: u32) -> Option<usize> {
    let bytes = usize::try_from(width)
        .ok()?
        .checked_mul(usize::try_from(height).ok()?)?
        .checked_mul(size_of::<u16>())?;
    (bytes > 0 && bytes <= MAX_IMAGE_BYTES).then_some(bytes)
}

fn check_chunk_ranges(decoder: &mut Decoder<impl Read + Seek>, input_len: u64) -> io::Result<()> {
    let (offset_tag, size_tag) = match decoder.get_chunk_type() {
        ChunkType::Strip => (Tag::StripOffsets, Tag::StripByteCounts),
        ChunkType::Tile => (Tag::TileOffsets, Tag::TileByteCounts),
    };
    let offsets = decoder.get_tag_u64_vec(offset_tag).map_err(decode_error)?;
    let sizes = decoder.get_tag_u64_vec(size_tag).map_err(decode_error)?;
    if offsets.len() != sizes.len()
        || offsets
            .into_iter()
            .zip(sizes)
            .any(|(offset, size)| offset.checked_add(size).is_none_or(|end| end > input_len))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "TIFF strip or tile extends beyond the input",
        ));
    }
    Ok(())
}

fn read_cfa(decoder: &mut Decoder<impl Read + Seek>) -> Option<SensorType> {
    let dimensions = decoder.get_tag_u16_vec(CFA_DIMENSIONS).ok()?;
    if dimensions != [2, 2] {
        return None;
    }
    // The decoder represents inline BYTE tag entries as unsigned integer values.
    let pattern = decoder.get_tag_u32_vec(CFA_PATTERN).ok()?;
    BAYER_LAYOUTS
        .iter()
        .find(|(_, layout)| layout.map(u32::from).as_slice() == pattern)
        .map(|(sensor, _)| *sensor)
}

fn cfa_for_frame(frame: &RawFrame) -> Option<[u8; 4]> {
    let (_, base) = BAYER_LAYOUTS
        .iter()
        .find(|(sensor, _)| *sensor == frame.sensor_type)?;
    let ox = usize::from(frame.bayer_offset.0 & 1);
    let oy = usize::from(frame.bayer_offset.1 & 1);
    Some(std::array::from_fn(|i| {
        let x = ((i % 2) + ox) % 2;
        let y = ((i / 2) + oy) % 2;
        base[y * 2 + x]
    }))
}

fn description(frame: &RawFrame) -> String {
    format!(
        "{DESCRIPTION}\nbitDepth={}\nsensor={}\nbayerX={}\nbayerY={}\nexposureStart={}\nexposureDuration={}:{}\n",
        frame.bit_depth,
        frame.sensor_type.ordinal(),
        frame.bayer_offset.0,
        frame.bayer_offset.1,
        frame.exposure_start,
        frame.exposure_duration.as_secs(),
        frame.exposure_duration.subsec_nanos(),
    )
}

struct FrameMetadata {
    bit_depth: u8,
    sensor_type: SensorType,
    bayer_offset: (u8, u8),
    exposure_start: Timestamp,
    exposure_duration: Duration,
}

impl Default for FrameMetadata {
    fn default() -> Self {
        Self {
            bit_depth: 16,
            sensor_type: SensorType::Monochrome,
            bayer_offset: (0, 0),
            exposure_start: Timestamp::UNIX_EPOCH,
            exposure_duration: Duration::ZERO,
        }
    }
}

impl FrameMetadata {
    fn read_description(&mut self, description: &str) {
        let mut lines = description.lines();
        if lines.next() != Some(DESCRIPTION) {
            return;
        }
        let mut sensor = None;
        let mut offset = (0, 0);
        for (key, value) in lines.filter_map(|line| line.split_once('=')) {
            match key {
                "bitDepth" => {
                    if let Ok(depth @ 1..=16) = value.parse() {
                        self.bit_depth = depth;
                    }
                }
                "sensor" => {
                    sensor = value
                        .parse::<usize>()
                        .ok()
                        .and_then(|index| SENSOR_TYPES.get(index))
                        .copied();
                }
                "bayerX" => offset.0 = value.parse().unwrap_or(offset.0),
                "bayerY" => offset.1 = value.parse().unwrap_or(offset.1),
                "exposureStart" => {
                    self.exposure_start = value.parse().unwrap_or(self.exposure_start);
                }
                "exposureDuration" => {
                    self.exposure_duration = duration(value).unwrap_or(self.exposure_duration);
                }
                _ => {}
            }
        }
        if let Some(sensor) = sensor {
            self.sensor_type = sensor;
            self.bayer_offset = offset;
        }
    }
}

fn duration(value: &str) -> Option<Duration> {
    let (seconds, nanos) = value.split_once(':')?;
    let seconds = seconds.parse().ok()?;
    let nanos = nanos.parse().ok()?;
    (nanos < 1_000_000_000).then(|| Duration::new(seconds, nanos))
}

fn decode_error(error: TiffError) -> io::Error {
    match error {
        TiffError::IoError(error) => error,
        error => io::Error::new(io::ErrorKind::InvalidData, error),
    }
}

fn encode_error(error: TiffError) -> io::Error {
    match error {
        TiffError::IoError(error) => error,
        error => io::Error::other(error),
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use ::tiff::encoder::{Compression, DeflateLevel};
    use ferrosky_core::frame::Pixels;

    use super::*;

    const SAMPLES: [u16; 4] = [0, 4095, 0x1234, 65535];

    // A classic, big-endian TIFF constructed independently of the encoder.
    fn foreign_tiff(sample_format: u16) -> Vec<u8> {
        let short = |value: u16| u32::from(value) << 16;
        let tags = [
            (256u16, 4u16, 2u32),           // ImageWidth
            (257, 4, 2),                    // ImageLength
            (258, 3, short(16)),            // BitsPerSample
            (259, 3, short(1)),             // Compression: none
            (262, 3, short(1)),             // PhotometricInterpretation: BlackIsZero
            (273, 4, 8 + 2 + 10 * 12 + 4),  // StripOffsets
            (277, 3, short(1)),             // SamplesPerPixel
            (278, 4, 2),                    // RowsPerStrip
            (279, 4, 8),                    // StripByteCounts
            (339, 3, short(sample_format)), // SampleFormat
        ];
        let mut bytes = b"MM\0*\0\0\0\x08".to_vec();
        bytes.extend_from_slice(&10u16.to_be_bytes());
        for (tag, ty, value) in tags {
            bytes.extend_from_slice(&tag.to_be_bytes());
            bytes.extend_from_slice(&ty.to_be_bytes());
            bytes.extend_from_slice(&1u32.to_be_bytes());
            bytes.extend_from_slice(&value.to_be_bytes());
        }
        bytes.extend_from_slice(&[0; 4]);
        bytes.extend(SAMPLES.into_iter().flat_map(u16::to_be_bytes));
        bytes
    }

    #[test]
    fn imports_big_endian_unsigned_grayscale_into_one_pool_buffer() {
        let pool = FramePool::new(1);
        let tiff = read_tiff_from(Cursor::new(foreign_tiff(1)), &pool).unwrap();
        assert_eq!((tiff.width, tiff.height), (2, 2));
        assert_eq!(&*tiff.pixels, &SAMPLES);
        assert_eq!(tiff.bit_depth, 16);
        assert_eq!(tiff.sensor_type, SensorType::Monochrome);
        assert_eq!(tiff.exposure_start, Timestamp::UNIX_EPOCH);
        assert_eq!(tiff.exposure_duration, Duration::ZERO);
        assert_eq!(pool.allocations(), 1);
        drop(tiff);
        assert_eq!(pool.idle_count(), 1);
        let error = read_tiff_from(Cursor::new(foreign_tiff(2)), &pool).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert_eq!(pool.idle_count(), 1);
    }

    #[test]
    fn imports_compressed_tiff_with_standard_cfa_tags_without_custom_metadata() {
        let pool = FramePool::new(1);
        for compression in [Compression::Lzw, Compression::Deflate(DeflateLevel::Fast)] {
            let mut storage = Cursor::new(Vec::new());
            let mut encoder = TiffEncoder::new(&mut storage)
                .unwrap()
                .with_compression(compression);
            let mut image = encoder.new_image::<Gray16>(2, 2).unwrap();
            image
                .encoder()
                .write_tag(CFA_DIMENSIONS, &[2u16, 2][..])
                .unwrap();
            image
                .encoder()
                .write_tag(CFA_PATTERN, &[1u8, 0, 1, 2][..])
                .unwrap();
            image.write_data(&SAMPLES).unwrap();

            storage.set_position(0);
            let frame = read_tiff_from(storage, &pool).unwrap();
            assert_eq!(&*frame.pixels, &SAMPLES);
            assert_eq!(frame.sensor_type, SensorType::Grgb);
            assert_eq!(frame.bayer_offset, (0, 0));
        }
        assert_eq!(pool.allocations(), 1);
    }

    #[test]
    fn raw_bayer_round_trip_preserves_metadata_and_writes_the_shifted_cfa() {
        let frame = RawFrame {
            width: 2,
            height: 2,
            bit_depth: 14,
            pixels: Pixels::from_vec(vec![0, 100, 4095, 16383]),
            sensor_type: SensorType::Grgb,
            bayer_offset: (3, 5),
            exposure_start: "2026-10-21T03:22:10.123456789Z".parse().unwrap(),
            exposure_duration: Duration::new(7, 123_456_789),
        };
        let mut storage = Cursor::new(Vec::new());
        let length = write_tiff_to(&mut storage, &frame).unwrap();
        assert_eq!(length, storage.get_ref().len() as u64);
        let mut decoder = Decoder::new(Cursor::new(storage.get_ref())).unwrap();
        assert_eq!(decoder.colortype().unwrap(), ColorType::Gray(16));
        assert_eq!(decoder.get_tag_u32_vec(CFA_PATTERN).unwrap(), [2, 1, 0, 1]);

        storage.set_position(0);
        let decoded = read_tiff_from(storage, &FramePool::new(1)).unwrap();
        assert_eq!((decoded.width, decoded.height), (frame.width, frame.height));
        assert_eq!(&*decoded.pixels, &*frame.pixels);
        assert_eq!(decoded.bit_depth, frame.bit_depth);
        assert_eq!(decoded.sensor_type, frame.sensor_type);
        assert_eq!(decoded.bayer_offset, frame.bayer_offset);
        assert_eq!(decoded.exposure_start, frame.exposure_start);
        assert_eq!(decoded.exposure_duration, frame.exposure_duration);
    }

    #[test]
    fn rejects_invalid_encoder_geometry_before_writing() {
        let mut frame = read_tiff_from(Cursor::new(foreign_tiff(1)), &FramePool::new(0)).unwrap();
        frame.width = 0;
        let mut writer = Cursor::new(Vec::new());
        assert_eq!(
            write_tiff_to(&mut writer, &frame).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        assert_eq!(writer.into_inner(), []);
    }

    #[test]
    fn honors_the_512_mib_raster_limit() {
        assert_eq!(image_bytes(16_384, 16_384), Some(MAX_IMAGE_BYTES));
        assert_eq!(image_bytes(16_384, 16_385), None);
    }

    #[test]
    fn rejects_a_truncated_strip_before_pool_allocation() {
        let pool = FramePool::new(1);
        let mut bytes = foreign_tiff(1);
        bytes.pop();
        let error = read_tiff_from(Cursor::new(bytes), &pool).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert_eq!(pool.allocations(), 0);
    }
}
