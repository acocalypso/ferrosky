// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2026 Christian Wöhrle
// Ported-From: celestia-atlas@679cb16d0e1d177ccf830db543d1245047f0674e tests/projection.test.js
// Ported-From: celestia-atlas@679cb16d0e1d177ccf830db543d1245047f0674e tests/reference-lines.test.js
// Ported-From: celestia-atlas@679cb16d0e1d177ccf830db543d1245047f0674e tests/landscape.test.js
// Ported-From: celestia-atlas@679cb16d0e1d177ccf830db543d1245047f0674e tests/constellations.test.js

use super::*;
use ferrosky_core::{coords::Site, units::Angle};
use jiff::Timestamp;
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Scene {
    width: u32,
    height: u32,
    at: i64,
    latitude_deg: f64,
    longitude_deg: f64,
    ra_deg: f64,
    dec_deg: f64,
    fov_deg: f64,
    aligned: bool,
    rotation: f64,
    mirror: bool,
    objects: Vec<(String, f64, f64, f64, f64)>,
}

#[test]
fn javascript_label_positions_and_inverse() {
    let scenes: Vec<Scene> =
        serde_json::from_str(include_str!("../../../tools/atlas-parity/scenes.json")).unwrap();
    assert_eq!(scenes.len(), 50);
    let mut count = 0;
    for scene in scenes {
        let mut view = View {
            center: j2000(scene.ra_deg, scene.dec_deg),
            fov: scene.fov_deg,
            rotation: scene.rotation,
            mirror: scene.mirror,
            canvas: [scene.width, scene.height],
        };
        if scene.aligned {
            let site = Site {
                latitude: Angle::from_deg(scene.latitude_deg),
                longitude: Angle::from_deg(scene.longitude_deg),
                elevation_m: 100.,
            };
            view = Projection::align(view, &site, Timestamp::from_millisecond(scene.at).unwrap())
                .unwrap();
        }
        let camera = Projection::new(view).unwrap();
        for (name, ra, dec, x, y) in scene.objects {
            let [u, v] = camera.project(j2000(ra, dec)).unwrap();
            assert!(
                (x - u).hypot(y - v) < 0.5,
                "{name} expected {x},{y} got {u},{v}"
            );
            let sky = camera.unproject([u, v]);
            assert!((sky.dec_deg - dec).abs() < 1e-8);
            assert!(((sky.ra_deg - ra + 180.).rem_euclid(360.) - 180.).abs() < 1e-7);
            count += 1;
        }
    }
    assert_eq!(count, 1433);
}

#[test]
fn orientation_and_rear_clipping() {
    let view = View {
        center: j2000(0., 0.),
        canvas: [400, 800],
        fov: 90.,
        rotation: 0.,
        mirror: false,
    };
    let p = Projection::new(view).unwrap();
    assert!(p.project(j2000(180., 0.)).is_none());
    assert!((p.project(j2000(45., 0.)).unwrap()[0] - 400.).abs() < 1e-9);
    assert!(p.axes(view.center, 1., 2., 0.).unwrap()[0][1] < 0.);
    assert!(p.extent(180.).is_none());
    let p = Projection::new(View {
        mirror: true,
        rotation: 31.,
        ..view
    })
    .unwrap();
    assert!((p.camera_rotation(21., Convention::NorthThroughEast) - 10.).abs() < 1e-9);
    assert!((p.camera_rotation(21., Convention::Clockwise) - 52.).abs() < 1e-9);
    assert!((p.camera_rotation(21., Convention::Counterclockwise) - 10.).abs() < 1e-9);
}

#[test]
fn horizon_points_may_come_in_any_order_and_close_the_circle() {
    let site = Site {
        latitude: Angle::from_deg(48.),
        longitude: Angle::from_deg(10.),
        elevation_m: 320.,
    };
    let points = [(270., 33.), (269., 27.), (360., 13.), (0., 10.)];
    let horizon = landscape::Horizon::new(
        &site,
        Timestamp::from_millisecond(1_770_000_000_000).unwrap(),
        points
            .map(|(azimuth_deg, altitude_deg)| landscape::HorizonPoint {
                azimuth_deg,
                altitude_deg,
            })
            .to_vec(),
    )
    .unwrap();
    for (azimuth, altitude) in [(269.5, 30.), (315., 23.), (0., 10.), (360., 10.)] {
        let found = horizon.altitude(azimuth);
        assert!((found - altitude).abs() < 1e-9, "{azimuth}: {found}");
    }
}

#[test]
fn horizon_clips_constellations_across_azimuth_zero() {
    let site = Site {
        latitude: Angle::from_deg(48.),
        longitude: Angle::from_deg(10.),
        elevation_m: 320.,
    };
    let horizon = landscape::Horizon::new(
        &site,
        Timestamp::from_millisecond(1_770_000_000_000).unwrap(),
        [350., 10.]
            .map(|azimuth_deg| landscape::HorizonPoint {
                azimuth_deg,
                altitude_deg: 5.,
            })
            .to_vec(),
    )
    .unwrap();
    let low = horizon.direction(359., 1.);
    let high = horizon.direction(1., 13.);
    assert!(!horizon.visible(low) && horizon.visible(high));
    let segment = constellations::clip([low, high], |p| horizon.visible(p)).unwrap();
    assert!((horizon.horizontal(segment[0])[1] - 5.).abs() < 0.01);
    assert_eq!(segment[1], high);
    assert!(constellations::clip([low, low], |p| horizon.visible(p)).is_none());
    assert_eq!(
        constellations::clip([high, high], |p| horizon.visible(p)),
        Some([high, high])
    );
}

#[test]
fn reference_great_circles() {
    use reference_lines::Plane;
    assert!((Plane::Ecliptic.point(90., 0.).dec_deg - 23.439_291_111).abs() < 1e-8);
    let center = Plane::Galactic.point(0., 0.);
    let equinox = Plane::Ecliptic.point(0., 0.);
    assert!(equinox.ra_deg.abs() < 1e-10 && equinox.dec_deg.abs() < 1e-10);
    assert!((center.ra_deg - 266.4051).abs() < 2e-4);
    assert!((center.dec_deg + 28.936_175).abs() < 1e-4);
    let north = Plane::Galactic.point(0., 90.);
    assert!((north.ra_deg - 192.859_48).abs() < 1e-4 && (north.dec_deg - 27.128_25).abs() < 1e-4);
}

#[cfg(feature = "atlas-render")]
mod golden;

#[test]
fn landscape_faces_and_swapped_axes() {
    let survey = ferrosky_hips::Config::new("local", "local", 0)
        .validate()
        .unwrap();
    let pixel = |az: f64, alt: f64| {
        let mut direction = j2000(-az, alt);
        direction.frame = EquatorialFrame::Icrs;
        survey.locate(direction, 0).unwrap()
    };
    let mut faces = std::collections::BTreeSet::new();
    for altitude in (-85..=85).step_by(5) {
        for azimuth in (0..360).step_by(5) {
            let cell = pixel(f64::from(azimuth), f64::from(altitude));
            assert!(cell.column < 512 && cell.row < 512);
            faces.insert(cell.tile.index());
        }
    }
    assert_eq!(faces.len(), 12);
    assert_eq!(pixel(90., 0.).tile.index(), 7);
    assert_eq!(pixel(270., 0.).tile.index(), 5);
    for (az, alt, expected) in [
        (0., 0., (4, 255, 256)),
        (180., 35., (6, 476, 476)),
        (22.5, 60., (3, 268, 430)),
        (22.5, -60., (11, 81, 243)),
    ] {
        let cell = pixel(az, alt);
        assert_eq!((cell.tile.index(), cell.column, cell.row), expected);
    }
}

#[test]
fn opaque_panorama_masks_objects_even_above_the_horizon() {
    let site = Site {
        latitude: Angle::from_deg(48.),
        longitude: Angle::from_deg(10.),
        elevation_m: 320.,
    };
    let mut h = landscape::Horizon::new(&site, Timestamp::UNIX_EPOCH, vec![]).unwrap();
    let east = h.direction(90., 10.);
    let west = h.direction(270., 10.);
    assert!(h.visible(east) && h.visible(west));
    let mut mask = vec![0; 1024 * 512];
    for row in mask.as_chunks_mut::<1024>().0 {
        row[..512].fill(255);
    }
    h.set_mask(Some(mask.into()));
    assert!(!h.visible(east) && h.visible(west));
    h.set_offset(180.);
    assert!(h.visible(east) && !h.visible(west));
    assert!((h.panorama_x(90.) - 0.75).abs() < f64::EPSILON);
    h.set_mask(None);
    assert!(h.visible(east));
}
