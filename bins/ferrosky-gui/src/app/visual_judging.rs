// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Opt-in GPU renders of marked stars, the course of the night and the tilt inspector.

use super::{App, Area, CaptureTab, Theme, tests, viewer, visual_slice4::pump_render};
use crate::test_window::BuildCtx;
use crate::{focus, ui_preferences::Language};
use eframe::egui;
use egui_kittest::{
    Harness,
    wgpu::{WgpuTestRenderer, create_render_state, default_wgpu_setup},
};
use ferrosky_proto::{ImageSummary, Timestamp, Uuid};
use jiff::ToSpan;
use std::path::Path;

#[test]
#[ignore = "requires a GPU adapter and FERROSKY_JUDGING_SCREENSHOTS"]
fn render_the_views_that_judge_pictures() {
    let output = std::env::var_os("FERROSKY_JUDGING_SCREENSHOTS")
        .map(std::path::PathBuf::from)
        .expect("set FERROSKY_JUDGING_SCREENSHOTS to a local output directory");
    std::fs::create_dir_all(&output).unwrap();
    let (daemon, mut app, _ctx, _profile, _temp) =
        tests::workstation_with_sky(focus::SIMULATOR_SKY);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        render(&mut app, &output);
    }));
    tests::runtime_shutdown(daemon, app);
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}

fn render(app: &mut App, output: &Path) {
    let gpu = create_render_state(
        default_wgpu_setup(),
        eframe::egui_wgpu::RendererOptions::PREDICTABLE,
    );
    app.max_texture = viewer::install(&gpu);
    app.shell.nav.area = Area::Capture;
    let mut initialize = true;
    let mut harness = Harness::builder()
        .with_render_cursor(false)
        .renderer(WgpuTestRenderer::from_render_state(gpu))
        .build_ctx_state(
            move |ctx, app| {
                if std::mem::take(&mut initialize) {
                    app.theme.apply(ctx);
                    ctx.request_repaint();
                } else {
                    app.show(&mut crate::test_window::root(ctx));
                }
            },
            app,
        );
    let ctx = harness.ctx.clone();
    let app = harness.state_mut();
    app.capture.exposure = 0.5;
    app.capture.test_mark_stars();
    app.start_capture(&ctx);
    pump_render(&mut harness, "marked stars", |h| {
        let app = h.state();
        app.capture.image.is_some() && app.capture.test_marked()
    });
    shots(&mut harness, output, "marks");

    harness.state_mut().capture_tab = CaptureTab::Night;
    pump_render(&mut harness, "pictures of the night", |h| {
        h.state().capture.test_night_ready()
    });
    let summary = harness
        .state()
        .capture
        .image
        .as_ref()
        .unwrap()
        .image
        .summary
        .clone();
    let capture = &mut harness.state_mut().capture;
    capture.test_night_set(night(&summary));
    capture.test_night_all_values();
    shots(&mut harness, output, "night");

    harness.state_mut().capture_tab = CaptureTab::Tilt;
    pump_render(&mut harness, "measured tilt", |h| {
        h.state().capture.test_tilt_ready()
    });
    shots(&mut harness, output, "tilt-few-stars");
    harness.state_mut().capture.test_tilt();
    shots(&mut harness, output, "tilt");
}

/// Six hours with four filters: the focus drifts, clouds pass, and the guider rests for a while.
fn night(real: &ImageSummary) -> Vec<ImageSummary> {
    let filters = ["L", "R", "G", "Ha"];
    (0..180_u32)
        .map(|n| {
            let mut image = real.clone();
            let x = f64::from(n);
            let cloudy = (90..100).contains(&n);
            let cloud = if cloudy { 1.0 } else { 0.0 };
            image.id = Uuid::now_v7();
            image.captured_at = Timestamp(
                real.captured_at
                    .0
                    .checked_sub((2 * (180 - i64::from(n))).minutes())
                    .unwrap(),
            );
            image.exposure_s = 120.0;
            image.target_name = Some("M 42".into());
            image.filter = Some(filters[n as usize / 15 % 4].into());
            image.hfr_px = Some(2.1 + (x / 60.0).fract() * 0.5 + (x * 1.7).sin() * 0.08 + cloud);
            image.star_count = Some(if cloudy { 180 } else { 600 } + n % 9 * 10);
            if let Some(stats) = &mut image.stats {
                stats.median = 820.0 + (x - 90.0).powi(2) / 60.0 + cloud * 300.0;
            }
            image.guiding_rms_arcsec =
                (!(40..50).contains(&n)).then_some(0.6 + (x * 2.3).sin().abs() * 0.25);
            image
        })
        .collect()
}

fn shots(harness: &mut Harness<'_, &mut App>, output: &Path, stage: &str) {
    for (theme, language) in [
        (Theme::Dark, Language::German),
        (Theme::Night, Language::German),
    ] {
        let app = harness.state_mut();
        app.theme = theme;
        app.interface.language = language;
        theme.apply(&harness.ctx);
        for (width, height) in [(810.0, 550.0), (1900.0, 1000.0)] {
            harness.set_size(egui::vec2(width, height));
            harness.run_steps(5);
            let frame = harness.render().unwrap();
            frame
                .save(output.join(format!("{stage}-{theme:?}-{width}.png")))
                .unwrap();
            if theme == Theme::Night {
                assert!(
                    frame.pixels().all(|pixel| pixel[1] == 0 && pixel[2] == 0),
                    "{stage} at {width} contains light outside the Night palette"
                );
            }
        }
    }
}
