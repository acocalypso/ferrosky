// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use ferrosky_core::frame::{FramePool, Pixels, RawFrame, SensorType};
use ferrosky_core::meta::ImageMetadata;
use ferrosky_imageio::{
    CardValue, XisfChecksum, XisfCompression, XisfWriteOptions, read_xisf, read_xisf_from,
    write_xisf, write_xisf_to,
};
use std::io::Cursor;
use std::time::Duration;

fn frame(width: u32, height: u32) -> RawFrame {
    RawFrame {
        width,
        height,
        bit_depth: 14,
        pixels: Pixels::from_vec(
            (0..width * height)
                .map(|index| (index % 7000) as u16)
                .collect(),
        ),
        sensor_type: SensorType::Rggb,
        bayer_offset: (1, 0),
        exposure_start: "2026-11-20T12:34:56.654321987Z".parse().unwrap(),
        exposure_duration: Duration::from_millis(3210),
    }
}

fn metadata() -> ImageMetadata {
    let mut meta = ImageMetadata::default();
    meta.camera.name = Some(r#"Sébastien's <"camera"> & filter"#.to_owned());
    meta
}

#[test]
fn round_trip_all_codecs_and_checksums() {
    let large = frame(1031, 1031);
    let pool = FramePool::new(1);
    let mut output = Cursor::new(Vec::new());
    for compression in [
        XisfCompression::None,
        XisfCompression::Zlib,
        XisfCompression::Lz4,
        XisfCompression::Lz4Hc,
        XisfCompression::Zstd,
    ] {
        for shuffle in [false, true] {
            for checksum in [
                XisfChecksum::None,
                XisfChecksum::Sha1,
                XisfChecksum::Sha256,
                XisfChecksum::Sha512,
                XisfChecksum::Sha3_256,
                XisfChecksum::Sha3_512,
            ] {
                // One large case per codec covers the global shuffle across multiple blocks,
                // while the matrix of small images covers headers and all checksum formats.
                let small = frame(9, 7);
                let image = if checksum == XisfChecksum::Sha1 && shuffle {
                    &large
                } else {
                    &small
                };
                output.set_position(0);
                output.get_mut().clear();
                let options = XisfWriteOptions {
                    compression,
                    checksum,
                    shuffle,
                    sync: false,
                };
                let size = write_xisf_to(&mut output, image, &metadata(), &options).unwrap();
                assert_eq!(output.get_ref().len() as u64, size);
                let (decoded, cards) =
                    read_xisf_from(Cursor::new(output.get_ref()), &pool).unwrap();
                assert_eq!(&*decoded.pixels, &*image.pixels, "{options:?}");
                assert_eq!(decoded.width, image.width);
                assert_eq!(decoded.height, image.height);
                assert_eq!(decoded.bit_depth, image.bit_depth);
                assert_eq!(decoded.sensor_type, image.sensor_type);
                assert_eq!(decoded.bayer_offset, image.bayer_offset);
                assert_eq!(decoded.exposure_start, image.exposure_start);
                assert_eq!(decoded.exposure_duration, image.exposure_duration);
                assert!(cards.iter().any(|card| {
                    card.key == "INSTRUME"
                        && card.value
                            == CardValue::Str("Sébastien's <\"camera\"> & filter".to_owned())
                }));
            }
        }
    }
}

fn fixture(xml: &str, data: &[u8]) -> Vec<u8> {
    let mut bytes = b"XISF0100".to_vec();
    bytes.extend((xml.len() as u32).to_le_bytes());
    bytes.extend([0; 4]);
    bytes.extend(xml.as_bytes());
    bytes.extend(data);
    bytes
}

#[test]
fn reads_a_big_endian_embedded_camera_image() {
    let xml = r#"
<xisf xmlns="http://www.pixinsight.com/xisf" version="1.0">
  <Image geometry="2:2:1" sampleFormat="UInt16" colorSpace="Gray" location="embedded">
    <Data encoding="hex" byteOrder="big"> 0001 0402
    fffd 0102 </Data>
    <ColorFilterArray pattern="BGGR" width="2" height="2"/>
    <Property id="Observation:Time:Start" value="2026-11-20T12:34:56Z" type="TimePoint"/>
    <Property id="Instrument:ExposureTime" value="3.21" type="Float64"/>
  </Image>
</xisf>"#;
    let (image, _) = read_xisf_from(Cursor::new(fixture(xml, &[])), &FramePool::new(1)).unwrap();
    assert_eq!(&*image.pixels, &[1, 1026, 65533, 258]);
    assert_eq!(image.sensor_type, SensorType::Bggr);
    assert_eq!(image.bayer_offset, (0, 0));
    assert_eq!(
        image.exposure_start,
        "2026-11-20T12:34:56Z".parse().unwrap()
    );
    assert_eq!(image.exposure_duration, Duration::from_millis(3210));
}

#[test]
fn rejects_corrupt_checksums_and_attachment_ranges_before_frame_allocation() {
    let mut file = Cursor::new(Vec::new());
    let options = XisfWriteOptions {
        compression: XisfCompression::Zstd,
        checksum: XisfChecksum::Sha3_512,
        ..XisfWriteOptions::default()
    };
    write_xisf_to(&mut file, &frame(35, 43), &metadata(), &options).unwrap();
    let mut bytes = file.into_inner();
    let pool = FramePool::new(1);
    assert!(read_xisf_from(Cursor::new(&bytes[..bytes.len() - 1]), &pool).is_err());
    *bytes.last_mut().unwrap() ^= 1;
    assert!(read_xisf_from(Cursor::new(&bytes), &pool).is_err());
    assert_eq!(pool.allocations(), 0);
}

#[test]
fn atomic_output_reloads_from_disk() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("capture.xisf");
    let frame = frame(31, 7);
    let options = XisfWriteOptions {
        compression: XisfCompression::Lz4Hc,
        checksum: XisfChecksum::Sha256,
        shuffle: true,
        sync: true,
    };
    let size = write_xisf(&path, &frame, &metadata(), &options).unwrap();
    assert_eq!(std::fs::metadata(&path).unwrap().len(), size);
    assert_eq!(
        &*read_xisf(&path, &FramePool::new(1)).unwrap().0.pixels,
        &*frame.pixels
    );
    assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 1);
}

#[test]
fn reads_independent_python_xisf_fixtures() {
    // Written by Python xisf 0.9.6 with a 49×37 image defined by pixel[i] = 100 + i % 16.
    let fixtures: &[&[u8]] = &[
        include_bytes!("data/python-zlib.xisf"),
        include_bytes!("data/python-lz4.xisf"),
        include_bytes!("data/python-lz4hc.xisf"),
        include_bytes!("data/python-zstd.xisf"),
    ];
    let pool = FramePool::new(1);
    let pixels: Vec<_> = (0..49 * 37).map(|index| 100 + index % 16).collect();
    for fixture in fixtures {
        let (image, _) = read_xisf_from(Cursor::new(fixture), &pool).unwrap();
        assert_eq!((image.width, image.height), (49, 37));
        assert_eq!(&*image.pixels, &pixels);
    }
}

#[test]
fn python_interop_exports() {
    let Some(directory) = std::env::var_os("FERROSKY_XISF_INTEROP_DIR") else {
        return;
    };
    let directory = std::path::PathBuf::from(directory);
    let mut frame = frame(49, 37);
    frame.pixels = Pixels::from_vec((0..49 * 37).map(|index| 100 + index % 16).collect());
    for compression in [
        XisfCompression::None,
        XisfCompression::Zlib,
        XisfCompression::Lz4,
        XisfCompression::Lz4Hc,
        XisfCompression::Zstd,
    ] {
        let options = XisfWriteOptions {
            compression,
            checksum: XisfChecksum::Sha256,
            shuffle: true,
            sync: false,
        };
        let path = directory.join(format!("{compression:?}.xisf"));
        write_xisf(&path, &frame, &metadata(), &options).unwrap();
    }
}
