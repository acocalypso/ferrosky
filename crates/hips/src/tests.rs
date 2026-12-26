// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2026 Christian Wöhrle
// Ported-From: celestia-atlas@679cb16d0e1d177ccf830db543d1245047f0674e tests/sky-survey.test.js
// Ported-From: celestia-atlas@679cb16d0e1d177ccf830db543d1245047f0674e tests/sky-survey-sources.test.js

use super::*;
use ferrosky_astrometry::coords_atlas::{EquatorialCoordinates, EquatorialFrame};

fn fixture() -> Config<'static> {
    Config::new(" dss ", " https://example.test/dss/// ", 8)
}

fn icrs(ra_deg: f64, dec_deg: f64) -> EquatorialCoordinates {
    EquatorialCoordinates {
        ra_deg,
        dec_deg,
        frame: EquatorialFrame::Icrs,
    }
}

#[test]
fn metadata_and_paths() {
    let mut config = fixture();
    config.format = " JPEG ";
    config.frame = "j2000";
    let survey = config.validate().unwrap();
    let tile = Tile::new(6, 10302).unwrap();
    assert_eq!(survey.key(), "dss");
    assert_eq!(tile.key(), "6:10302");
    assert_eq!(tile.allsky_key(), "allsky:6:10302");
    assert_eq!(
        survey.url(tile).unwrap(),
        "https://example.test/dss/Norder6/Dir10000/Npix10302.jpg"
    );
    assert!(Tile::new(2, 192).is_err());
    assert!(Tile::new(25, 0).is_err());
    assert!(Tile::new(24, (12u64 << 48) - 1).is_ok());
    assert!(survey.url(Tile::new(9, 0).unwrap()).is_err());
    for bad in [
        Config {
            min_order: 9,
            ..config.clone()
        },
        Config {
            max_order: 25,
            ..config.clone()
        },
        Config {
            key: " ",
            ..config.clone()
        },
        Config {
            url: "/",
            ..config.clone()
        },
        Config {
            tile_width: 3,
            ..config.clone()
        },
        Config {
            tile_width: 4096,
            ..config.clone()
        },
        Config {
            frame: "ecliptic",
            ..config.clone()
        },
        Config {
            format: "gif",
            ..config.clone()
        },
        Config {
            blend_start: 10.,
            ..config.clone()
        },
        Config {
            blend_full: f64::NAN,
            ..config
        },
    ] {
        assert!(bad.validate().is_err());
    }
}

#[test]
fn order_and_allsky_use_the_unclamped_scale() {
    let survey = Config {
        min_order: 3,
        ..fixture()
    }
    .validate()
    .unwrap();
    let preview = Config {
        tile_width: 64,
        ..fixture()
    }
    .validate()
    .unwrap()
    .pixel_scale(3)
    .unwrap();
    let boundary = 2. * (64. * preview.to_radians().tan()).atan().to_degrees();
    assert_eq!(survey.select_order(130., 128), Ok(3));
    assert!(survey.allsky_sufficient(130., 128, 64).unwrap());
    assert!(survey.allsky_sufficient(boundary, 128, 64).unwrap());
    assert!(!survey.allsky_sufficient(boundary * 0.99, 128, 64).unwrap());
    assert!(!survey.allsky_sufficient(boundary, 256, 64).unwrap());
    assert!(survey.allsky_sufficient(boundary, 256, 128).unwrap());
    for order in 3..=8 {
        let scale = survey.pixel_scale(order).unwrap();
        let fov = 2. * (400. * scale.to_radians().tan()).atan().to_degrees();
        assert_eq!(survey.select_order(fov, 800), Ok(order));
        assert_eq!(survey.select_order(fov * 0.99, 800), Ok((order + 1).min(8)));
    }
    assert!(survey.select_order(180., 128).is_err());
    assert!(survey.select_order(1., 0).is_err());
    for (fov, opacity) in [(0., 1.), (10., 1.), (15., 0.5), (20., 0.), (90., 0.)] {
        assert_eq!(survey.opacity(fov), Ok(opacity));
    }
}

#[test]
fn budget_includes_the_preview_once() {
    let survey = fixture().validate().unwrap();
    let count = |o: u8| 1usize << o;
    assert_eq!(
        survey.fit_budget(4, 12, true, count),
        Ok(Budget {
            target: 3,
            preview: 2,
            required: 12
        })
    );
    assert_eq!(survey.fit_budget(4, 16, false, count).unwrap().target, 4);
    assert_eq!(survey.fit_budget(4, 1, true, |_| 2).unwrap().required, 2);
    assert!(survey.fit_budget(4, 0, true, count).is_err());
}

#[test]
fn nested_tiles_and_swapped_pixels_match_astropy() {
    for (frame, ra, dec, index, col, row) in [
        ("ICRS", 12.3, -17.2, 263, 0, 1),
        ("ICRS", 123.4, 56.7, 114, 3, 1),
        ("ICRS", 359.999, -20., 259, 3, 3),
        ("ICRS", 217.42, -13.81, 699, 0, 3),
        ("ICRS", 83.82, -5.39, 334, 3, 3),
        ("GALACTIC", 12.3, -17.2, 578, 0, 2),
        ("GALACTIC", 123.4, 56.7, 83, 0, 2),
        ("GALACTIC", 274.733, -13.835, 281, 2, 2),
        ("GALACTIC", 217.42, -13.81, 217, 0, 3),
    ] {
        let survey = Config {
            frame,
            tile_width: 4,
            ..fixture()
        }
        .validate()
        .unwrap();
        let m = survey.locate(icrs(ra, dec), 3).unwrap();
        assert_eq!((m.tile.index(), m.column, m.row), (index, col, row));
    }
}

#[test]
fn inverse_mesh_and_parentage() {
    for frame in ["ICRS", "Galactic"] {
        let survey = Config {
            frame,
            max_order: 24,
            ..fixture()
        }
        .validate()
        .unwrap();
        for output in [EquatorialFrame::Icrs, EquatorialFrame::J2000] {
            for face in 0..12 {
                for (u, v) in [(0.01, 0.99), (0.5, 0.5), (0.91, 0.04)] {
                    let tile = Tile::new(5, face * 1024 + 317).unwrap();
                    let point = survey.direction(tile, u, v, output).unwrap();
                    let m = survey.locate(point, 5).unwrap();
                    assert_eq!(m.tile, tile);
                    assert!((m.x + 0.5 - 512. * u).abs() < 0.001);
                    assert!((m.y + 0.5 - 512. * v).abs() < 0.001);
                }
            }
        }
        for p in [
            icrs(359.999, -20.),
            icrs(10., 89.),
            icrs(195., -82.),
            icrs(0., 0.),
            icrs(23., 90.),
        ] {
            for order in 1..=24 {
                let child = survey.locate(p, order).unwrap();
                assert_eq!(
                    child.tile.parent(),
                    Some(survey.locate(p, order - 1).unwrap().tile)
                );
            }
        }
    }
}

#[test]
fn frame_bias_preserves_the_same_sky_direction() {
    use ferrosky_astrometry::coords_atlas::transform_equatorial_vector_frame;
    let point = icrs(51.88825, 20.168_138_9);
    let (sin_ra, cos_ra) = point.ra_deg.to_radians().sin_cos();
    let (sin_dec, cos_dec) = point.dec_deg.to_radians().sin_cos();
    let [x, y, z] = transform_equatorial_vector_frame(
        [cos_dec * cos_ra, cos_dec * sin_ra, sin_dec],
        point.frame,
        EquatorialFrame::J2000,
    )
    .unwrap();
    let equivalent = EquatorialCoordinates {
        ra_deg: y.atan2(x).to_degrees(),
        dec_deg: z.atan2(x.hypot(y)).to_degrees(),
        frame: EquatorialFrame::J2000,
    };
    for frame in ["ICRS", "Galactic"] {
        let survey = Config {
            frame,
            max_order: 9,
            ..fixture()
        }
        .validate()
        .unwrap();
        let left = survey.locate(point, 9).unwrap();
        let right = survey.locate(equivalent, 9).unwrap();
        assert_eq!(left.tile, right.tile);
        assert!((left.x - right.x).abs() < 1e-7 && (left.y - right.y).abs() < 1e-7);
    }
}

#[test]
fn discovery_matches_reference_rasters() {
    let mut config = fixture();
    config.tile_width = 4;
    let survey = config.validate().unwrap();
    let ids = |canvas, width, order, center, fov, rotation, step| {
        let view = View {
            canvas,
            center,
            fov,
            rotation,
            mirror: false,
        };
        survey
            .viewport(view, width)
            .unwrap()
            .discover(order, step, |_, _| true)
            .unwrap()
            .into_iter()
            .map(Tile::index)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        ids([390, 844], 31, 3, icrs(217.42, -13.81), 32., 27., 1),
        [
            128, 129, 130, 131, 132, 134, 136, 137, 385, 388, 389, 400, 401, 402, 403, 404, 405,
            406, 407, 413, 482, 488, 489, 490, 491, 492, 494, 675, 676, 677, 678, 679, 681, 683,
            684, 685, 686, 687, 688, 689, 690, 691, 694, 695, 696, 697, 698, 699, 700, 701, 702,
            703
        ]
    );
    assert_eq!(
        ids([844, 390], 47, 4, icrs(12.3, 47.5), 58., -41., 1),
        [
            107, 108, 109, 110, 111, 138, 139, 141, 142, 143, 147, 149, 150, 151, 152, 153, 154,
            155, 156, 157, 158, 159, 160, 161, 162, 163, 164, 165, 166, 167, 168, 169, 170, 171,
            172, 173, 174, 175, 176, 177, 178, 179, 180, 181, 182, 183, 184, 185, 186, 187, 188,
            189, 190, 191, 192, 193, 194, 195, 196, 197, 198, 199, 200, 201, 202, 203, 204, 205,
            206, 207, 210, 216, 218, 219, 224, 225, 226, 227, 228, 229, 230, 231, 232, 233, 234,
            236, 240, 241, 242, 836, 837, 838, 839, 844, 845, 848, 849, 850, 851, 852, 853, 854,
            855, 856, 857, 858, 859, 860, 861, 862, 863, 881, 884, 885, 887, 1231, 1242, 1243,
            1246, 1247, 1253, 1255, 1261, 1263, 1264, 1265, 1266, 1267, 1268, 1269, 1270, 1271,
            1272, 1273, 1274, 1275, 1276, 1277, 1278, 1279
        ]
    );
    for (step, expected) in [(4, vec![49, 50, 51]), (1, vec![48, 49, 50, 51])] {
        assert_eq!(
            ids([160, 100], 100, 2, icrs(315.144, 21.), 5., 198., step),
            expected
        );
    }
}

#[test]
fn raster_matches_reference_rgba_in_chunks() {
    let mut config = fixture();
    config.tile_width = 4;
    let survey = config.validate().unwrap();
    for (canvas, width, order, center, fov, rotation, expected) in [
        (
            [390, 844],
            31,
            3,
            icrs(217.42, -13.81),
            32.,
            27.,
            373_259_574,
        ),
        (
            [844, 390],
            47,
            4,
            icrs(12.3, 47.5),
            58.,
            -41.,
            2_607_825_309,
        ),
    ] {
        let view = survey
            .viewport(
                View {
                    canvas,
                    center,
                    fov,
                    rotation,
                    mirror: false,
                },
                width,
            )
            .unwrap();
        let [w, h] = view.size();
        let images: Vec<_> = view
            .discover(order, 1, |_, _| true)
            .unwrap()
            .into_iter()
            .map(|tile| {
                // JS reference input byte i = (31*i + tileIndex) % 256.
                let data: [[u8; 4]; 16] = std::array::from_fn(|i| {
                    std::array::from_fn(|c| {
                        ((i * 4 + c) * 31 + usize::try_from(tile.index()).unwrap()).to_le_bytes()[0]
                    })
                });
                (tile, data)
            })
            .collect();
        let mut raster = view.raster(order, order).unwrap();
        for (tile, data) in &images {
            raster
                .insert(Source::Detail(*tile), data, 4, [0, 0], 4)
                .unwrap();
        }
        let mut pixels = vec![[0; 4]; (w * h) as usize];
        let mut coverage = Coverage::default();
        for (start, chunk) in (0..h).step_by(8).zip(pixels.chunks_mut(w as usize * 8)) {
            raster
                .rows(start, chunk, |_, _| true, &mut coverage)
                .unwrap();
        }
        assert!(coverage.missing.is_empty());
        assert_eq!(coverage.used.len(), images.len());
        let checksum = pixels.iter().flatten().fold(0u32, |sum, &byte| {
            sum.wrapping_mul(31).wrapping_add(u32::from(byte))
        });
        assert_eq!(checksum, expected);
    }
}

#[test]
fn parent_and_allsky_fill_gaps_without_hiding_demand() {
    let survey = fixture().validate().unwrap();
    let view = survey
        .viewport(
            View {
                canvas: [160, 100],
                center: icrs(315.144, 21.),
                fov: 5.,
                rotation: 198.,
                mirror: false,
            },
            100,
        )
        .unwrap();
    assert_eq!(view.size(), [100, 63]);
    assert!(view.discover(2, 0, |_, _| true).is_err());
    let mut raster = view.raster(2, 1).unwrap();
    let gap = Tile::new(2, 48).unwrap();
    let parent = Source::Detail(gap.parent().unwrap());
    let preview = Source::Allsky(gap);
    let sheet = [[0; 4], [0; 4], [0; 4], [1, 2, 3, 255]];
    for id in 49..=51 {
        raster
            .insert(
                Source::Detail(Tile::new(2, id).unwrap()),
                &[[9; 4]],
                1,
                [0, 0],
                1,
            )
            .unwrap();
    }
    raster.insert(parent, &[[7; 4]], 1, [0, 0], 1).unwrap();
    let mut output = vec![[0; 4]; 6300];
    let mut coverage = Coverage::default();
    raster
        .rows(0, &mut output, |_, _| true, &mut coverage)
        .unwrap();
    assert!(coverage.used.contains(&parent));
    assert_eq!(coverage.missing, [gap].into());
    assert!(output.contains(&[7; 4]));
    assert!(raster.insert(preview, &sheet, 0, [0, 0], 1).is_err());
    assert!(
        raster
            .insert(preview, &sheet, 2, [1, usize::MAX], 1)
            .is_err()
    );
    raster.insert(preview, &sheet, 2, [1, 1], 1).unwrap();
    coverage = Coverage::default();
    raster
        .rows(0, &mut output, |_, _| true, &mut coverage)
        .unwrap();
    assert_eq!(coverage.missing, [gap].into());
    assert!(!coverage.used.contains(&parent));
    assert!(output.contains(&sheet[3]));
    raster
        .insert(Source::Detail(gap), &[[8; 4]], 1, [0, 0], 1)
        .unwrap();
    coverage = Coverage::default();
    raster
        .rows(0, &mut output, |_, _| true, &mut coverage)
        .unwrap();
    assert!(coverage.missing.is_empty());
    assert!(!coverage.used.contains(&preview));
    assert!(output.contains(&[8; 4]));
    assert!(
        raster
            .rows(1, &mut output, |_, _| true, &mut coverage)
            .is_err()
    );
    raster
        .rows(0, &mut output, |_, _| false, &mut coverage)
        .unwrap();
    assert!(output.iter().all(|p| *p == [0; 4]));
}

// Metadata parity only. This fixture does not enable another remote host.
#[test]
fn narrowband_source_geometry() {
    let mut cfg = Config::new("nsns", "https://www.simg.de/nebulae3/dr0_2/ohs8", 6);
    cfg.format = "png";
    let survey = cfg.validate().unwrap();
    assert_eq!(survey.frame(), Frame::Icrs);
    assert_eq!(survey.width(), 512);
    assert_ne!(survey.key(), fixture().validate().unwrap().key());
    assert_eq!(
        survey.url(Tile::new(0, 0).unwrap()).unwrap(),
        "https://www.simg.de/nebulae3/dr0_2/ohs8/Norder0/Dir0/Npix0.png"
    );
    assert!(survey.url(Tile::new(6, 0).unwrap()).is_ok());
    assert!(survey.url(Tile::new(7, 0).unwrap()).is_err());
}
