// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Opt-in GPU renders of the Focus view with a finished autofocus run, its step tiles and the
//! inspector (rig and focus redesign, slice 3).

use super::{App, Area, Theme, tests, viewer};
use crate::test_window::BuildCtx;
use crate::{focus, ui_preferences::Language};
use eframe::egui;
use egui_kittest::{
    Harness,
    kittest::Queryable,
    wgpu::{WgpuTestRenderer, create_render_state, default_wgpu_setup},
};
use ferrosky_proto::DeviceKindDto;
use std::{path::PathBuf, time::Duration};

#[test]
#[ignore = "requires a GPU adapter and FERROSKY_FOCUS_SCREENSHOTS"]
fn render_focus_view_with_step_tiles() {
    let output = std::env::var_os("FERROSKY_FOCUS_SCREENSHOTS")
        .map(PathBuf::from)
        .expect("set FERROSKY_FOCUS_SCREENSHOTS to a local output directory");
    std::fs::create_dir_all(&output).unwrap();
    let (daemon, mut app, ctx, _profile, _temp) = tests::workstation_with_sky(focus::SIMULATOR_SKY);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let client = app.client.clone().unwrap();
        app.runtime.block_on(async {
            client
                .connect_and_wait(
                    DeviceKindDto::Focuser,
                    Some("sim:focuser"),
                    Duration::from_secs(10),
                )
                .await
                .unwrap();
            let job = client
                .autofocus_start(&focus::simulator_settings(), None)
                .await
                .unwrap();
            client
                .wait_job(job.id, Duration::from_secs(90))
                .await
                .unwrap();
        });
        app.shell.nav.area = Area::Focus;
        app.shell.nav.area = Area::Focus;
        tests::pump_for(
            &mut app,
            &ctx,
            "completed focus sweep with its previews",
            Duration::from_secs(90),
            |app| {
                app.focus.report().is_some_and(|report| {
                    report.fit.is_some() && report.points.len() >= 5 && app.focus.previews_loaded()
                })
            },
        );
        render(&mut app, &output);
    }));
    tests::runtime_shutdown(daemon, app);
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}

fn render(app: &mut App, output: &std::path::Path) {
    // Textures made while pumping belong to another egui context; load them again.
    app.focus.clear_previews_for_test();
    let gpu = create_render_state(
        default_wgpu_setup(),
        eframe::egui_wgpu::RendererOptions::PREDICTABLE,
    );
    app.max_texture = viewer::install(&gpu);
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
    let shots = shots();
    for (theme, language, width, height, name) in shots {
        harness.state_mut().theme = theme;
        harness.state_mut().interface.language = language;
        theme.apply(&harness.ctx);
        harness.set_size(egui::vec2(width, height));
        // Let the tiles load their textures and the stars arrive.
        for _ in 0..80 {
            harness.run_steps(2);
            std::thread::sleep(Duration::from_millis(50));
            if harness.state().focus.previews_loaded() {
                harness.run_steps(3);
                break;
            }
        }
        assert!(
            harness
                .query_all_by_label("Autofocus curve")
                .next()
                .is_some()
                || harness
                    .query_all_by_label("Autofokuskurve")
                    .next()
                    .is_some(),
            "{name}: the curve is missing"
        );
        // The plot sizes itself from the room left, never below its floor.
        let floor = crate::theme::tokens(&harness.ctx).size.thumb;
        let curve = harness
            .query_all_by_label("Autofocus curve")
            .chain(harness.query_all_by_label("Autofokuskurve"))
            .next()
            .map(|node| node.rect().height());
        assert!(
            curve.is_some_and(|height| height >= floor),
            "{name}: the curve is {curve:?} pt high, below {floor}"
        );
        let frame = harness.render().unwrap();
        frame.save(output.join(format!("{name}.png"))).unwrap();
        if theme == Theme::Night {
            assert!(
                frame.pixels().all(|pixel| pixel[1] == 0 && pixel[2] == 0),
                "{name} contains light outside the Night palette"
            );
        }
    }
    // The compact inspector dialog.
    harness.state_mut().theme = Theme::Day;
    harness.state_mut().interface.language = Language::English;
    Theme::Day.apply(&harness.ctx);
    harness.state_mut().focus.open_inspector_for_test();
    harness.set_size(egui::vec2(810.0, 550.0));
    for _ in 0..8 {
        harness.run_steps(2);
        std::thread::sleep(Duration::from_millis(50));
    }
    harness
        .render()
        .unwrap()
        .save(output.join("focus-day-en-810x550-inspector.png"))
        .unwrap();
}

/// The renders: theme, language, size and file name.
fn shots() -> [(Theme, Language, f32, f32, &'static str); 7] {
    [
        (
            Theme::Day,
            Language::English,
            1280.0,
            720.0,
            "focus-day-en-1280x720",
        ),
        (
            Theme::Night,
            Language::German,
            810.0,
            550.0,
            "focus-night-de-810x550",
        ),
        (
            Theme::Dark,
            Language::English,
            1280.0,
            720.0,
            "focus-dark-en-1280x720",
        ),
        (
            Theme::Day,
            Language::English,
            800.0,
            480.0,
            "focus-day-en-800x480",
        ),
        (
            Theme::Night,
            Language::German,
            800.0,
            480.0,
            "focus-night-de-800x480",
        ),
        (
            Theme::Day,
            Language::English,
            1024.0,
            640.0,
            "focus-day-en-1024x640",
        ),
        (
            Theme::Night,
            Language::German,
            1024.0,
            640.0,
            "focus-night-de-1024x640",
        ),
    ]
}
