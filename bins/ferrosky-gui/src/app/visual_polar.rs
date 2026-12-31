// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Opt-in GPU renders of the TPPA-style polar alignment view (rig and focus redesign, section 9).

use super::{App, Area, Theme, tests, viewer};
use crate::test_window::BuildCtx;
use crate::ui_preferences::Language;
use eframe::egui::{self, accesskit::Role};
use egui_kittest::{
    Harness,
    kittest::Queryable,
    wgpu::{WgpuTestRenderer, create_render_state, default_wgpu_setup},
};
use std::path::PathBuf;

#[test]
#[ignore = "requires a GPU adapter and FERROSKY_POLAR_SCREENSHOTS"]
fn render_polar_alignment_view() {
    let output = std::env::var_os("FERROSKY_POLAR_SCREENSHOTS")
        .map(PathBuf::from)
        .expect("set FERROSKY_POLAR_SCREENSHOTS to a local output directory");
    std::fs::create_dir_all(&output).unwrap();
    let (daemon, mut app, _ctx, _profile, _temp) = tests::workstation_fixture();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        render(&mut app, &output);
    }));
    tests::runtime_shutdown(daemon, app);
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}

fn render(app: &mut App, output: &std::path::Path) {
    let gpu = create_render_state(
        default_wgpu_setup(),
        eframe::egui_wgpu::RendererOptions::PREDICTABLE,
    );
    app.max_texture = viewer::install(&gpu);
    app.shell.nav.area = Area::Polar;
    let mut initialize = true;
    let mut harness = Harness::builder()
        .with_render_cursor(false)
        .renderer(WgpuTestRenderer::from_render_state(gpu))
        .build_ctx_state(
            move |ctx, app| {
                if std::mem::take(&mut initialize) {
                    app.theme.apply(ctx);
                    app.polar.set_test_adjusting(ctx);
                    ctx.request_repaint();
                } else {
                    app.show(&mut crate::test_window::root(ctx));
                }
            },
            app,
        );
    let shots = shots();
    let mut problems = Vec::new();
    // The panel scrolls inside the window: what lies below the window is not on screen.
    for (theme, language, width, height, name, gauge) in shots {
        harness.state_mut().theme = theme;
        harness.state_mut().interface.language = language;
        theme.apply(&harness.ctx);
        harness.set_size(egui::vec2(width, height));
        harness.run_steps(6);
        let frame = harness.render().unwrap();
        frame.save(output.join(format!("{name}.png"))).unwrap();
        // At 800 x 480 the panel scrolls; the clipping checks cover the other sizes.
        let scrolls = height < 500.0;
        let limit = height;
        let gauge = harness
            .get_by_role_and_label(Role::ProgressIndicator, gauge)
            .rect();
        if gauge.bottom() > limit && !scrolls {
            problems.push(format!("{name}: the gauge is clipped at {gauge:?}"));
        }
        // The table starts with its initial-error rows; all of them must be on screen.
        let rows: Vec<_> = harness
            .query_all_by_label_contains(match language {
                Language::English => "at the start",
                Language::German => "am Start",
            })
            .collect();
        if rows.len() != 3 {
            problems.push(format!("{name}: {} of 3 table rows exist", rows.len()));
        }
        for row in rows {
            if row.rect().bottom() > limit && !scrolls {
                problems.push(format!("{name}: the table is clipped at {:?}", row.rect()));
            }
        }
        // The frame canvas sizes itself from the room left, never below its floor.
        let floor = crate::theme::tokens(&harness.ctx).size.thumb;
        let canvas = harness
            .query_all_by_label(match language {
                Language::English => "Polar alignment frame",
                Language::German => "Bild der Polarausrichtung",
            })
            .next()
            .map(|node| node.rect().height());
        if !canvas.is_some_and(|height| height >= floor) {
            problems.push(format!(
                "{name}: the frame is {canvas:?} pt high, below {floor}"
            ));
        }
        if theme == Theme::Night {
            assert!(
                frame.pixels().all(|pixel| pixel[1] == 0 && pixel[2] == 0),
                "{name} contains light outside the Night palette"
            );
        }
    }
    assert!(problems.is_empty(), "{problems:#?}");
}

/// The renders: theme, language, size and file name.
fn shots() -> [(Theme, Language, f32, f32, &'static str, &'static str); 7] {
    [
        (
            Theme::Day,
            Language::English,
            1280.0,
            720.0,
            "polar-day-en-1280x720",
            "Total error against tolerance",
        ),
        (
            Theme::Day,
            Language::German,
            1280.0,
            720.0,
            "polar-day-de-1280x720",
            "Gesamtfehler gegen Toleranz",
        ),
        (
            Theme::Night,
            Language::German,
            810.0,
            550.0,
            "polar-night-de-810x550",
            "Gesamtfehler gegen Toleranz",
        ),
        (
            Theme::Day,
            Language::English,
            800.0,
            480.0,
            "polar-day-en-800x480",
            "Total error against tolerance",
        ),
        (
            Theme::Night,
            Language::German,
            800.0,
            480.0,
            "polar-night-de-800x480",
            "Gesamtfehler gegen Toleranz",
        ),
        (
            Theme::Day,
            Language::English,
            1024.0,
            640.0,
            "polar-day-en-1024x640",
            "Total error against tolerance",
        ),
        (
            Theme::Night,
            Language::German,
            1024.0,
            640.0,
            "polar-night-de-1024x640",
            "Gesamtfehler gegen Toleranz",
        ),
    ]
}

/// The card of the motorized adjuster on the setup page.
#[test]
#[ignore = "requires a GPU adapter and FERROSKY_POLAR_SCREENSHOTS"]
fn render_polar_adjuster_card() {
    let output = std::env::var_os("FERROSKY_POLAR_SCREENSHOTS")
        .map(PathBuf::from)
        .expect("set FERROSKY_POLAR_SCREENSHOTS to a local output directory");
    std::fs::create_dir_all(&output).unwrap();
    let (daemon, mut app, _ctx, _profile, _temp) = tests::workstation_fixture();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        render_adjuster(&mut app, &output);
    }));
    tests::runtime_shutdown(daemon, app);
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}

fn render_adjuster(app: &mut App, output: &std::path::Path) {
    let gpu = create_render_state(
        default_wgpu_setup(),
        eframe::egui_wgpu::RendererOptions::PREDICTABLE,
    );
    app.max_texture = viewer::install(&gpu);
    app.shell.nav.area = Area::Polar;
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
    for (theme, language, width, height, configured, name) in [
        (Theme::Night, Language::German, 810.0, 550.0, false, "none"),
        (Theme::Night, Language::German, 810.0, 2200.0, true, "small"),
        (Theme::Dark, Language::German, 1900.0, 1400.0, true, "wide"),
        (Theme::Day, Language::English, 1280.0, 1800.0, true, "day"),
    ] {
        harness.state_mut().theme = theme;
        harness.state_mut().interface.language = language;
        harness
            .state_mut()
            .polar
            .set_test_adjuster_stage(configured);
        theme.apply(&harness.ctx);
        harness.set_size(egui::vec2(width, height));
        harness.run_steps(6);
        let settings = match language {
            Language::English => "Settings of the polar adjuster",
            Language::German => "Einstellungen des Polarjustierers",
        };
        if let Some(header) = harness.query_by_label(settings) {
            header.click();
            harness.run_steps(6);
        }
        let frame = harness.render().unwrap();
        frame
            .save(output.join(format!("adjuster-{name}.png")))
            .unwrap();
    }
}
