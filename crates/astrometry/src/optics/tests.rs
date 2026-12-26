// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2026 Christian Wöhrle
// Ported-From: celestia-atlas@679cb16d0e1d177ccf830db543d1245047f0674e tests/optics.test.js

use ferrosky_core::coords::{Epoch, Equatorial};
use ferrosky_core::units::Angle;

use super::{ImagingTrain, OpticsError, calculate_camera_field_of_view, mosaic_panels};

const TRAIN: ImagingTrain = ImagingTrain {
    sensor_width_px: 6248.0,
    sensor_height_px: 4176.0,
    pixel_size_microns: 3.76,
    focal_length_mm: 500.0,
    aperture_mm: Some(100.0),
};

#[test]
fn derives_exact_camera_geometry_from_physical_imaging_train_inputs() {
    let field = calculate_camera_field_of_view(&TRAIN).unwrap();
    assert!((field.sensor_width_mm - 23.492_48).abs() < 1e-12);
    assert!((field.sensor_height_mm - 15.701_76).abs() < 1e-12);
    assert!((field.width_deg - 2.691_544_829_947_601_7).abs() < 1e-12);
    assert!((field.height_deg - 1.799_141_310_982_619_3).abs() < 1e-12);
    assert!((field.diagonal_deg - 3.237_119_538_045_212_7).abs() < 1e-12);
    assert!((field.pixel_scale_arcsec_per_pixel - 1.551_111_342_970_855).abs() < 1e-12);
    assert_eq!(field.focal_ratio, Some(5.0));
}

#[test]
fn aperture_changes_focal_ratio_without_changing_angular_field() {
    let first = calculate_camera_field_of_view(&TRAIN).unwrap();
    let second = calculate_camera_field_of_view(&ImagingTrain {
        aperture_mm: Some(125.0),
        ..TRAIN
    })
    .unwrap();
    assert_eq!(first.width_deg.to_bits(), second.width_deg.to_bits());
    assert_eq!(first.height_deg.to_bits(), second.height_deg.to_bits());
    assert_eq!(second.focal_ratio, Some(4.0));
}

#[test]
fn allows_omitted_aperture_because_it_is_not_part_of_fov_geometry() {
    let field = calculate_camera_field_of_view(&ImagingTrain {
        aperture_mm: None,
        ..TRAIN
    })
    .unwrap();
    assert_eq!(field.focal_ratio, None);
    assert!(field.width_deg > 0.0);
}

#[test]
fn rejects_non_positive_and_non_finite_physical_inputs() {
    let bad = [
        ImagingTrain {
            sensor_width_px: 0.0,
            ..TRAIN
        },
        ImagingTrain {
            sensor_width_px: 6248.5,
            ..TRAIN
        },
        ImagingTrain {
            sensor_height_px: -1.0,
            ..TRAIN
        },
        ImagingTrain {
            pixel_size_microns: f64::NAN,
            ..TRAIN
        },
        ImagingTrain {
            focal_length_mm: f64::INFINITY,
            ..TRAIN
        },
        ImagingTrain {
            aperture_mm: Some(0.0),
            ..TRAIN
        },
    ];
    for train in bad {
        assert!(calculate_camera_field_of_view(&train).is_err(), "{train:?}");
    }
    assert_eq!(
        calculate_camera_field_of_view(&ImagingTrain {
            sensor_width_px: 6248.5,
            ..TRAIN
        }),
        Err(OpticsError::NotInteger("sensor width"))
    );
}

fn equatorial(ra_deg: f64, dec_deg: f64) -> Equatorial {
    Equatorial {
        ra: Angle::from_deg(ra_deg),
        dec: Angle::from_deg(dec_deg),
        epoch: Epoch::J2000,
    }
}

#[test]
fn mosaic_layout_is_centred_and_overlaps_as_requested() {
    let field = calculate_camera_field_of_view(&TRAIN).unwrap();
    let single = mosaic_panels(equatorial(10.0, 20.0), &field, 1, 1, 0.2, 0.0).unwrap();
    assert!((single[0].center.ra.deg() - 10.0).abs() < 1e-12);
    assert!((single[0].center.dec.deg() - 20.0).abs() < 1e-12);

    // On the celestial equator at position angle zero, columns step along RA by width*(1-overlap).
    let grid = mosaic_panels(equatorial(100.0, 0.0), &field, 3, 2, 0.1, 0.0).unwrap();
    assert_eq!(grid.len(), 6);
    let expected = field.width_deg * 0.9;
    let (a, b) = (grid[0].center, grid[1].center);
    assert!(((b.ra.deg() - a.ra.deg()) - expected).abs() < 1e-3 * expected);
    assert!((grid[1].center.dec.deg() + field.height_deg * 0.45).abs() < 1e-3);
    assert!((grid[4].center.ra.deg() - 100.0).abs() < 1e-9);

    // Rotating the camera by 90 degrees swaps the stepping axes.
    let rotated = mosaic_panels(equatorial(100.0, 0.0), &field, 2, 1, 0.0, 90.0).unwrap();
    assert!((rotated[0].center.ra.deg() - 100.0).abs() < 1e-9);
    assert!((rotated[1].center.dec.deg() - rotated[0].center.dec.deg()).abs() > 2.6);

    assert!(mosaic_panels(equatorial(0.0, 0.0), &field, 0, 1, 0.0, 0.0).is_none());
    assert!(mosaic_panels(equatorial(0.0, 0.0), &field, 1, 1, 1.0, 0.0).is_none());
}
