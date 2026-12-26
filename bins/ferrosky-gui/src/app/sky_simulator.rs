// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Opt-in end-to-end exercise against the standalone Sky Simulator Alpaca server.

use super::{
    App, Area, equipment, tests, viewer,
    visual_slice4::{pump_render, render_set},
};
use crate::test_window::BuildCtx;
use crate::ui_preferences::Language;
use eframe::egui;
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
    wgpu::{WgpuTestRenderer, create_render_state, default_wgpu_setup},
};
use ferrosky_proto::DeviceKindDto as Kind;
use ferrosky_testkit::daemon;
use std::path::{Path, PathBuf};

mod guide_checks;
mod mount_checks;

const RIG: [(Kind, &str, &str); 5] = [
    (Kind::Mount, "Mount", "telescope/0"),
    (Kind::Focuser, "Focuser", "focuser/0"),
    (Kind::FilterWheel, "Filterwheel", "filterwheel/0"),
    (Kind::Camera, "Camera", "camera/0"),
    (Kind::GuideCamera, "Guide Camera", "camera/1"),
];

#[test]
#[ignore = "requires an idle, dedicated Sky Simulator on loopback and an output directory"]
fn sky_simulator_ui() {
    let Some(output) = std::env::var_os("FERROSKY_SKY_SIMULATOR").map(PathBuf::from) else {
        return;
    };
    assert!(output.is_absolute() && output.is_dir());
    let modes = ["ATLAS", "EDITOR", "MOUNT", "GUIDING", "AUTOFOCUS", "CENTER"];
    assert!(
        modes
            .iter()
            .filter(|mode| std::env::var(format!("FERROSKY_TEST_{mode}")).as_deref() == Ok("1"))
            .count()
            <= 1,
        "select only one external UI test mode"
    );
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(check_idle());
    let temp = tempfile::tempdir().unwrap();
    let claims = serde_json::json!(temp.path().join("claims"));
    let astap = std::env::var_os("FERROSKY_TEST_ASTAP")
        .map(PathBuf::from)
        .map_or_else(String::new, |path| {
            assert!(path.is_absolute() && path.is_file());
            format!(
                "[platesolve]\nastap={}\ntimeout_secs=20\n",
                serde_json::json!(path)
            )
        });
    let options = daemon::SpawnOptions {
        sim: false,
        port: Some(0),
        deployment: Some(format!(
            "[alpaca]\ndiscover=false\ndirect=[\"http://127.0.0.1:11111\"]\n[ascom]\nenabled=false\n[paths]\nclaim_runtime_dir={claims}\n{astap}"
        )),
        ..Default::default()
    };
    let ctx = egui::Context::default();
    let mut app = App::build(&ctx, runtime, 8192);
    // Drop the child before its runtime on setup failure. On Windows the
    // stdout reader can otherwise keep runtime shutdown waiting for EOF.
    let daemon = app
        .runtime
        .block_on(async {
            daemon::spawn(daemon::binary().await?, temp.path(), "skyui", options).await
        })
        .unwrap();
    app.address = daemon
        .base_url()
        .to_string()
        .trim_end_matches('/')
        .to_owned();
    app.token.clone_from(&daemon.admin_token);
    app.reconnect(&ctx);
    app.shell.nav.area = Area::Rig;
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        tests::pump(&mut app, &ctx, "initial snapshot", |a| a.snapshot.is_some());
        connect(&mut app, &ctx);
        test_motion(&app);
        exercise(&mut app, &output);
        guide_frame(&app);
    }));
    if app.snapshot.as_ref().is_some_and(|s| s.guider.connected) {
        let client = app.client.as_ref().unwrap();
        let _ = app.runtime.block_on(client.guider_stop());
        let _ = app.runtime.block_on(client.guider_disconnect());
    }
    if app.snapshot.is_some() {
        for (kind, _, _) in RIG.into_iter().rev() {
            if connected(&app, kind) {
                app.equipment_request(&ctx, equipment::Request::Disconnect(kind));
                tests::pump(&mut app, &ctx, "disconnect", |a| !connected(a, kind));
            }
        }
    }
    app.runtime.block_on(check_idle());
    tests::runtime_shutdown(daemon, app);
    if let Err(error) = result {
        std::panic::resume_unwind(error);
    }
}

fn connected(app: &App, kind: Kind) -> bool {
    let d = &app.snapshot.as_ref().unwrap().devices;
    match kind {
        Kind::Mount => d.mount.connected,
        Kind::Camera => d.camera.connected,
        Kind::GuideCamera => d.guide_camera.connected,
        Kind::Focuser => d.focuser.connected,
        Kind::FilterWheel => d.filter_wheel.connected,
        _ => unreachable!(),
    }
}

fn connect(app: &mut App, ctx: &egui::Context) {
    // Match the optics reported by Sky Simulator, instead of using the default RedCat.
    let rpc = app.client.as_ref().unwrap();
    app.runtime.block_on(async {
        let profile = rpc.active_profile().await.unwrap();
        let focal = read_alpaca("telescope/0", "focallength")
            .await
            .as_f64()
            .unwrap()
            * 1000.;
        let mut guiding = serde_json::json!({"source":"internal"});
        if guide_test() {
            // Both simulator cameras share the same orthogonal optical model.
            guiding["internal"] = serde_json::json!({
                "focalLengthMm":focal,"assumeOrthogonal":true, "exposureS":0.5
            });
        }
        rpc.patch_profile_settings(
            profile.id,
            &serde_json::json!({"telescope":{"focalLengthMm":focal,"name":"Sky Simulator"},"guiding":guiding}),
        )
        .await
        .unwrap();
    });
    for (kind, name, path) in RIG {
        let id = format!("alpaca:http://127.0.0.1:11111/{path}");
        let devices = app
            .runtime
            .block_on(app.client.as_ref().unwrap().rescan(kind))
            .unwrap();
        eprintln!(
            "{kind:?} {:?}",
            devices
                .items
                .iter()
                .map(|d| (&d.id, &d.name))
                .collect::<Vec<_>>()
        );
        assert!(devices.items.iter().any(|d| d.backend == "alpaca"
            && d.id == id
            && d.name == format!("{name} Sky Simulator for ALPACA")));
        app.equipment_request(ctx, equipment::Request::Connect(kind, id));
        tests::pump(app, ctx, name, |a| connected(a, kind));
    }
}

fn exercise(app: &mut App, output: &Path) {
    let gpu = create_render_state(
        default_wgpu_setup(),
        eframe::egui_wgpu::RendererOptions::PREDICTABLE,
    );
    app.max_texture = viewer::install(&gpu);
    app.interface.language = Language::English;
    let mut initialize = true;
    let mut h = Harness::builder()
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
    h.set_size(egui::vec2(1280., 720.));
    if std::env::var("FERROSKY_TEST_ATLAS").as_deref() == Ok("1") {
        catalogue(&mut h);
        click(&mut h, "Show in Celestia Atlas");
        pump_render(&mut h, "Atlas", |h| {
            h.state().shell.nav.area == Area::Atlas && h.state().atlas.loaded()
        });
        atlas_navigation(&mut h, output);
        atlas_framing(&mut h, output);
        for (language, prefix) in [(Language::English, "sky"), (Language::German, "de")] {
            h.state_mut().interface.language = language;
            render_set(&mut h, output, &format!("{prefix}-Atlas"));
        }
        let label = Language::German.t("atlas-sequence");
        let button = h.get_by_label(label).rect();
        assert!(
            button.bottom() <= 480. && button.right() <= 810.,
            "{button:?}"
        );
        click(&mut h, label);
        h.run_steps(4);
        assert_eq!(h.state().shell.nav.area, Area::Sequence);
        return;
    }
    if std::env::var("FERROSKY_TEST_EDITOR").as_deref() == Ok("1") {
        h.state_mut().shell.nav.area = Area::Sequence;
        h.run_steps(5);
        sequence(&mut h);
        h.state_mut().interface.language = Language::German;
        advanced_editor(&mut h, output);
        return;
    }
    if guide_test()
        || mount_checks::center_test()
        || std::env::var("FERROSKY_TEST_MOUNT").as_deref() == Ok("1")
    {
        mount_checks::session(&mut h, output);
        return;
    }
    if std::env::var("FERROSKY_TEST_AUTOFOCUS").as_deref() == Ok("1") {
        autofocus(&mut h, output);
    }
    h.state_mut().shell.nav.area = Area::Capture;
    h.run_steps(4);
    camera(&mut h, output);
    solve(&mut h);
    catalogue(&mut h);
    guide_checks::guiding(&mut h, output);
    workflows(&mut h, output);
    sequence(&mut h);
    assert_eq!(h.state().shell.toasts.last_error(), None);
    for (language, prefix) in [(Language::English, "sky"), (Language::German, "de")] {
        h.state_mut().interface.language = language;
        for area in Area::rail().chain([Area::Settings]) {
            h.state_mut().shell.nav.area = area;
            render_set(&mut h, output, &format!("{prefix}-{area:?}"));
            // render_set ends at the smallest Night viewport.
            if area == Area::Sequence {
                let item = h
                    .query_all_by_label(language.t("sequence-item-imaging-takeExposure"))
                    .next()
                    .unwrap()
                    .rect();
                let bottom = h.ctx.content_rect().bottom();
                assert!(item.height() >= 24. && item.bottom() <= bottom, "{item:?}");
            }
            if area == Area::Calibration {
                let darks = h.get_by_label(language.t("flats-dark-flats")).rect();
                let remove = h.get_by_label(language.t("flats-remove-line")).rect();
                assert!(!darks.intersects(remove), "{darks:?} vs {remove:?}");
                let start = h.get_by_label(language.t("flats-start-flats")).rect();
                let bottom = h.ctx.content_rect().bottom();
                assert!(start.bottom() <= bottom, "{start:?} vs {bottom}");
            }
        }
    }
    advanced_editor(&mut h, output);
}

fn autofocus(h: &mut Harness<'_, &mut App>, output: &Path) {
    use crate::devices::focuser::Request;
    let before = focus_position(h.state());
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        focus_sweeps(h, output, before);
    }));
    // Leave the dedicated simulator as we found it, even on a failed assertion.
    let app = h.state();
    let client = app.client.as_ref().unwrap();
    app.runtime.block_on(async {
        if let Some(job) = app
            .snapshot
            .as_ref()
            .unwrap()
            .jobs
            .iter()
            .find(|j| j.kind == "autofocus.run" && !j.state.is_terminal())
        {
            let _ = client.cancel_job(job.id).await;
            let _ = client
                .wait_job(job.id, std::time::Duration::from_secs(30))
                .await;
        }
        Request::MoveTo(i64::from(before))
            .execute(client)
            .await
            .unwrap();
    });
    assert_eq!(focus_position(app), before);
    if let Err(error) = result {
        std::panic::resume_unwind(error);
    }
}

fn focus_sweeps(h: &mut Harness<'_, &mut App>, output: &Path, before: i32) {
    use ferrosky_autofocus::run::RunOutcome;
    h.state_mut().shell.nav.area = Area::Focus;
    pump_render(h, "focus ready", |h| {
        h.query_by_label("Run autofocus")
            .is_some_and(|n| !n.accesskit_node().is_disabled())
    });
    click(h, "Run autofocus");
    pump_render(h, "focus movement", |h| {
        h.query_by_label("Stop autofocus").is_some() && focus_position(h.state()) != before
    });
    click(h, "Stop autofocus");
    pump_render(h, "autofocus cancellation", |h| {
        h.query_by_label("Autofocus stopped").is_some()
    });
    let cancelled = h.state().focus.report().unwrap();
    assert_eq!(cancelled.outcome, RunOutcome::Cancelled);
    assert_eq!(cancelled.final_position, Some(before));
    assert_eq!(focus_position(h.state()), before);
    let id = cancelled.id;
    assert!(
        h.query_by_label(&format!("Back at the starting position ({before} steps)"))
            .is_some()
    );
    h.render()
        .unwrap()
        .save(output.join("focus-stopped.png"))
        .unwrap();
    pump_render(h, "focus ready after stop", |h| {
        h.query_by_label("Run autofocus")
            .is_some_and(|n| !n.accesskit_node().is_disabled())
    });
    click(h, "Run autofocus");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(180);
    while h
        .state()
        .focus
        .report()
        .is_none_or(|report| report.id == id)
    {
        assert!(std::time::Instant::now() < deadline, "no new focus report");
        h.run_steps(1);
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    h.run_steps(3);
    let app = h.state();
    let report = app.focus.report().unwrap();
    eprintln!("Focus report {report:?}");
    let final_position = focus_position(app);
    assert_eq!(report.final_position, Some(final_position));
    let outcome = report.outcome.clone();
    let measured = report.fit.is_some() && report.points.len() >= 5;
    h.render()
        .unwrap()
        .save(output.join("focus-result.png"))
        .unwrap();
    assert_eq!(outcome, RunOutcome::Succeeded);
    assert!(measured);
}

fn focus_position(app: &App) -> i32 {
    app.runtime
        .block_on(app.client.as_ref().unwrap().focuser_state())
        .unwrap()
        .status
        .unwrap()
        .position
        .try_into()
        .unwrap()
}

fn advanced_editor(h: &mut Harness<'_, &mut App>, output: &Path) {
    h.state_mut().shell.nav.area = Area::Sequence;
    h.set_size(egui::vec2(1280., 720.));
    h.run_steps(4);
    h.query_all_by_label("Einzelaufnahme")
        .next()
        .unwrap()
        .click();
    h.run_steps(3);
    let id = h.state().equipment.active_profile_id().unwrap();
    h.state_mut()
        .interface
        .apply(super::InterfaceChange::ProfileMode(
            id,
            super::InterfaceMode::Advanced,
        ));
    assert!(h.state().advanced());
    render_set(h, output, "de-sequence-advanced");
    let row = h
        .query_all_by_label("Einzelaufnahme")
        .next()
        .unwrap()
        .rect();
    assert!(row.width() > 300., "{row:?}");
    for (label, stage) in [
        ("Elementdetails", "inspector"),
        ("Elemente hinzufügen", "items"),
        ("Sequenz", "tree"),
    ] {
        h.query_all_by_label(label)
            .find(|node| node.rect().left() > 70.)
            .unwrap()
            .click();
        h.run_steps(4);
        h.render()
            .unwrap()
            .save(output.join(format!("de-sequence-{stage}.png")))
            .unwrap();
        match stage {
            "inspector" => {
                let field = h
                    .get_by_role_and_label(egui::accesskit::Role::TextInput, "Belichtungszeit (s)");
                assert!(field.rect().bottom() <= h.get_by_label("Übernehmen").rect().top());
                field.click();
                h.run_steps(2);
                h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
                h.run_steps(2);
                h.event(egui::Event::Text("0,7,5".to_string()));
                h.run_steps(3);
                assert!(h.get_by_label("Übernehmen").accesskit_node().is_disabled());
                assert!(h.query_by_label("Gib eine endliche Zahl ein.").is_some());
                for action in ["Übernehmen", "Verwerfen"] {
                    // At field height the status strip moves to the top bar.
                    // Keep the entire touch target above the safety panel's inner margin.
                    let tokens = crate::theme::tokens(&h.ctx);
                    assert!(crate::shell::rail::short_window(&h.ctx, &tokens));
                    let rect = h.get_by_label(action).rect();
                    let stop = h.get_by_label("Montierung stoppen").rect();
                    assert!(
                        rect.height() >= 48. && rect.bottom() <= stop.top() - tokens.space.inline,
                        "{action}: {rect:?} vs {stop:?}"
                    );
                }
                h.render()
                    .unwrap()
                    .save(output.join("de-sequence-validation.png"))
                    .unwrap();
                h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
                h.run_steps(2);
                h.event(egui::Event::Text("0,75".to_string()));
                h.run_steps(3);
                assert!(!h.get_by_label("Übernehmen").accesskit_node().is_disabled());
                click(h, "Übernehmen");
            }
            "items" => assert!(h.query_by_label("Ziel zentrieren").is_some()),
            _ => assert!(h.query_by_label("Element bearbeiten").is_some()),
        }
    }
    for (button, value) in [
        ("Rückgängig", 0.75),
        ("Wiederholen", 0.5),
        ("Rückgängig", 0.75),
    ] {
        pump_render(h, button, |h| {
            h.query_by_label(button)
                .is_some_and(|node| !node.accesskit_node().is_disabled())
        });
        let app = h.state();
        let tree = app
            .runtime
            .block_on(app.client.as_ref().unwrap().sequencer_tree())
            .unwrap();
        assert_eq!(
            tree.value.root.items[0].params["exposureS"],
            serde_json::json!(value)
        );
        click(h, button);
    }
    pump_render(h, "original restored", |h| {
        h.query_by_label("Wiederholen")
            .is_some_and(|n| !n.accesskit_node().is_disabled())
    });
    document_round_trip(h, output);
}

fn document_round_trip(h: &mut Harness<'_, &mut App>, output: &Path) {
    use egui::accesskit::Role;
    let active = |app: &App| {
        app.runtime
            .block_on(app.client.as_ref().unwrap().sequencer_tree())
            .unwrap()
            .value
            .root
    };
    let original = active(h.state());
    h.set_size(egui::vec2(1280., 720.));
    click(h, "Dokumente");
    h.run_steps(12);
    h.get_by_label("Neu").click();
    h.run_steps(4);
    h.render()
        .unwrap()
        .save(output.join("de-templates.png"))
        .unwrap();
    assert!(
        h.query_by_label("Schmalband (SHO) mit Autofokus und Meridianflip  (mitgeliefert)")
            .is_some()
    );
    h.run_steps(8);
    h.get_by_label("Speichern").click();
    h.run_steps(4);
    h.render()
        .unwrap()
        .save(output.join("de-save.png"))
        .unwrap();
    h.get_by_role_and_label(Role::TextInput, "Name").click();
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.key_press(egui::Key::Backspace);
    h.run_steps(4);
    assert!(
        h.get_by_label("Als neue Sequenz speichern")
            .accesskit_node()
            .is_disabled()
    );
    h.event(egui::Event::Text("Orion – Test".to_string()));
    click(h, "Als neue Sequenz speichern");
    pump_render(h, "save sequence", |h| {
        h.query_by_label("„Orion – Test“ gespeichert.").is_some()
            && h.query_by_label("Sequenzdokumente").is_none()
    });
    click(h, "Dokumente");
    h.run_steps(12);
    h.get_by_label("Neu").click();
    h.run_steps(12);
    click(h, "Leere Sequenz");
    h.run_steps(12);
    h.render()
        .unwrap()
        .save(output.join("de-empty.png"))
        .unwrap();
    pump_render(h, "empty document", |h| {
        h.query_by_label("Vorlagen").is_some()
    });
    let empty = active(h.state());
    assert_eq!(empty.items.len(), 3);
    assert!(empty.items.iter().all(|area| area.items.is_empty()));
    assert!(h.get_by_label("Starten").accesskit_node().is_disabled());
    click(h, "Dokumente");
    h.run_steps(12);
    pump_render(h, "saved entry", |h| {
        h.query_by_label("Orion – Test").is_some()
    });
    h.run_steps(12);
    h.get_by_label("Orion – Test").click();
    h.run_steps(3);
    h.query_all_by_label("Öffnen")
        .max_by(|a, b| a.rect().top().total_cmp(&b.rect().top()))
        .unwrap()
        .click();
    h.run_steps(12);
    pump_render(h, "reopened exposure", |h| {
        h.query_all_by_label("Einzelaufnahme").next().is_some()
            && h.query_by_label("Sequenzdokumente").is_none()
    });
    assert!(h.query_by_label("gespeichert als Orion – Test").is_none());
    assert!(h.query_by_label("Orion – Test").is_some());
    h.render()
        .unwrap()
        .save(output.join("de-reopened.png"))
        .unwrap();
    let reopened = active(h.state());
    assert_eq!(original.id, reopened.id);
    assert_eq!(original.items[0].id, reopened.items[0].id);
    assert_eq!(original.items[0].params, reopened.items[0].params);
}

async fn read_alpaca(path: &str, property: &str) -> serde_json::Value {
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(std::time::Duration::from_secs(5))
        .build()
        .unwrap();
    let url = format!(
        "http://127.0.0.1:11111/api/v1/{path}/{property}?ClientID=1234&ClientTransactionID=1"
    );
    let body: serde_json::Value =
        serde_json::from_slice(&client.get(url).send().await.unwrap().bytes().await.unwrap())
            .unwrap();
    assert_eq!(body["ErrorNumber"], 0);
    body["Value"].clone()
}
async fn check_idle() {
    for (_, _, path) in RIG {
        assert_eq!(
            read_alpaca(path, "connected").await,
            false,
            "{path} already in use"
        );
    }
}

fn test_motion(app: &App) {
    use crate::devices::focuser::Request;
    let client = app.client.as_ref().unwrap();
    app.runtime.block_on(async {
        let before = client
            .focuser_state()
            .await
            .unwrap()
            .status
            .unwrap()
            .position;
        let moved = Request::MoveBy(25).execute(client).await;
        let after = client.focuser_state().await;
        Request::MoveTo(before).execute(client).await.unwrap();
        moved.unwrap();
        assert_eq!(after.unwrap().status.unwrap().position, before + 25);
        assert_eq!(
            client
                .focuser_state()
                .await
                .unwrap()
                .status
                .unwrap()
                .position,
            before
        );
        let filters = client.filter_wheel_filters().await.unwrap();
        let home = filters.iter().find(|f| f.current).unwrap().slot;
        let other = filters.iter().find(|f| !f.current).unwrap().slot;
        let select = |slot| async move {
            let job = client
                .filter_wheel_select(&ferrosky_proto::FilterSelectRequest {
                    filter: None,
                    slot: Some(slot),
                    apply_focus_offset: Some(false),
                })
                .await?;
            client
                .wait_job(job.id, std::time::Duration::from_secs(20))
                .await
        };
        let moved = select(other).await;
        let seen = client.filter_wheel_filters().await;
        let restored = select(home).await.unwrap();
        assert_eq!(restored.state, ferrosky_proto::JobState::Succeeded);
        assert_eq!(moved.unwrap().state, ferrosky_proto::JobState::Succeeded);
        assert!(seen.unwrap().iter().any(|f| f.current && f.slot == other));
        assert!(
            client
                .filter_wheel_filters()
                .await
                .unwrap()
                .iter()
                .any(|f| f.current && f.slot == home)
        );
    });
}

fn click(h: &mut Harness<'_, &mut App>, label: &str) {
    h.run_steps(3);
    h.get_by_role_and_label(egui::accesskit::Role::Button, label)
        .click();
    h.run_steps(3);
}

fn camera(h: &mut Harness<'_, &mut App>, output: &Path) {
    h.state_mut().capture.exposure = 30.;
    click(h, "Capture");
    pump_render(h, "exposure running", |h| {
        h.state().snapshot.as_ref().unwrap().imaging.busy
    });
    let job = h
        .state()
        .snapshot
        .as_ref()
        .unwrap()
        .imaging
        .current_job_id
        .unwrap();
    h.run_steps(2);
    // The upper button belongs to Capture. The lower one is the safety bar.
    h.query_all_by_label("Abort exposure")
        .min_by(|a, b| a.rect().top().total_cmp(&b.rect().top()))
        .unwrap()
        .click();
    h.run_steps(2);
    pump_render(h, "exposure stopped", |h| {
        !h.state().snapshot.as_ref().unwrap().imaging.busy
    });
    let app = h.state();
    let rpc = app.client.clone().unwrap();
    assert_eq!(
        app.runtime
            .block_on(rpc.wait_job(job, std::time::Duration::from_secs(15)))
            .unwrap()
            .state,
        ferrosky_proto::JobState::Cancelled
    );
    // Autofocus can leave a measurement in the viewer. Wait for this exposure
    // and the camera to become available before asking it for live frames.
    let previous = h.state().snapshot.as_ref().unwrap().imaging.last_image_id;
    h.state_mut().capture.exposure = 1.;
    click(h, "Capture");
    pump_render(h, "Sky Simulator exposure", |h| {
        let imaging = &h.state().snapshot.as_ref().unwrap().imaging;
        !imaging.busy
            && imaging.last_image_id != previous
            && h.state()
                .capture
                .image
                .as_ref()
                .is_some_and(|image| Some(image.image.summary.id) == imaging.last_image_id)
    });
    let app = h.state();
    let data = app.capture.image.as_ref().unwrap();
    let id = data.image.summary.id;
    assert!(data.histogram.iter().any(|&v| v > 0));
    app.runtime
        .block_on(rpc.download_file(id, &output.join("sky.fits")))
        .unwrap();
    pump_render(h, "thumbnail", |h| h.state().capture.test_history_ready(id));
    pump_render(h, "live view ready", |h| {
        h.query_by_label("Live view")
            .is_some_and(|n| !n.accesskit_node().is_disabled())
    });
    click(h, "Live view");
    pump_render(h, "live preview", |h| {
        h.state().capture.test_live_view().is_some()
    });
    click(h, "Stop live view");
    pump_render(h, "live stopped", |h| !h.state().capture.live_is_active());
    assert_eq!(
        h.state()
            .runtime
            .block_on(rpc.imaging_state())
            .unwrap()
            .last_image_id,
        Some(id)
    );
}

fn solve(h: &mut Harness<'_, &mut App>) {
    if std::env::var_os("FERROSKY_TEST_ASTAP").is_none() {
        return;
    }
    click(h, "Solve latest");
    pump_render(h, "ASTAP", |h| h.state().capture.test_solution().is_some());
    let solution = h.state().capture.test_solution().unwrap().as_ref().unwrap();
    assert_eq!(solution.solver, ferrosky_proto::PlateSolver::Astap);
    eprintln!("ASTAP {solution:?}");
}

fn guide_frame(app: &App) {
    let mut request = app.capture.capture_request(None);
    request.camera = ferrosky_proto::CaptureCamera::GuideCamera;
    request.exposure_s = 0.5;
    let client = app.client.as_ref().unwrap();
    app.runtime.block_on(async {
        let job = client.capture(&request, None).await.unwrap();
        let done = client
            .wait_job(job.id, std::time::Duration::from_secs(30))
            .await
            .unwrap();
        let result: ferrosky_proto::CaptureResult = ferrosky_client::job_result(&done).unwrap();
        assert!(result.image_id.is_some());
    });
}

fn atlas_navigation(h: &mut Harness<'_, &mut App>, output: &Path) {
    let target = h.state().selected.clone().unwrap();
    pump_render(h, "mount coordinates", |h| {
        h.query_by_label("Telescope").is_some()
    });
    click(h, "Telescope");
    click(h, "Follow");
    click(h, "Fit camera field");
    h.render()
        .unwrap()
        .save(output.join("atlas-follow.png"))
        .unwrap();
    click(h, "Stop following");
    click(h, "Time");
    click(h, "+1 h");
    assert!(
        h.get_by_label("Slew and center")
            .accesskit_node()
            .is_disabled()
    );
    click(h, "South");
    h.render()
        .unwrap()
        .save(output.join("atlas-horizon.png"))
        .unwrap();
    click(h, "Back to now");
    click(h, "Time");
    h.state_mut().atlas = super::atlas::Panel::default();
    h.state_mut()
        .atlas
        .center_on(target.coordinates.as_ref().unwrap(), &target.name);
    pump_render(h, "reload chart", |h| h.state().atlas.loaded());
}

fn atlas_framing(h: &mut Harness<'_, &mut App>, output: &Path) {
    click(h, "Framing");
    h.state_mut().atlas.set_grid(2, 2);
    let save = Language::English.t("atlas-save");
    pump_render(h, "preview", |h| h.query_by_label(save).is_some());
    h.run_steps(3);
    h.render()
        .unwrap()
        .save(output.join("atlas-mosaic.png"))
        .unwrap();
    click(h, save);
    pump_render(h, "save", |h| {
        h.query_by_label(Language::English.t("atlas-saved"))
            .is_some()
    });
    click(h, "Framing");
}

fn catalogue(h: &mut Harness<'_, &mut App>) {
    h.state_mut().shell.nav.area = Area::Targets;
    pump_render(h, "catalogue", |h| h.query_by_label("Search").is_some());
    h.get_by_role_and_label(
        egui::accesskit::Role::TextInput,
        "Object name or catalogue number",
    )
    .click();
    h.run_steps(2);
    h.event(egui::Event::Text("M 42".to_owned()));
    click(h, "Search");
    let app = h.state();
    let results = app
        .runtime
        .block_on(crate::network::search(
            app.client.as_ref().unwrap(),
            "M 42",
            crate::targets::Filter::default(),
        ))
        .unwrap();
    let target = results.first().expect("M 42 in bundled catalogue");
    let kind = crate::targets::kind_name(&target.object_type, Language::English);
    let row = format!("{} ({})", target.name, kind.unwrap_or(&target.object_type));
    eprintln!("catalogue row {row}");
    pump_render(h, "M 42", |h| h.query_by_label(&row).is_some());
    h.get_by_label(&row).click();
    pump_render(h, "selection", |h| {
        h.state()
            .selected
            .as_ref()
            .is_some_and(|s| s.id == target.id)
    });
}

fn guide_test() -> bool {
    std::env::var("FERROSKY_TEST_GUIDING").as_deref() == Ok("1")
}

fn sky_flats(h: &mut Harness<'_, &mut App>, output: &Path) {
    h.get_by_value("Panel, auto exposure").click();
    h.run_steps(4);
    h.get_by_label("Sky flats").click();
    h.run_steps(4);
    assert!(!h.get_by_label("Start flats").accesskit_node().is_disabled());
    click(h, "Start flats");
    pump_render(h, "active sky flats", |h| {
        h.query_by_label("Cancel run").is_some()
    });
    h.run_steps(3);
    h.render()
        .unwrap()
        .save(output.join("sky-flats-running.png"))
        .unwrap();
    click(h, "Cancel run");
    assert!(h.query_by_label("Keep running").is_some());
    h.key_press(egui::Key::Escape);
    h.run_steps(4);
    assert!(h.query_by_label("Keep running").is_none());
    click(h, "Cancel run");
    h.run_steps(4);
    h.render()
        .unwrap()
        .save(output.join("sky-flats-confirm.png"))
        .unwrap();
    click(h, "Cancel flat run");
    assert!(h.query_by_label("Keep running").is_none());
    pump_render(h, "sky flats cancelled", |h| {
        h.query_by_label("The flat run was cancelled").is_some()
    });
    click(h, "New run");
    assert!(h.query_by_value("Sky flats").is_some());
}

fn workflows(h: &mut Harness<'_, &mut App>, output: &Path) {
    h.state_mut().shell.nav.area = Area::Calibration;
    pump_render(h, "filter list", |h| {
        h.query_by_label("Add all filters").is_some()
    });
    click(h, "Add all filters");
    assert!(h.query_by_label("Clear list").is_some());
    click(h, "Clear list");
    assert!(h.query_by_label("No lines yet").is_some());
    click(h, "Add line");
    assert!(h.query_by_label("Clear list").is_some());
    assert!(h.get_by_label("Start flats").accesskit_node().is_disabled());
    sky_flats(h, output);
    h.state_mut().shell.nav.area = Area::Sequence;
    pump_render(h, "empty sequence", |h| {
        h.query_by_label("Templates").is_some()
    });
    assert!(
        h.get_by_role_and_label(egui::accesskit::Role::Button, "Start")
            .accesskit_node()
            .is_disabled()
    );
    click(h, "Templates");
    assert!(h.query_by_label("Empty sequence").is_some());
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(h.query_by_label("Empty sequence").is_none());
}

fn sequence(h: &mut Harness<'_, &mut App>) {
    use ferrosky_sequencer::{Node, SequenceDoc};
    let mut root = Node::new("container.sequential");
    let mut light = Node::new("imaging.takeExposure");
    light.params =
        serde_json::from_value(serde_json::json!({"exposureS":0.5,"type":"light","save":true}))
            .unwrap();
    root.items.push(light);
    let app = h.state();
    let rpc = app.client.clone().unwrap();
    let before = app
        .runtime
        .block_on(rpc.imaging_state())
        .unwrap()
        .last_image_id;
    app.runtime
        .block_on(rpc.sequencer_load(&SequenceDoc::new(root), None))
        .unwrap();
    h.state_mut().sequence.poke();
    pump_render(h, "sequence ready", |h| {
        h.query_by_label("Ready").is_some() && h.query_by_label("Templates").is_none()
    });
    click(h, "Start");
    pump_render(h, "sequence finished", |h| {
        h.query_all_by_label("Finished").next().is_some()
    });
    let after = h
        .state()
        .runtime
        .block_on(rpc.imaging_state())
        .unwrap()
        .last_image_id;
    assert!(after.is_some() && before != after);
}
