// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Incidents/IncidentImagesTests.cs

//! Port of `Incidents/IncidentImagesTests.cs`: the recorder's image helpers, the trigger table
//! and the FITS writer.

use std::collections::HashMap;

use ferrosky_guide_engine::core::{GuideFrame, GuidePoint};
use ferrosky_guide_engine::guiding::{GuideErrorCode, StarInfo};
use ferrosky_guide_engine::imaging::fits_writer::{self, FitsHdu};
use ferrosky_guide_engine::incidents::recorder::IncidentRecorder;
use ferrosky_guide_engine::incidents::{IncidentFrameRecord, IncidentKind};
use ferrosky_guide_engine::simulation::DotnetRandom;

fn context_binning_gives_about_480_pixels(width: i32, height: i32, expected: i32) {
    assert_eq!(IncidentRecorder::context_binning(width, height), expected);
}

#[test]
fn context_binning_gives_about_480_pixels_1936_1216_4() {
    context_binning_gives_about_480_pixels(1936, 1216, 4);
}

#[test]
fn context_binning_gives_about_480_pixels_1280_960_3() {
    context_binning_gives_about_480_pixels(1280, 960, 3);
}

#[test]
fn context_binning_gives_about_480_pixels_640_480_1() {
    context_binning_gives_about_480_pixels(640, 480, 1);
}

#[test]
fn context_binning_gives_about_480_pixels_3096_2080_6() {
    context_binning_gives_about_480_pixels(3096, 2080, 6);
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "C# (ushort) casts"
)]
fn binning_is_the_rounded_mean_of_whole_blocks(binning: i32) {
    let mut frame = GuideFrame::new(23, 14);
    let mut rng = DotnetRandom::new(binning);
    for p in &mut frame.pixels {
        *p = rng.next_range(0, 65536) as u16;
    }

    let binned = IncidentRecorder::bin_mean(&frame, binning, None);

    let (bw, bh) = (23 / binning, 14 / binning);
    assert_eq!(binned.len(), (bw * bh) as usize);
    for by in 0..bh {
        for bx in 0..bw {
            let mut sum: i64 = 0;
            for y in 0..binning {
                for x in 0..binning {
                    sum += i64::from(frame[(bx * binning + x, by * binning + y)]);
                }
            }

            #[allow(clippy::cast_precision_loss, reason = "C# (double)sum")]
            let mean = (sum as f64 / f64::from(binning * binning)).round();
            assert_eq!(binned[(by * bw + bx) as usize], mean as u16);
        }
    }
}

#[test]
fn binning_is_the_rounded_mean_of_whole_blocks_1() {
    binning_is_the_rounded_mean_of_whole_blocks(1);
}

#[test]
fn binning_is_the_rounded_mean_of_whole_blocks_3() {
    binning_is_the_rounded_mean_of_whole_blocks(3);
}

#[test]
fn binning_is_the_rounded_mean_of_whole_blocks_4() {
    binning_is_the_rounded_mean_of_whole_blocks(4);
}

#[test]
fn binning_is_the_rounded_mean_of_whole_blocks_5() {
    binning_is_the_rounded_mean_of_whole_blocks(5);
}

#[allow(clippy::too_many_arguments, reason = "the C# StarInfo constructor")]
fn star(
    x: f64,
    y: f64,
    snr: f64,
    mass: f64,
    hfd: f64,
    is_primary: bool,
    used: bool,
    weight: f64,
    reject_reason: Option<&str>,
) -> StarInfo {
    StarInfo {
        x,
        y,
        snr,
        mass,
        hfd,
        is_primary,
        used,
        weight,
        reject_reason: reject_reason.map(str::to_owned),
    }
}

#[test]
#[allow(clippy::cast_possible_truncation, reason = "C# (ushort)i")]
fn crops_follow_the_primary_and_the_secondaries_and_stay_inside_the_frame() {
    let mut frame = GuideFrame::new(200, 100);
    for (i, p) in frame.pixels.iter_mut().enumerate() {
        *p = i as u16;
    }

    let record = IncidentFrameRecord {
        star: Some(GuidePoint::new(100.4, 50.6)),
        stars: vec![
            star(3.0, 97.0, 10.0, 1.0, 2.0, false, true, 1.0, None),
            star(100.4, 50.6, 30.0, 1.0, 2.0, true, true, 1.0, None),
            star(150.0, 20.0, 10.0, 1.0, 2.0, false, false, 0.0, Some("Miss")),
        ],
        ..IncidentFrameRecord::default()
    };

    let crops = IncidentRecorder::crops(&frame, &record, 20);

    let shape: Vec<_> = crops
        .iter()
        .map(|c| (c.star, c.width, c.x0, c.y0))
        .collect();
    assert_eq!(
        shape,
        vec![(1, 41, 80, 31), (0, 31, 0, 69), (2, 31, 135, 5)]
    );
    assert_eq!(crops[0].pixels[0], frame[(80, 31)]);
    assert_eq!(*crops[1].pixels.last().unwrap(), frame[(30, 99)]);
    assert_eq!(
        IncidentRecorder::crops(&frame, &record, 60)[0].width,
        95,
        "at most 95 px"
    );
    let lost = IncidentFrameRecord {
        star: None,
        stars: Vec::new(),
        lock: Some(GuidePoint::new(10.0, 10.0)),
        ..record
    };
    let crops = IncidentRecorder::crops(&frame, &lost, 15);
    assert_eq!(crops.len(), 1);
    assert!(
        crops[0].x0 == 0 && crops[0].y0 == 0,
        "a lost star's crop shows the lock position"
    );
}

#[test]
fn alert_codes_map_to_the_trigger_table() {
    let expected: HashMap<GuideErrorCode, IncidentKind> = [
        (GuideErrorCode::StarLost, IncidentKind::StarLost),
        (GuideErrorCode::StarReacquireTimeout, IncidentKind::StarLost),
        (GuideErrorCode::RunawayDetected, IncidentKind::Runaway),
        (
            GuideErrorCode::MountNotResponding,
            IncidentKind::MountNotResponding,
        ),
        (GuideErrorCode::SettleTimeout, IncidentKind::SettleTimeout),
        (
            GuideErrorCode::CameraCaptureFailed,
            IncidentKind::CameraFailure,
        ),
        (
            GuideErrorCode::CameraReconnecting,
            IncidentKind::CameraFailure,
        ),
        (GuideErrorCode::CameraFailed, IncidentKind::CameraFailure),
        (GuideErrorCode::MountSlewing, IncidentKind::MountPaused),
        (GuideErrorCode::MountParked, IncidentKind::MountPaused),
        (GuideErrorCode::MountTrackingOff, IncidentKind::MountPaused),
        (GuideErrorCode::MountDisconnected, IncidentKind::MountPaused),
        (
            GuideErrorCode::CalibrationFailedRaNoMove,
            IncidentKind::CalibrationFailed,
        ),
        (
            GuideErrorCode::CalibrationFailedDecNoMove,
            IncidentKind::CalibrationFailed,
        ),
        (
            GuideErrorCode::CalibrationFailedBacklash,
            IncidentKind::CalibrationFailed,
        ),
        (
            GuideErrorCode::CalibrationFailedStarLost,
            IncidentKind::CalibrationFailed,
        ),
        (
            GuideErrorCode::PulseLimitReached,
            IncidentKind::PulseLimited,
        ),
        (
            GuideErrorCode::PulseOutputFailed,
            IncidentKind::PulseOutputFailed,
        ),
        (
            GuideErrorCode::DecFlipCorrected,
            IncidentKind::DecFlipCorrected,
        ),
    ]
    .into_iter()
    .collect();

    for code in GuideErrorCode::ALL {
        assert_eq!(
            IncidentRecorder::kind_of(code),
            expected.get(&code).copied(),
            "{code:?}"
        );
    }
}

#[test]
fn fits_writer_writes_a_primary_hdu_and_extensions_with_keywords() {
    let a = GuideFrame::from_pixels(3, 2, vec![0, 1, 32767, 32768, 65534, 65535]).unwrap();
    let b = GuideFrame::from_pixels(2, 2, vec![7, 8, 9, 10]).unwrap();
    let mut ms: Vec<u8> = Vec::new();
    fits_writer::write(
        &mut ms,
        &[
            FitsHdu {
                frame: &a,
                keywords: vec![("OBJECT".to_owned(), fits_writer::quote("it's a star"))],
            },
            FitsHdu {
                frame: &b,
                keywords: vec![("EXPTIME".to_owned(), "2.5".to_owned())],
            },
        ],
    )
    .unwrap();

    assert_eq!(ms.len() % fits_writer::BLOCK_SIZE, 0);
    assert!(
        std::str::from_utf8(&ms[..30])
            .unwrap()
            .starts_with("SIMPLE  =                    T")
    );
    let hdus = read_fits(&ms);
    assert_eq!(hdus.len(), 2);
    assert_eq!(hdus[0].1, a.pixels);
    assert_eq!(
        hdus[0].0["OBJECT"], "it''s a star",
        "quotes are doubled inside FITS strings"
    );
    assert_eq!(hdus[1].0["XTENSION"], "IMAGE");
    assert_eq!(hdus[1].0["EXPTIME"], "2.5");
    assert_eq!(hdus[1].1, b.pixels);
    assert_eq!(fits_writer::quote(&"x".repeat(100)).len(), 68);
    assert_eq!(
        fits_writer::hdu_size(3, 2, 1),
        2 * fits_writer::BLOCK_SIZE as u64
    );
}

/// `IncidentStoreTests.ReadFits`: minimal independent reader of 16-bit multi-HDU FITS files.
fn read_fits(data: &[u8]) -> Vec<(HashMap<String, String>, Vec<u16>)> {
    let mut list = Vec::new();
    let mut offset = 0usize;
    while offset + 2880 <= data.len() {
        let mut header = HashMap::new();
        let mut end = false;
        while !end {
            for c in 0..36 {
                let card =
                    std::str::from_utf8(&data[offset + c * 80..offset + c * 80 + 80]).unwrap();
                if card.starts_with("END") && card.trim() == "END" {
                    end = true;
                    break;
                }

                if card.len() > 9 && card.as_bytes()[8] == b'=' {
                    let value = card[10..].trim();
                    let value = value
                        .strip_prefix('\'')
                        .and_then(|v| v.rfind('\'').map(|i| &v[..i]))
                        .map_or(value, str::trim_end);
                    header.insert(card[..8].trim().to_owned(), value.to_owned());
                }
            }

            offset += 2880;
        }

        let w: usize = header["NAXIS1"].parse().unwrap();
        let h: usize = header["NAXIS2"].parse().unwrap();
        assert_eq!(header["BITPIX"], "16");
        let pixels = (0..w * h)
            .map(|i| {
                i16::from_be_bytes([data[offset + 2 * i], data[offset + 2 * i + 1]])
                    .cast_unsigned()
                    .wrapping_add(0x8000)
            })
            .collect();
        offset += (w * h * 2).div_ceil(2880) * 2880;
        list.push((header, pixels));
    }

    list
}
