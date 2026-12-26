// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Opt-in desktop snapshots with the real capture shader and an isolated simulator.

use super::{App, Area, Theme, targets_panel::Catalogue, tests, viewer};
use crate::test_window::BuildCtx;
use crate::ui_preferences::Language;
use eframe::egui::{self, accesskit::Role};
use egui_kittest::{
    Harness,
    kittest::Queryable,
    wgpu::{WgpuTestRenderer, create_render_state, default_wgpu_setup},
};
use ferrosky_proto::{DeviceKindDto, JobState};
use std::{
    path::Path,
    time::{Duration, Instant},
};

#[test]
#[ignore = "requires a GPU adapter and FERROSKY_CAPTURE_SCREENSHOTS"]
fn render_targets_and_capture_with_simulator_images() {
    let output = std::env::var_os("FERROSKY_CAPTURE_SCREENSHOTS")
        .map(std::path::PathBuf::from)
        .expect("set FERROSKY_CAPTURE_SCREENSHOTS to a local output directory");
    std::fs::create_dir_all(&output).unwrap();
    let (daemon, mut app, _ctx, _profile, _temp) = tests::workstation_fixture();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        render_stages(&mut app, &output);
    }));
    tests::runtime_shutdown(daemon, app);
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}

fn render_stages(app: &mut App, output: &Path) {
    let gpu = create_render_state(
        default_wgpu_setup(),
        eframe::egui_wgpu::RendererOptions::PREDICTABLE,
    );
    app.max_texture = viewer::install(&gpu);
    app.interface.language = Language::English;
    let client = app.client.as_ref().unwrap();
    app.runtime
        .block_on(client.connect_and_wait(
            DeviceKindDto::Mount,
            Some("sim:mount"),
            Duration::from_secs(10),
        ))
        .unwrap();
    app.shell.nav.area = Area::Targets;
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
    pump_render(&mut harness, "bundled catalogue", |harness| {
        let app = harness.state();
        matches!(&app.catalogue, Catalogue::Ready(packs) if !packs.is_empty())
            && app
                .snapshot
                .as_ref()
                .is_some_and(|snapshot| snapshot.devices.mount.connected)
    });
    render_set(&mut harness, output, "targets-catalogue");
    harness.state_mut().shell.nav.area = Area::Tonight;
    pump_render(&mut harness, "observing forecast", |harness| {
        harness.state().night.loaded()
    });
    render_set(&mut harness, output, "tonight");
    harness.state_mut().shell.nav.area = Area::Targets;
    harness.state_mut().apply_catalogue(Ok(Vec::new()));
    render_set(&mut harness, output, "targets-empty");
    harness.state_mut().manual_ra = "05 35 17.3".into();
    harness.state_mut().manual_dec = "-05 23 28".into();
    render_set(&mut harness, output, "targets-coordinates");

    harness.state_mut().shell.nav.area = Area::Capture;
    render_set(&mut harness, output, "capture-idle");
    start_capture(&mut harness, 60.0);
    pump_render(&mut harness, "running capture", |harness| {
        harness.state().snapshot.as_ref().is_some_and(|snapshot| {
            snapshot.imaging.current_job_id.is_some() && snapshot.imaging.busy
        })
    });
    render_set(&mut harness, output, "capture-running");

    let app = harness.state();
    let active = app
        .snapshot
        .as_ref()
        .unwrap()
        .imaging
        .current_job_id
        .unwrap();
    let client = app.client.as_ref().unwrap();
    let cancelled = app.runtime.block_on(async {
        client.cancel_job(active).await.unwrap();
        client
            .wait_job(active, Duration::from_secs(10))
            .await
            .unwrap()
    });
    assert_eq!(cancelled.state, JobState::Cancelled);
    pump_render(&mut harness, "camera idle", |harness| {
        harness
            .state()
            .snapshot
            .as_ref()
            .is_some_and(|snapshot| !snapshot.imaging.busy)
    });
    start_capture(&mut harness, 0.25);
    pump_render(&mut harness, "loaded image data", |harness| {
        let app = harness.state();
        app.capture.image.is_some()
            && app
                .snapshot
                .as_ref()
                .is_some_and(|snapshot| !snapshot.imaging.busy)
    });
    harness.set_size(egui::vec2(1280.0, 720.0));
    pump_render(&mut harness, "loaded image viewer", |harness| {
        harness.query_by_label("Image viewer").is_some()
    });
    render_set(&mut harness, output, "capture-loaded");
    render_forms(&mut harness, output);
}

fn render_forms(harness: &mut Harness<'_, &mut App>, output: &Path) {
    use crate::shell::Action;
    for (area, stage) in [
        (Area::Sequence, "sequence"),
        (Area::Calibration, "calibration"),
        (Area::Settings, "settings"),
    ] {
        harness.state_mut().shell.nav.area = area;
        render_set(harness, output, stage);
    }
    harness.state_mut().settings_tab = super::SettingsTab::Solvers;
    render_set(harness, output, "solver-settings");
    render_local_setup(harness, output);
    let ctx = harness.ctx.clone();
    for (action, stage) in [
        (Some(Action::Setup), "setup"),
        (Some(Action::Diagnostics), "diagnostics"),
        (Some(Action::About), "about"),
        (None, "pairing"),
    ] {
        let app = harness.state_mut();
        if let Some(action) = action {
            app.shell_action(&ctx, action);
        } else {
            app.remote_pairing
                .apply(crate::remote_pairing::Update::Saved(Ok(Vec::new())));
            app.remote_pairing.open();
        }
        render_set(harness, output, stage);
        let close = harness.get_by_role_and_label(Role::Button, "Close").rect();
        assert!(
            ctx.content_rect().contains_rect(close),
            "{stage}: {close:?}"
        );
        harness.key_press(egui::Key::Escape);
        harness.run_steps(3);
        assert!(
            harness
                .query_by_role_and_label(Role::Button, "Close")
                .is_none(),
            "{stage} stayed open"
        );
    }
}

fn render_local_setup(harness: &mut Harness<'_, &mut App>, output: &Path) {
    let temp = tempfile::tempdir().unwrap();
    let app = harness.state_mut();
    let original = app.local.take();
    app.local = Some(crate::desktop::LocalConnection {
        address: app.address.clone(),
        config_file: Some(temp.path().join("ferroskyd.toml")),
        lease: Some(tempfile::tempfile().unwrap()),
        token: String::new(),
        requires_credentials: false,
    });
    app.interface.language = Language::German;
    pump_render(harness, "local solver editor", |h| {
        h.query_by_label("Erneut suchen").is_some()
    });
    render_set(harness, output, "solver-local");
    let app = harness.state_mut();
    app.local = original;
    app.interface.language = Language::English;
}

fn start_capture(harness: &mut Harness<'_, &mut App>, exposure_s: f64) {
    let ctx = harness.ctx.clone();
    let app = harness.state_mut();
    app.capture.exposure = exposure_s;
    app.start_capture(&ctx);
}

pub(super) fn render_set(harness: &mut Harness<'_, &mut App>, output: &Path, stage: &str) {
    for theme in [Theme::Day, Theme::Dark, Theme::Night] {
        harness.state_mut().theme = theme;
        theme.apply(&harness.ctx);
        for (size, width, height) in [("desktop", 1280.0, 720.0), ("minimum", 810.0, 550.0)] {
            harness.set_size(egui::vec2(width, height));
            harness.run_steps(3);
            let frame = harness.render().unwrap();
            frame
                .save(output.join(format!("{stage}-{theme:?}-{size}.png")))
                .unwrap();
            if theme == Theme::Night {
                assert!(
                    frame.pixels().all(|pixel| pixel[1] == 0 && pixel[2] == 0),
                    "{stage} at {size} contains light outside the Night palette"
                );
            }
            if stage == "capture-loaded" {
                let viewport = harness
                    .get_by_role_and_label(Role::Image, "Image viewer")
                    .rect();
                let safety = harness
                    .get_by_role_and_label(Role::Button, "Stop everything")
                    .rect();
                assert!(
                    viewport.height() >= 120.0,
                    "viewer too short in {theme:?} at {size}: {viewport:?}"
                );
                assert!(
                    safety.bottom() <= viewport.top(),
                    "viewer overlaps the safety bar in {theme:?} at {size}"
                );
            }
        }
    }
}

pub(super) fn pump_render(
    harness: &mut Harness<'_, &mut App>,
    label: &str,
    done: impl Fn(&Harness<'_, &mut App>) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !done(harness) {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {label}; notice {:?}; last image {:?}",
            harness.state().notice,
            harness
                .state()
                .snapshot
                .as_ref()
                .and_then(|snapshot| snapshot.imaging.last_image_id),
        );
        harness.run_steps(1);
        std::thread::sleep(Duration::from_millis(25));
    }
}
