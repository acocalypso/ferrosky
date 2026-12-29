// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Opt-in GPU renders of the alignment workspaces and live guide telemetry.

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
use std::{
    path::Path,
    time::{Duration, Instant},
};

#[test]
#[ignore = "requires a GPU adapter and FERROSKY_ALIGN_SCREENSHOTS"]
fn render_alignment_and_live_guiding() {
    let output = std::env::var_os("FERROSKY_ALIGN_SCREENSHOTS")
        .map(std::path::PathBuf::from)
        .expect("set FERROSKY_ALIGN_SCREENSHOTS to a local output directory");
    std::fs::create_dir_all(&output).unwrap();
    let (daemon, mut app, ctx, profile, _temp) = tests::workstation_with_sky(focus::SIMULATOR_SKY);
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
        tests::pump_for(
            &mut app,
            &ctx,
            "completed focus sweep",
            Duration::from_secs(90),
            |app| {
                app.focus
                    .report()
                    .is_some_and(|report| report.fit.is_some() && report.points.len() >= 5)
            },
        );
        tests::frame_and_guide(&mut app, &ctx, &client, profile);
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
    app.guide_telemetry.reload_image();
    let mut initialize = true;
    let mut harness = Harness::builder()
        .with_render_cursor(false)
        .renderer(WgpuTestRenderer::from_render_state(gpu))
        .build_ctx_state(
            move |ctx, app| {
                if std::mem::take(&mut initialize) {
                    app.theme.apply(ctx);
                    app.polar.set_test_result(ctx);
                    ctx.request_repaint();
                } else {
                    app.show(&mut crate::test_window::root(ctx));
                }
            },
            app,
        );

    let wait = Instant::now();
    while harness.query_by_label("Guide star crop").is_none() {
        assert!(
            wait.elapsed() < Duration::from_secs(15),
            "guide star crop never loaded"
        );
        harness.run_steps(1);
        std::thread::sleep(Duration::from_millis(25));
    }
    dither(&mut harness);
    render_set(&mut harness, output, "guiding-live", "Guide error");
    harness.state_mut().shell.nav.area = Area::Focus;
    render_set(&mut harness, output, "focus-curve", "Autofocus");
    harness.state_mut().shell.nav.area = Area::Polar;
    render_set(&mut harness, output, "polar-result", "Polar alignment");
}

/// Trigger a real dither from the workspace and wait for fresh telemetry.
pub(super) fn dither(h: &mut Harness<'_, &mut App>) {
    use egui_kittest::kittest::NodeT;
    use ferrosky_proto::GuiderStateKind as State;
    // The start job can finish before the next snapshot clears settling.
    // Wait for the same readiness signal as the operator.
    let ready_by = Instant::now() + Duration::from_secs(60);
    loop {
        h.run_steps(1);
        let app = h.state();
        let g = &app.snapshot.as_ref().unwrap().guider;
        assert!(
            Instant::now() < ready_by && g.state != State::Failed,
            "dither unavailable: {g:?}"
        );
        if !app.guiding_pending
            && !g.settling
            && g.state == State::Guiding
            && h.query_by_label("Dither now")
                .is_some_and(|b| !b.accesskit_node().is_disabled())
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let initial = h.state().snapshot.as_ref().unwrap().guider.last_step_seq;
    h.get_by_label("Dither now").click();
    h.run_steps(3);
    assert!(h.state().guiding_pending);
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        h.run_steps(1);
        let app = h.state();
        let g = &app.snapshot.as_ref().unwrap().guider;
        assert!(Instant::now() < deadline, "dither stalled: {g:?}");
        if !app.guiding_pending {
            assert_eq!(app.shell.toasts.last_error(), None);
            if g.state == State::Guiding && !g.settling && g.last_step_seq > initial {
                eprintln!("after dither {:?} {:?} {:?}", g.state, g.last_alert, g.rms);
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn render_set(harness: &mut Harness<'_, &mut App>, output: &Path, stage: &str, label: &str) {
    for theme in [Theme::Day, Theme::Dark, Theme::Night] {
        harness.state_mut().theme = theme;
        theme.apply(&harness.ctx);
        for (size, width, height) in [("desktop", 1280.0, 720.0), ("minimum", 810.0, 550.0)] {
            harness.set_size(egui::vec2(width, height));
            harness.run_steps(3);
            assert!(
                harness.query_all_by_label(label).next().is_some(),
                "{stage} missing {label}"
            );
            let frame = harness.render().unwrap();
            frame
                .save(output.join(format!("{stage}-{theme:?}-{size}.png")))
                .unwrap();
            if stage == "guiding-live" && size == "desktop" {
                let crop = harness.get_by_label("Guide star crop").rect();
                let limit = harness.ctx.content_rect().bottom();
                assert!(
                    crop.bottom() + 8.0 <= limit,
                    "{theme:?} guide crop {crop:?} leaves the window ({limit})"
                );
            }
            if theme == Theme::Night {
                assert!(
                    frame.pixels().all(|pixel| pixel[1] == 0 && pixel[2] == 0),
                    "{stage} at {size} contains light outside the Night palette"
                );
            }
        }
    }
}

/// Run the engine's full cloud interval on the real-time simulator clock.
#[test]
#[ignore = "takes several minutes and requires FERROSKYD_BIN"]
fn guide_star_returns_after_clouds() {
    use ferrosky_proto::{GuiderSettingsPatch, GuiderStateKind as State};
    let (daemon, mut app, ctx, profile, _temp) = tests::workstation_with_sky("");
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let client = app.client.clone().unwrap();
        app.runtime
            .block_on(client.patch_profile_settings(
                profile,
                &serde_json::json!({"guiding":{"internal":{"reacquireTimeoutS":160}}}),
            ))
            .unwrap();
        tests::frame_and_guide(&mut app, &ctx, &client, profile);
        app.runtime
            .block_on(client.guider_patch_settings(&GuiderSettingsPatch {
                values: [("SimulateFault".into(), "Clouds".into())].into(),
            }))
            .unwrap();
        tests::pump_for(
            &mut app,
            &ctx,
            "clouds obscure guide star",
            Duration::from_secs(60),
            |app| {
                app.snapshot
                    .as_ref()
                    .is_some_and(|s| matches!(s.guider.state, State::LostLock | State::Reacquiring))
            },
        );
        let g = &app.snapshot.as_ref().unwrap().guider;
        eprintln!("lost {:?} at frame {}", g.state, g.frame_number);
        let seq = g.last_step_seq;
        tests::pump_for(
            &mut app,
            &ctx,
            "star recovered after clouds",
            Duration::from_secs(175),
            |app| {
                app.snapshot.as_ref().is_some_and(|s| {
                    s.guider.state == State::Guiding
                        && s.guider.star.is_some()
                        && s.guider.last_step_seq > seq + 2
                })
            },
        );
        let g = &app.snapshot.as_ref().unwrap().guider;
        eprintln!("recovered {:?} at frame {}", g.state, g.frame_number);
        app.run_guiding(&ctx, crate::guiding_controls::Request::Stop);
        tests::pump(&mut app, &ctx, "stop after clouds", |app| {
            app.snapshot.as_ref().unwrap().guider.state == State::Stopped
        });
        app.run_guiding(&ctx, crate::guiding_controls::Request::Disconnect);
        tests::pump(&mut app, &ctx, "disconnect after clouds", |app| {
            !app.snapshot.as_ref().unwrap().guider.connected && !app.guiding_pending
        });
    }));
    tests::runtime_shutdown(daemon, app);
    if let Err(e) = result {
        std::panic::resume_unwind(e);
    }
}
