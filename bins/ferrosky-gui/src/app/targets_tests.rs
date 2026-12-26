// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use super::{App, Area, Catalogue};
use crate::app::tests::{pump, runtime_shutdown, workstation_fixture};
use crate::test_window::BuildCtx;
use crate::theme::Theme;
use crate::ui_preferences::Language;
use eframe::egui::{self, accesskit::Role};
use egui_kittest::{Harness, kittest::Queryable};
use ferrosky_client::job_result;
use ferrosky_proto::{DeviceKindDto, JobState, platesolve::CenterResult};
use std::time::{Duration, Instant};

/// The smallest supported window.
const WINDOW: egui::Vec2 = egui::vec2(810.0, 550.0);

#[test]
fn missing_catalogue_focus_and_center_result_against_the_simulator() {
    let (daemon, mut app, ctx, _profile, _temp) = workstation_fixture();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        check_target_controls(&mut app, &ctx);
    }));
    runtime_shutdown(daemon, app);
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}

fn check_bundled_catalogue(app: &App) {
    let client = app.client.as_ref().unwrap();
    // Verify the real packaged catalogue before exercising a remote daemon with no packs.
    let packs = app.runtime.block_on(client.catalog_packs()).unwrap();
    for id in ["dso", "hyg"] {
        assert!(packs.iter().any(|pack| pack.id == id));
    }
    let hits = app
        .runtime
        .block_on(
            client.catalog_search(&ferrosky_proto::catalog::CatalogQuery {
                q: Some("M31".into()),
                ..Default::default()
            }),
        )
        .unwrap();
    assert!(hits.iter().any(|hit| hit.coordinates.is_some()));
}

fn check_target_controls(app: &mut App, ctx: &egui::Context) {
    let client = app.client.clone().unwrap();
    app.runtime
        .block_on(client.connect_and_wait(
            DeviceKindDto::Mount,
            Some("sim:mount"),
            Duration::from_secs(12),
        ))
        .unwrap();
    pump(app, ctx, "mount connected", |app| {
        app.snapshot.as_ref().unwrap().devices.mount.connected
    });

    check_bundled_catalogue(app);
    app.apply_catalogue(Ok(Vec::new()));
    app.interface.language = Language::English;
    app.theme = Theme::Night;
    app.shell.nav.area = Area::Targets;
    let mut initialize = true;
    let mut harness = Harness::builder().with_size(WINDOW).build_ctx_state(
        |ctx, app| {
            if std::mem::take(&mut initialize) {
                app.theme.apply(ctx);
                ctx.request_repaint();
            } else {
                app.show(&mut crate::test_window::root(ctx));
            }
        },
        app,
    );
    pump_frames(
        &mut harness,
        |app| matches!(&app.catalogue, Catalogue::Ready(packs) if packs.is_empty()),
    );
    let ra = harness.get_by_role_and_label(Role::TextInput, "Right ascension (J2000)");
    assert!(ra.is_focused());
    assert!(
        ra.rect().max.y < WINDOW.y - 8.0,
        "RA is not in view without scrolling: {:?}",
        ra.rect()
    );
    let dec = harness.get_by_role_and_label(Role::TextInput, "Declination (J2000)");
    assert!(
        dec.rect().max.y < WINDOW.y - 8.0,
        "Dec is not in view without scrolling: {:?}",
        dec.rect()
    );

    harness.state_mut().manual_ra = "00 50 00".to_owned();
    harness.state_mut().manual_dec = "42".to_owned();
    harness.run_steps(2);
    let center = harness.get_by_role_and_label(Role::Button, "Slew and center");
    assert!(
        center.rect().max.y < WINDOW.y - 8.0,
        "Center is not in view without scrolling: {:?}",
        center.rect()
    );
    center.click();
    harness.run_steps(2);
    pump_frames(&mut harness, |app| {
        app.target_motion.job.is_some() || app.target_motion.feedback.is_some()
    });
    assert!(
        harness.state().target_motion.feedback.is_none(),
        "{:?}",
        harness.state().target_motion.feedback
    );
    let id = harness.state().target_motion.job.unwrap();
    let job = harness
        .state()
        .runtime
        .block_on(client.wait_job(id, Duration::from_secs(30)))
        .unwrap();
    assert_eq!(job.kind, "observatory.center");
    assert_eq!(job.state, JobState::Succeeded, "{:?}", job.error);
    let result = job_result::<CenterResult>(&job).unwrap();
    assert!(result.error_arcsec <= 30.0);
    pump_frames(&mut harness, |app| {
        app.target_motion
            .feedback
            .as_ref()
            .is_some_and(Result::is_ok)
    });
    let summary = format!(
        "Centered, residual, {:.1}″, {} {}",
        result.error_arcsec,
        result.iterations,
        if result.iterations == 1 {
            "exposure"
        } else {
            "exposures"
        },
    );
    assert!(harness.query_by_label(&summary).is_some());

    // A reply from the Daemon is not required for the first click to open the existing dialog.
    harness
        .get_by_role_and_label(Role::Button, "Add to sequence")
        .click();
    harness.run_steps(2);
    assert_eq!(harness.state().shell.nav.area, Area::Sequence);
}

fn pump_frames(harness: &mut Harness<'_, &mut App>, done: impl Fn(&App) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done(harness.state()) {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for Targets update"
        );
        harness.run_steps(1);
        std::thread::sleep(Duration::from_millis(12));
    }
}
