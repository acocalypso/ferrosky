// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

#![allow(clippy::many_single_char_names)]

use ferrosky_core::coords::{Epoch, Equatorial, PierSide, Site};
use ferrosky_core::frame::{FramePool, Pixels, RawFrame, SensorType};
use ferrosky_core::meta::{GenericHeader, HeaderValue, ImageMetadata, ImageType};
use ferrosky_core::units::Angle;
use ferrosky_imageio::fits::header::fits_header_cards_in_zone;
use ferrosky_imageio::{
    CardValue, FitsCompression, FitsWriteOptions, read_fits, write_compressed_fits, write_fits,
    write_fits_to,
};
use std::time::Duration;

fn frame(w: u32, h: u32, sensor: SensorType) -> RawFrame {
    let px: Vec<u16> = (0..w * h)
        .map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u16)
        .chain([0, 65535, 32768])
        .take((w * h) as usize)
        .collect();
    RawFrame {
        width: w,
        height: h,
        bit_depth: 16,
        pixels: Pixels::from_vec(px),
        sensor_type: sensor,
        bayer_offset: (1, 0),
        exposure_start: "2026-03-04T05:06:07.250Z".parse().unwrap(),
        exposure_duration: Duration::from_millis(120_500),
    }
}

fn full_meta() -> ImageMetadata {
    let mut m = ImageMetadata::default();
    m.image.image_type = ImageType::Light;
    m.image.exposure_s = 120.5;
    m.image.exposure_start = Some("2026-03-04T05:06:07.250Z".parse().unwrap());
    m.image.exposure_mid = Some("2026-03-04T05:07:07.500Z".parse().unwrap());
    m.image.binning = (2, 2);
    m.camera.name = Some("Sim Cam".into());
    m.camera.id = Some("sim-1".into());
    m.camera.gain = Some(100);
    m.camera.offset = Some(10);
    m.camera.pixel_size_um = Some(3.76);
    m.camera.temperature_c = Some(-10.1);
    m.camera.set_point_c = Some(-10.0);
    m.camera.electrons_per_adu = Some(0.25);
    m.camera.readout_mode = Some("High Gain".into());
    m.camera.usb_limit = Some(40);
    m.telescope.name = Some("Refractor".into());
    m.telescope.focal_length_mm = Some(480.0);
    m.telescope.focal_ratio = Some(4.8);
    m.telescope.coordinates = Some(Equatorial {
        ra: Angle::from_hours(0.712_3),
        dec: Angle::from_deg(41.269),
        epoch: Epoch::J2000,
    });
    m.telescope.airmass = Some(1.23);
    m.telescope.pier_side = Some(PierSide::West);
    m.focuser.name = Some("Foc".into());
    m.focuser.position = Some(12345);
    m.focuser.temperature_c = Some(4.5);
    m.rotator.mechanical_deg = Some(90.0);
    m.filter_wheel.filter = Some("Ha".into());
    m.target.name = Some("M31".into());
    m.target.coordinates = Some(Equatorial {
        ra: Angle::from_hours(0.712_3),
        dec: Angle::from_deg(-41.269),
        epoch: Epoch::J2000,
    });
    m.target.position_angle_deg = Some(15.0);
    m.observer.site = Some(Site {
        latitude: Angle::from_deg(52.5),
        longitude: Angle::from_deg(13.4),
        elevation_m: 34.0,
    });
    m.observer.site_name = Some("Home".into());
    m.weather.temperature = Some(5.5);
    m.weather.wind_speed = Some(10.0);
    m.weather.humidity = Some(80.0);
    m.extra.push(GenericHeader {
        key: "myplug".into(),
        value: HeaderValue::Int(7),
        comment: Some("plugin".into()),
    });
    m
}

#[test]
fn round_trip_is_bit_identical() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("x.fits");
    let f = frame(101, 57, SensorType::Rggb);
    let n = write_fits(&p, &f, &full_meta(), &FitsWriteOptions { sync: true }).unwrap();
    assert_eq!(std::fs::metadata(&p).unwrap().len(), n);
    if let Some(out) = std::env::var_os("FERROSKY_FITS_OUT") {
        std::fs::copy(&p, out).unwrap();
    }
    let pool = FramePool::new(2);
    let (g, cards) = read_fits(&p, &pool).unwrap();
    assert_eq!(&*g.pixels, &*f.pixels);
    assert_eq!((g.width, g.height, g.bit_depth), (101, 57, 16));
    assert_eq!(g.sensor_type, SensorType::Rggb);
    assert_eq!(g.bayer_offset, (1, 0));
    assert_eq!(g.exposure_start, f.exposure_start);
    assert_eq!(g.exposure_duration, f.exposure_duration);
    assert!(
        cards
            .iter()
            .any(|c| c.key == "MYPLUG" && c.value == CardValue::Int(7))
    );
}

#[test]
fn compressed_round_trips_preserve_unsigned_samples_and_metadata() {
    let directory = tempfile::tempdir().unwrap();
    let original = frame(101, 57, SensorType::Rggb);
    let pool = FramePool::new(1);
    for (name, compression) in [
        ("rice.fz", FitsCompression::Rice),
        ("gzip.fz", FitsCompression::Gzip),
    ] {
        let path = directory.path().join(name);
        let size = write_compressed_fits(
            &path,
            &original,
            &full_meta(),
            compression,
            &FitsWriteOptions { sync: true },
        )
        .unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(size, bytes.len() as u64);
        assert_eq!(size % 2880, 0);
        let (decoded, cards) = read_fits(&path, &pool).unwrap();
        assert_eq!(&*decoded.pixels, &*original.pixels);
        assert_eq!(decoded.width, original.width);
        assert_eq!(decoded.height, original.height);
        assert_eq!(decoded.bayer_offset, original.bayer_offset);
        assert_eq!(decoded.sensor_type, original.sensor_type);
        assert_eq!(decoded.exposure_duration, original.exposure_duration);
        assert_eq!(decoded.exposure_start, original.exposure_start);
        assert!(
            cards
                .iter()
                .any(|card| card.key == "MYPLUG" && card.value == CardValue::Int(7))
        );
        let (decoded, _) = ferrosky_imageio::fits::read_fits_bytes(&bytes, &pool).unwrap();
        assert_eq!(&*decoded.pixels, &*original.pixels);
        if let Some(out) = std::env::var_os("FERROSKY_COMPRESSED_FITS_OUT_DIR") {
            std::fs::copy(&path, std::path::Path::new(&out).join(name)).unwrap();
        }
    }
}

#[test]
fn reads_astropy_tiles_at_partial_rows_and_columns() {
    // Astropy CompImageHDU wrote these 5-by-7 unsigned frames with tile_shape=(3, 4).
    let fixtures: &[&[u8]] = &[
        include_bytes!("data/astropy-rice.fz"),
        include_bytes!("data/astropy-gzip.fz"),
        include_bytes!("data/astropy-gzip-shuffled.fz"),
    ];
    let expected: Vec<_> = (0..35_u16).map(|i| i.wrapping_mul(23457)).collect();
    for fixture in fixtures {
        let (decoded, _) =
            ferrosky_imageio::fits::read_fits_bytes(fixture, &FramePool::new(1)).unwrap();
        assert_eq!((decoded.width, decoded.height), (7, 5));
        assert_eq!(&*decoded.pixels, &expected);
    }
}

#[test]
fn invalid_tile_range_is_rejected_before_pool_allocation() {
    let mut file = include_bytes!("data/astropy-gzip.fz").to_vec();
    let table = 2 * ferrosky_imageio::fits::BLOCK;
    file[table + 4..table + 8].copy_from_slice(&i32::MAX.to_be_bytes());
    let pool = FramePool::new(1);
    assert!(ferrosky_imageio::fits::read_fits_bytes(&file, &pool).is_err());
    assert_eq!(pool.allocations(), 0);
}

#[test]
fn cards_are_80_chars_and_file_block_padded() {
    let mut v = Vec::new();
    let n = write_fits_to(&mut v, &frame(10, 10, SensorType::Monochrome), &full_meta()).unwrap();
    assert_eq!(n as usize, v.len());
    assert_eq!(v.len() % 2880, 0);
    let end = v
        .chunks(80)
        .position(|c| c.starts_with(b"END     "))
        .unwrap();
    assert!(v[..(end + 1) * 80].iter().all(|b| (0x20..0x7f).contains(b)));
    // data starts at the next block boundary and ends with zero padding
    let hdr = ((end + 1) * 80).div_ceil(2880) * 2880;
    assert_eq!(v.len() - hdr, 2880);
    assert!(v[hdr + 200..].iter().all(|&b| b == 0));
}

#[test]
fn header_golden() {
    let zone = jiff::tz::TimeZone::fixed(jiff::tz::offset(2));
    let cards =
        fits_header_cards_in_zone(&frame(6248, 4176, SensorType::Rggb), &full_meta(), &zone);
    let mut out = String::new();
    for c in &cards {
        let card = c.to_image();
        assert_eq!(card.len(), 80);
        // The golden file holds for every version, whatever its length.
        let card = std::str::from_utf8(&card).unwrap().replace(
            concat!("'Ferrosky ", env!("CARGO_PKG_VERSION"), "'"),
            "'Ferrosky x.y.z'",
        );
        out.push_str(card.trim_end());
        out.push('\n');
    }
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/header.golden.txt");
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        std::fs::create_dir_all(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data")).unwrap();
        std::fs::write(path, &out).unwrap();
    }
    let want = std::fs::read_to_string(path).expect("run with UPDATE_GOLDEN=1");
    assert_eq!(out.replace("\r\n", "\n"), want.replace("\r\n", "\n"));
}
