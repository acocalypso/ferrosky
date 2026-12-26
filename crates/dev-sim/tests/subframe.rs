// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Sub-frame geometry and Bayer phase of simulator frames under binning and cropping.
//!
//! With the noise multiplier at zero the renderer is deterministic, so a sub-frame must equal
//! the matching crop of the full frame pixel for pixel, and a colour crop must report the
//! mosaic phase of its origin parity.

use ferrosky_core::frame::{FramePool, RawFrame, SensorType};
use ferrosky_dev_sim::SimConfig;
use ferrosky_dev_sim::camera::{FrameJob, render_frame};
use ferrosky_equipment::SubFrame;
use std::time::Duration;

fn job(color: bool, bin: u8, subframe: Option<SubFrame>) -> FrameJob {
    let mut config = SimConfig::default();
    config.camera.width = 400;
    config.camera.height = 300;
    config.camera.aperture_mm = 200.0;
    config.camera.color = color;
    config.camera.max_bin = 4;
    FrameJob {
        cam: config.camera.clone(),
        sky: config.sky.clone(),
        seed: config.seed,
        noise_seed: 1,
        ra_deg: 83.8,
        dec_deg: -5.4,
        rotation_deg: 0.0,
        focus_error_steps: 0.0,
        filter: config.filters[0].clone(),
        temp_c: 0.0,
        gain: 100,
        offset: 10,
        bin,
        readout_mode: 0,
        light: true,
        panel_illumination: None,
        subframe,
        duration: Duration::from_secs(2),
        noise_scale: 0.0,
        start: jiff::Timestamp::UNIX_EPOCH,
    }
}

fn render(color: bool, bin: u8, sub: Option<SubFrame>) -> RawFrame {
    render_frame(&job(color, bin, sub), &FramePool::new(2))
}

fn crop(full: &RawFrame, sub: SubFrame) -> Vec<u16> {
    let width = full.width as usize;
    (sub.y..sub.y + sub.height)
        .flat_map(|y| {
            let start = y as usize * width + sub.x as usize;
            full.pixels[start..start + sub.width as usize]
                .iter()
                .copied()
        })
        .collect()
}

#[test]
fn mono_subframes_equal_crops_of_the_full_frame_at_every_binning() {
    for bin in [1_u8, 2, 3] {
        let full = render(false, bin, None);
        for (x, y, w, h) in [
            (0, 0, 50, 40),
            (1, 1, 51, 41),
            (7, 3, 60, 33),
            (13, 9, 40, 40),
        ] {
            let sub = SubFrame {
                x,
                y,
                width: w,
                height: h,
            };
            let part = render(false, bin, Some(sub));
            assert_eq!((part.width, part.height), (w, h), "bin {bin}");
            assert_eq!(part.sensor_type, SensorType::Monochrome);
            assert_eq!(part.bayer_offset, (0, 0));
            assert_eq!(&part.pixels[..], &crop(&full, sub)[..], "bin {bin} {sub:?}");
        }
    }
}

#[test]
fn colour_subframes_keep_the_mosaic_phase_of_their_origin() {
    let full = render(true, 1, None);
    assert_eq!(full.sensor_type, SensorType::Rggb);
    assert_eq!(full.bayer_offset, (0, 0));
    for (x, y) in [(0, 0), (1, 0), (0, 1), (1, 1), (7, 3), (12, 8)] {
        let sub = SubFrame {
            x,
            y,
            width: 64,
            height: 48,
        };
        let part = render(true, 1, Some(sub));
        assert_eq!(part.sensor_type, SensorType::Rggb);
        assert_eq!(
            part.bayer_offset,
            ((x & 1) as u8, (y & 1) as u8),
            "origin {x},{y}"
        );
        assert_eq!(&part.pixels[..], &crop(&full, sub)[..], "origin {x},{y}");
    }
}

#[test]
fn binned_colour_frames_are_monochrome() {
    // A binned mosaic is no longer a mosaic: the renderer must not claim a Bayer phase.
    let sub = SubFrame {
        x: 3,
        y: 5,
        width: 32,
        height: 32,
    };
    let part = render(true, 2, Some(sub));
    assert_eq!(part.sensor_type, SensorType::Monochrome);
    assert_eq!(part.bayer_offset, (0, 0));
}
