// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Calibration/CalibrationStoreTests.cs

//! Port of `Calibration/CalibrationStoreTests.cs`.

use ferrosky_guide_engine::calibration::store::{
    CalibrationKey, CalibrationStore, CalibrationValidity,
};
use ferrosky_guide_engine::calibration::{CalibrationData, CalibrationIssueType, GuideParity};
use ferrosky_guide_engine::core::directions::PierSide;
use ferrosky_guide_engine::core::guide_point::GuidePoint;
use ferrosky_guide_engine::core::optics::GuideOptics;

fn key() -> CalibrationKey {
    CalibrationKey::new("profile-1", "ZWO ASI120MM Mini", "EQ6-R", 1, 240.0)
}

fn cal() -> CalibrationData {
    CalibrationData {
        x_angle: 0.5,
        y_angle: 2.07,
        x_rate: 0.0041,
        y_rate: 0.0044,
        declination: Some(0.2),
        pier_side: PierSide::West,
        rotator_angle_deg: None,
        binning: 1,
        ra_guide_parity: GuideParity::Even,
        dec_guide_parity: GuideParity::Odd,
        guide_rate_ra: Some(0.5),
        guide_rate_dec: Some(0.5),
        pixel_scale: 3.22,
        pixel_size_um: 3.75,
        focal_length_mm: 240.0,
        // 2026-09-23 21:30 +02:00
        timestamp: "2026-09-23T19:30:00Z".parse().expect("timestamp"),
        ra_step_count: 9,
        dec_step_count: 8,
        ra_steps: vec![GuidePoint::new(0.0, 0.0), GuidePoint::new(2.5, 1.2)],
        dec_steps: vec![GuidePoint::new(0.0, 0.0), GuidePoint::new(-1.0, 2.6)],
        calibration_step_ms: 750,
        calibration_distance_px: 25,
        last_issue: CalibrationIssueType::Rates,
        ..CalibrationData::default()
    }
}

fn optics() -> GuideOptics {
    GuideOptics::new(240.0, 3.75)
}

fn with_binning(k: &CalibrationKey, binning: i32) -> CalibrationKey {
    CalibrationKey {
        binning,
        ..k.clone()
    }
}

#[test]
fn json_round_trip() {
    let mut store = CalibrationStore::new();
    store.set(&key(), cal());
    store.set(
        &with_binning(&key(), 2),
        CalibrationData {
            binning: 2,
            x_rate: 0.0082,
            ..cal()
        },
    );

    let json = store.to_json().expect("json");
    assert!(json.contains("\"pierSide\": \"West\""), "{json}");

    let back = CalibrationStore::from_json(&json).expect("parse");
    assert_eq!(back.count(), 2);
    assert_eq!(back.try_get(&key()), Some(&cal()));
    let c2 = back.try_get(&with_binning(&key(), 2)).expect("binning 2");
    assert!((c2.x_rate - 0.0082).abs() < f64::EPSILON);
}

#[test]
fn stream_round_trip() {
    let mut store = CalibrationStore::new();
    store.set(
        &key(),
        CalibrationData {
            y_rate: f64::NAN,
            ..cal()
        },
    );
    let mut ms = Vec::new();
    store.save(&mut ms).expect("save");
    let back = CalibrationStore::load(ms.as_slice()).expect("load");
    let c = back.try_get(&key()).expect("entry");
    assert!(c.y_rate.is_nan());
    assert!(!c.has_dec_calibration());
}

#[test]
fn single_calibration_serialisation() {
    let json = CalibrationStore::serialize_calibration(&cal()).expect("json");
    assert_eq!(
        CalibrationStore::deserialize_calibration(&json).expect("parse"),
        cal()
    );
}

#[test]
fn key_is_normalised() {
    let mut store = CalibrationStore::new();
    store.set(&key(), cal());
    let k = key();
    assert!(
        store
            .try_get(&CalibrationKey {
                focal_length_mm: 240.0001,
                ..k.clone()
            })
            .is_some()
    );
    assert!(
        store
            .try_get(&CalibrationKey {
                mount_name: "Other".into(),
                ..k.clone()
            })
            .is_none()
    );
    assert!(
        store
            .try_get(&CalibrationKey {
                camera_name: "Other".into(),
                ..k.clone()
            })
            .is_none()
    );
    assert!(
        store
            .try_get(&CalibrationKey {
                profile_id: "p2".into(),
                ..k.clone()
            })
            .is_none()
    );
    assert!(
        store
            .try_get(&CalibrationKey {
                focal_length_mm: 250.0,
                ..k
            })
            .is_none()
    );
}

#[test]
fn lookup_checks_optics() {
    let mut store = CalibrationStore::new();
    store.set(&key(), cal());
    let o = optics();
    assert_eq!(
        store.lookup(&key(), &o).validity,
        CalibrationValidity::Valid
    );
    assert!(store.lookup(&key(), &o).usable().is_some());
    let small_pixel = GuideOptics {
        pixel_size_um: 2.9,
        ..o
    };
    assert_eq!(
        store.lookup(&key(), &small_pixel).validity,
        CalibrationValidity::PixelSizeChanged
    );
    assert!(store.lookup(&key(), &small_pixel).usable().is_none());
    assert_eq!(
        store
            .lookup(
                &key(),
                &GuideOptics {
                    focal_length_mm: 250.0,
                    ..o
                }
            )
            .validity,
        CalibrationValidity::FocalLengthChanged
    );
    assert_eq!(
        store
            .lookup(&key(), &GuideOptics { binning: 2, ..o })
            .validity,
        CalibrationValidity::BinningChanged
    );
    assert_eq!(
        store.lookup(&with_binning(&key(), 2), &o).validity,
        CalibrationValidity::NotFound
    );

    store.set(
        &key(),
        CalibrationData {
            x_rate: 0.0,
            ..cal()
        },
    );
    assert_eq!(
        store.lookup(&key(), &o).validity,
        CalibrationValidity::Invalid
    );
}

#[test]
fn remove_and_clear() {
    let mut store = CalibrationStore::new();
    store.set(&key(), cal());
    let p2 = CalibrationKey {
        profile_id: "p2".into(),
        ..key()
    };
    store.set(&p2, cal());
    assert_eq!(store.remove_profile("profile-1"), 1);
    assert_eq!(store.count(), 1);
    assert!(store.remove(&p2));
    assert_eq!(store.count(), 0);
    store.set(&key(), cal());
    store.clear();
    assert_eq!(store.entries().count(), 0);
}

#[test]
fn empty_and_future_versions() {
    assert_eq!(CalibrationStore::from_json("{}").expect("empty").count(), 0);
    assert!(CalibrationStore::from_json("{\"version\": 99, \"entries\": []}").is_err());
    assert!(CalibrationStore::from_json("not json").is_err());
}
