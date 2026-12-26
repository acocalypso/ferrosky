// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! FITS keyword and XISF property coverage against NINA's writers
//! (`reference/nina` `FITSHeader.PopulateFromMetaData` and `XISFHeader.Populate`).

use ferrosky_core::coords::{Epoch, Equatorial, Horizontal, PierSide, Site};
use ferrosky_core::frame::{FramePool, Pixels, RawFrame, SensorType};
use ferrosky_core::meta::{GenericHeader, HeaderValue, ImageMetadata, ImageType};
use ferrosky_core::units::Angle;
use ferrosky_imageio::{
    CardValue, XisfWriteOptions, fits_header_cards, read_xisf_from, write_xisf_to,
};
use std::io::Cursor;
use std::time::Duration;

fn frame(sensor: SensorType) -> RawFrame {
    RawFrame {
        width: 8,
        height: 6,
        bit_depth: 16,
        pixels: Pixels::from_vec((0..48).collect()),
        sensor_type: sensor,
        bayer_offset: (1, 1),
        exposure_start: "2026-03-04T05:06:07.250Z".parse().unwrap(),
        exposure_duration: Duration::from_secs(120),
    }
}

/// Every field NINA can write is populated.
fn complete_meta() -> ImageMetadata {
    let mut m = ImageMetadata::default();
    m.image.image_type = ImageType::Snapshot;
    m.image.exposure_s = 120.0;
    m.image.exposure_number = 17;
    m.image.exposure_start = Some("2026-03-04T05:06:07.250Z".parse().unwrap());
    m.image.exposure_mid = Some("2026-03-04T05:07:07.250Z".parse().unwrap());
    m.image.binning = (2, 2);
    m.camera.name = Some("Cam".into());
    m.camera.id = Some("id-1".into());
    m.camera.gain = Some(100);
    m.camera.offset = Some(10);
    m.camera.pixel_size_um = Some(3.76);
    m.camera.temperature_c = Some(-10.1);
    m.camera.set_point_c = Some(-10.0);
    m.camera.electrons_per_adu = Some(0.25);
    m.camera.readout_mode = Some("High Gain".into());
    m.camera.usb_limit = Some(40);
    m.telescope.name = Some("Scope".into());
    m.telescope.focal_length_mm = Some(480.0);
    m.telescope.focal_ratio = Some(4.8);
    m.telescope.coordinates = Some(Equatorial {
        ra: Angle::from_hours(0.7123),
        dec: Angle::from_deg(41.269),
        epoch: Epoch::J2000,
    });
    m.telescope.alt_az = Some(Horizontal {
        alt: Angle::from_deg(55.0),
        az: Angle::from_deg(180.0),
    });
    m.telescope.airmass = Some(1.22);
    m.telescope.pier_side = Some(PierSide::East);
    m.focuser.name = Some("Foc".into());
    m.focuser.position = Some(5000);
    m.focuser.step_size = Some(2.5);
    m.focuser.temperature_c = Some(4.5);
    m.rotator.name = Some("Rot".into());
    m.rotator.mechanical_deg = Some(90.0);
    m.rotator.step_size = Some(0.01);
    m.filter_wheel.name = Some("Wheel".into());
    m.filter_wheel.filter = Some("Ha".into());
    m.target.name = Some("M31".into());
    m.target.coordinates = Some(Equatorial {
        ra: Angle::from_hours(0.7123),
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
    m.weather.cloud_cover = Some(10.0);
    m.weather.dew_point = Some(1.0);
    m.weather.humidity = Some(80.0);
    m.weather.pressure = Some(1013.0);
    m.weather.sky_brightness = Some(0.002);
    m.weather.sky_quality = Some(21.3);
    m.weather.sky_temperature = Some(-25.0);
    m.weather.star_fwhm = Some(2.2);
    m.weather.temperature = Some(5.5);
    m.weather.wind_direction = Some(270.0);
    m.weather.wind_gust = Some(10.0);
    m.weather.wind_speed = Some(5.0);
    m.observer.observer = Some("Ada".into());
    m.observer.observatory = Some("Backyard".into());
    m
}

/// Every keyword written by NINA's `FITSHeader`, in NINA's order.
const NINA_FITS_KEYWORDS: &[&str] = &[
    "SIMPLE", "BITPIX", "NAXIS", "NAXIS1", "NAXIS2", "BZERO", "EXTEND", "IMAGETYP", "EXPOSURE",
    "EXPTIME", "DATE-LOC", "DATE-OBS", "MJD-OBS", "DATE-AVG", "MJD-AVG", "XBINNING", "YBINNING",
    "GAIN", "OFFSET", "EGAIN", "XPIXSZ", "YPIXSZ", "INSTRUME", "CAMERAID", "SET-TEMP", "CCD-TEMP",
    "READOUTM", "BAYERPAT", "XBAYROFF", "YBAYROFF", "USBLIMIT", "TELESCOP", "FOCALLEN", "FOCRATIO",
    "RA", "DEC", "CENTALT", "CENTAZ", "AIRMASS", "PIERSIDE", "SITEELEV", "SITELAT", "SITELONG",
    "OBSERVER", "OBSERVAT", "SITENAME", "FWHEEL", "FILTER", "OBJECT", "OBJCTRA", "OBJCTDEC",
    "OBJCTROT", "FOCNAME", "FOCPOS", "FOCUSPOS", "FOCUSSZ", "FOCTEMP", "FOCUSTEM", "ROTNAME",
    "ROTATOR", "ROTATANG", "ROTSTPSZ", "CLOUDCVR", "DEWPOINT", "HUMIDITY", "PRESSURE", "SKYBRGHT",
    "MPSAS", "SKYTEMP", "STARFWHM", "AMBTEMP", "WINDDIR", "WINDGUST", "WINDSPD", "ROWORDER",
    "EQUINOX", "SWCREATE",
];

/// Every image property written by NINA's `XISFHeader.Populate`.
const NINA_XISF_PROPERTIES: &[&str] = &[
    "Observation:Time:Start",
    "Instrument:ExposureTime",
    "Instrument:Camera:Name",
    "Instrument:Camera:Gain",
    "Instrument:Camera:XBinning",
    "Instrument:Camera:YBinning",
    "Instrument:Sensor:Temperature",
    "Instrument:Sensor:XPixelSize",
    "Instrument:Sensor:YPixelSize",
    "Observation:Location:Elevation",
    "Observation:Location:Latitude",
    "Observation:Location:Longitude",
    "Observation:Location:Name",
    "Observer:Name",
    "Instrument:Telescope:Name",
    "Instrument:Telescope:FocalLength",
    "Instrument:Telescope:Aperture",
    "Observation:Center:RA",
    "Observation:Center:Dec",
    "Observation:Object:Name",
    "Observation:Object:RA",
    "Observation:Object:Dec",
    "Instrument:Filter:Name",
    "Instrument:Focuser:Position",
    "Observation:Meteorology:RelativeHumidity",
    "Observation:Meteorology:AtmosphericPressure",
    "Observation:Meteorology:AmbientTemperature",
    "Observation:Meteorology:WindDirection",
    "Observation:Meteorology:WindGust",
    "Observation:Meteorology:WindSpeed",
    "Observation:Equinox",
];

fn float(cards: &[ferrosky_imageio::Card], key: &str) -> f64 {
    match cards.iter().find(|c| c.key == key).map(|c| &c.value) {
        Some(CardValue::Float(v)) => *v,
        Some(CardValue::Int(v)) => *v as f64,
        other => panic!("{key}: {other:?}"),
    }
}

#[test]
fn every_nina_fits_keyword_is_written_with_nina_units() {
    let cards = fits_header_cards(&frame(SensorType::Rggb), &complete_meta());
    for key in NINA_FITS_KEYWORDS {
        assert!(cards.iter().any(|c| c.key == *key), "missing {key}");
    }
    // Duplicates are never written (NINA keeps the first card).
    for card in &cards {
        assert_eq!(
            cards.iter().filter(|c| c.key == card.key).count(),
            1,
            "{}",
            card.key
        );
    }
    // Units: wind in km/h, pixel size scaled by binning, IMAGETYP LIGHT for snapshots.
    assert!((float(&cards, "WINDSPD") - 18.0).abs() < 1e-9);
    assert!((float(&cards, "WINDGUST") - 36.0).abs() < 1e-9);
    assert!((float(&cards, "XPIXSZ") - 7.52).abs() < 1e-9);
    let get = |k: &str| cards.iter().find(|c| c.key == k).unwrap().value.clone();
    assert_eq!(get("IMAGETYP"), CardValue::Str("LIGHT".into()));
    assert_eq!(get("OBSERVER"), CardValue::Str("Ada".into()));
    assert_eq!(get("OBSERVAT"), CardValue::Str("Backyard".into()));
    assert_eq!(get("BAYERPAT"), CardValue::Str("RGGB".into()));
    assert_eq!(get("PIERSIDE"), CardValue::Str("East".into()));
    assert_eq!(get("OBJCTRA"), CardValue::Str("00 42 44.28".into()));
    assert_eq!(get("OBJCTDEC"), CardValue::Str("-41 16 08.4".into()));
}

#[test]
fn unavailable_metadata_writes_no_optional_keywords() {
    let mut meta = ImageMetadata::default();
    meta.image.exposure_s = 5.0;
    let cards = fits_header_cards(&frame(SensorType::Monochrome), &meta);
    for card in &cards {
        match &card.value {
            CardValue::Str(s) => assert!(!s.trim().is_empty(), "{} is blank", card.key),
            CardValue::Float(f) => assert!(f.is_finite(), "{} not finite", card.key),
            _ => {}
        }
    }
    for key in [
        "INSTRUME", "GAIN", "OFFSET", "EGAIN", "CCD-TEMP", "SET-TEMP", "FILTER", "OBJECT",
        "FOCPOS", "ROTATOR", "HUMIDITY", "WINDSPD", "RA", "PIERSIDE", "BAYERPAT", "OBSERVER",
        "USBLIMIT", "SITELAT",
    ] {
        assert!(
            !cards.iter().any(|c| c.key == key),
            "{key} written without data"
        );
    }
}

fn xisf_header(meta: &ImageMetadata) -> (String, Vec<ferrosky_imageio::Card>) {
    let mut out = Cursor::new(Vec::new());
    write_xisf_to(
        &mut out,
        &frame(SensorType::Rggb),
        meta,
        &XisfWriteOptions::default(),
    )
    .unwrap();
    let bytes = out.into_inner();
    let len = u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize;
    let xml = String::from_utf8(bytes[16..16 + len].to_vec()).unwrap();
    let (_, cards) = read_xisf_from(Cursor::new(bytes), &FramePool::new(1)).unwrap();
    (xml, cards)
}

#[test]
fn every_nina_xisf_property_is_written_with_nina_units() {
    let (xml, _) = xisf_header(&complete_meta());
    for id in NINA_XISF_PROPERTIES {
        assert!(xml.contains(&format!("id=\"{id}\"")), "missing {id}");
    }
    let doc = roxmltree::Document::parse(&xml).unwrap();
    let prop = |id: &str| {
        let node = doc
            .descendants()
            .find(|n| n.tag_name().name() == "Property" && n.attribute("id") == Some(id))
            .unwrap_or_else(|| panic!("{id}"));
        (
            node.attribute("type").unwrap().to_owned(),
            node.attribute("value")
                .map(str::to_owned)
                .or_else(|| node.text().map(str::to_owned))
                .unwrap(),
        )
    };
    // Focal length and aperture in metres (480 mm, f/4.8 -> 100 mm), focuser in millimetres.
    assert_eq!(
        prop("Instrument:Telescope:FocalLength"),
        ("Float32".into(), "0.48".into())
    );
    assert_eq!(
        prop("Instrument:Telescope:Aperture"),
        ("Float32".into(), "0.1".into())
    );
    assert_eq!(
        prop("Instrument:Focuser:Position"),
        ("Float32".into(), "12.5".into())
    );
    assert_eq!(prop("Observation:Meteorology:WindSpeed").1, "18");
    assert_eq!(
        prop("Instrument:Camera:XBinning"),
        ("Int32".into(), "2".into())
    );
    assert_eq!(prop("Observer:Name"), ("String".into(), "Ada".into()));
    assert_eq!(prop("Image:FrameNumber"), ("UInt32".into(), "17".into()));
    assert_eq!(prop("Observation:Equinox").0, "Float64");
    let ra: f64 = prop("Observation:Object:RA").1.parse().unwrap();
    assert!((ra - 0.7123 * 15.0).abs() < 1e-9);
}

#[test]
fn xisf_properties_alone_restore_the_basic_cards() {
    // A file written by another tool carries properties but no FITSKeyword elements.
    let xml = r#"<xisf xmlns="http://www.pixinsight.com/xisf" version="1.0">
<Image geometry="2:2:1" sampleFormat="UInt16" colorSpace="Gray" location="embedded">
<Data encoding="hex">01000200 03000400</Data>
<Property id="Instrument:Camera:Name" type="String">ASI</Property>
<Property id="Instrument:Telescope:FocalLength" type="Float32" value="0.48"/>
<Property id="Instrument:Camera:XBinning" type="Int32" value="2"/>
<Property id="Observation:Meteorology:AmbientTemperature" type="Float32" value="3.5"/>
</Image></xisf>"#;
    let mut bytes = b"XISF0100".to_vec();
    bytes.extend((xml.len() as u32).to_le_bytes());
    bytes.extend([0; 4]);
    bytes.extend(xml.as_bytes());
    let (_, cards) = read_xisf_from(Cursor::new(bytes), &FramePool::new(1)).unwrap();
    assert!((float(&cards, "FOCALLEN") - 480.0).abs() < 1e-6);
    assert_eq!(float(&cards, "XBINNING"), 2.0);
    assert_eq!(float(&cards, "AMBTEMP"), 3.5);
    assert!(
        cards
            .iter()
            .any(|c| c.key == "INSTRUME" && c.value == CardValue::Str("ASI".into()))
    );
}

/// The M11 group keywords travel as free-form cards (`ImageMetadata::extra`).
fn group_cards() -> Vec<GenericHeader> {
    let text = |key: &str, value: &str, comment: &str| GenericHeader {
        key: key.into(),
        value: HeaderValue::Str(value.into()),
        comment: Some(comment.into()),
    };
    let flag = |key: &str, value: bool, comment: &str| GenericHeader {
        key: key.into(),
        value: HeaderValue::Bool(value),
        comment: Some(comment.into()),
    };
    vec![
        text("FSKINST", "rig-b", "Ferrosky instance name"),
        text("FSKGRP", "rig-pair", "Coordination group"),
        text(
            "FSKBARR",
            "0192f0a4-7c3e-7000-8000-00000000abcd",
            "Last released barrier",
        ),
        flag("FSKDIST", true, "Frame overlapped a mount move"),
        flag("FSKDITH", false, "Leader link up for the whole exposure"),
        flag(
            "FSKGUIDE",
            true,
            "Leader guiding active for the whole exposure",
        ),
    ]
}

#[test]
fn group_keywords_round_trip_in_fits_and_xisf() {
    let mut meta = ImageMetadata::default();
    meta.image.exposure_s = 5.0;
    meta.extra = group_cards();
    let expected = [
        ("FSKINST", CardValue::Str("rig-b".into())),
        ("FSKGRP", CardValue::Str("rig-pair".into())),
        (
            "FSKBARR",
            CardValue::Str("0192f0a4-7c3e-7000-8000-00000000abcd".into()),
        ),
        ("FSKDIST", CardValue::Bool(true)),
        ("FSKDITH", CardValue::Bool(false)),
        ("FSKGUIDE", CardValue::Bool(true)),
    ];
    let fits = fits_header_cards(&frame(SensorType::Monochrome), &meta);
    let (xml, xisf) = xisf_header(&meta);
    for (key, value) in &expected {
        for (name, cards) in [("FITS", &fits), ("XISF", &xisf)] {
            let found = cards
                .iter()
                .find(|card| card.key == *key)
                .unwrap_or_else(|| panic!("{key} missing in {name}"));
            assert_eq!(&found.value, value, "{key} in {name}");
        }
        assert!(
            xml.contains(&format!("FITSKeyword name=\"{key}\"")),
            "{key}"
        );
    }
    // Without group cards none of the keywords is written.
    let plain = fits_header_cards(&frame(SensorType::Monochrome), &ImageMetadata::default());
    assert!(!plain.iter().any(|card| card.key.starts_with("FSK")));
}
