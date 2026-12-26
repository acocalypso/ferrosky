// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use ferrosky_core::frame::{FramePool, SensorType};
use ferrosky_raw::RawDecoder;
use std::io;
use std::path::{Path, PathBuf};

/// Absolute path of a host `LibRaw` (`FERROSKY_LIBRAW`; `FERROSKY_TEST_LIBRAW` is the legacy name).
fn library() -> Option<RawDecoder> {
    let Some(path) =
        std::env::var_os("FERROSKY_LIBRAW").or_else(|| std::env::var_os("FERROSKY_TEST_LIBRAW"))
    else {
        eprintln!(
            "SKIPPED: set FERROSKY_LIBRAW to an absolute libraw.dll/.so/.dylib path to run native RAW tests"
        );
        return None;
    };
    Some(RawDecoder::load(Some(&PathBuf::from(path))).expect("FERROSKY_LIBRAW must load"))
}

/// Directory of CC0 raw.pixls.us samples (`FERROSKY_RAW_SAMPLES`).
fn sample(name: &str) -> Option<Vec<u8>> {
    let Some(dir) = std::env::var_os("FERROSKY_RAW_SAMPLES") else {
        eprintln!("SKIPPED: set FERROSKY_RAW_SAMPLES to a directory with real RAW samples");
        return None;
    };
    match std::fs::read(PathBuf::from(dir).join(name)) {
        Ok(bytes) => Some(bytes),
        Err(error) => {
            eprintln!("SKIPPED {name}: {error}");
            None
        }
    }
}

#[test]
fn requires_an_absolute_explicit_library_path() {
    let result = RawDecoder::load(Some(Path::new("libraw.dll")));
    match result {
        Ok(_) => panic!("accepted relative LibRaw path"),
        Err(error) => assert_eq!(error.kind(), io::ErrorKind::InvalidInput),
    }
}

#[test]
fn native_libraw_decodes_linear_dng_samples() {
    let Some(decoder) = library() else {
        return;
    };
    let pool = FramePool::new(1);

    assert!(decoder.decode(&b"not a raw image"[..], &pool).is_err());
    assert_eq!(pool.allocations(), 0);
    // Synthetic TIFF/DNG 1.4 containing a 32×32 uncompressed 16-bit RGGB plane.
    let file = include_bytes!("data/synthetic-bayer.dng");
    let result = decoder.decode(&file[..], &pool).unwrap();
    assert_eq!((result.frame.width, result.frame.height), (32, 32));
    assert_eq!(result.frame.sensor_type, SensorType::Rggb);
    assert_eq!(result.frame.bit_depth, 14);
    assert_eq!(result.frame.bayer_offset, (0, 0));
    assert_eq!(result.geometry.raw_width, 32);
    assert_eq!(result.camera_make, "Ferrosky");
    assert_eq!(result.camera_model, "Synthetic RGGB");
    let expected: Vec<_> = (0..1024u16)
        .map(|i| 64 + (u32::from(i) * 53 % 10_000) as u16)
        .collect();
    assert_eq!(&*result.frame.pixels, &expected);
    assert_eq!(pool.allocations(), 1);
}

#[test]
fn native_libraw_rejects_truncated_and_corrupt_input() {
    let Some(decoder) = library() else {
        return;
    };
    let pool = FramePool::new(1);
    let file = include_bytes!("data/synthetic-bayer.dng");
    for length in [0, 1, 8, 100, file.len() / 2, file.len() - 1] {
        // Must fail or decode, never crash or hang.
        let _ = decoder.decode(&file[..length], &pool);
    }
    let mut corrupt = file.to_vec();
    corrupt[..64].fill(0xff);
    assert!(decoder.decode(&corrupt[..], &pool).is_err());
    assert!(decoder.decode(&b""[..], &pool).is_err());
}

struct Expected {
    file: &'static str,
    make: &'static str,
    width: u32,
    height: u32,
    sensor: SensorType,
    black: u32,
    white: u32,
    margins: (u32, u32),
    raw: (u32, u32),
    sum: u64,
    weighted: u64,
}

// Values come from an independent reader (rawpy/LibRaw `raw_image_visible`).
const SAMPLES: &[Expected] = &[
    Expected {
        file: "canon77d.cr2",
        make: "Canon",
        width: 6024,
        height: 4020,
        sensor: SensorType::Rggb,
        black: 2047,
        white: 16383,
        margins: (264, 36),
        raw: (6288, 4056),
        sum: 85_781_235_305,
        weighted: 263_548_734_575_167,
    },
    Expected {
        file: "nikon_d5600.nef",
        make: "Nikon",
        width: 6016,
        height: 4016,
        sensor: SensorType::Rggb,
        black: 600,
        white: 16383,
        margins: (0, 0),
        raw: (6016, 4016),
        sum: 25_548_649_345,
        weighted: 77_405_839_686_013,
    },
    Expected {
        file: "canon5d3.dng",
        make: "Canon",
        width: 5796,
        height: 3870,
        sensor: SensorType::Rggb,
        black: 2047,
        white: 15000,
        margins: (122, 80),
        raw: (5920, 3950),
        sum: 66_849_235_823,
        weighted: 202_700_687_530_881,
    },
    Expected {
        file: "canon_m200.cr3",
        make: "Canon",
        width: 6024,
        height: 4020,
        sensor: SensorType::Rggb,
        black: 510,
        white: 16383,
        margins: (264, 36),
        raw: (6288, 4056),
        sum: 39_391_894_684,
        weighted: 119_098_806_733_782,
    },
];

#[test]
fn native_libraw_decodes_real_cameras_like_an_independent_reader() {
    let Some(decoder) = library() else {
        return;
    };
    let pool = FramePool::new(2);
    for expected in SAMPLES {
        let Some(bytes) = sample(expected.file) else {
            continue;
        };
        let decoded = decoder.decode(&bytes[..], &pool).unwrap();
        let frame = &decoded.frame;
        let name = expected.file;
        assert_eq!(
            (frame.width, frame.height),
            (expected.width, expected.height),
            "{name}"
        );
        assert_eq!(frame.sensor_type, expected.sensor, "{name}");
        assert_eq!(frame.bayer_offset, (0, 0), "{name}");
        assert_eq!(
            frame.pixels.len(),
            (expected.width * expected.height) as usize
        );
        assert_eq!(decoded.camera_make, expected.make, "{name}");
        assert!(!decoded.camera_model.is_empty(), "{name}");
        assert_eq!(decoded.white_level, expected.white, "{name}");
        assert_eq!(
            frame.bit_depth,
            u8::try_from(expected.white.ilog2() + 1).unwrap(),
            "{name}"
        );
        assert_eq!(decoded.black_level, Some(expected.black), "{name}");
        assert_eq!(
            (decoded.geometry.left_margin, decoded.geometry.top_margin),
            expected.margins,
            "{name}"
        );
        assert_eq!(
            (decoded.geometry.raw_width, decoded.geometry.raw_height),
            expected.raw,
            "{name}"
        );
        assert!(decoded.iso_speed.is_some_and(|iso| iso >= 50.0), "{name}");
        assert!(
            frame.exposure_duration > std::time::Duration::ZERO,
            "{name}"
        );
        let width = expected.width as usize;
        let (sum, weighted) = frame
            .pixels
            .chunks_exact(width)
            .fold((0_u64, 0_u64), |acc, row| {
                row.iter()
                    .enumerate()
                    .fold(acc, |(sum, weighted), (x, &value)| {
                        (
                            sum + u64::from(value),
                            (weighted + u64::from(value) * (x as u64 + 1)) % (1 << 61),
                        )
                    })
            });
        assert_eq!(sum, expected.sum, "{name}");
        assert_eq!(weighted, expected.weighted, "{name}");
        // Pooled buffer is reused once the previous frame is released.
        drop(decoded);
    }
    assert!(pool.allocations() <= 2);
}

#[test]
fn native_libraw_rejects_multichannel_craw() {
    let Some(decoder) = library() else {
        return;
    };
    // The 40D file stores three-channel sRAW data, which has no Bayer mosaic.
    let Some(bytes) = sample("canon40d.cr2") else {
        return;
    };
    let error = decoder.decode(&bytes[..], &FramePool::new(1)).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::Unsupported);
}
