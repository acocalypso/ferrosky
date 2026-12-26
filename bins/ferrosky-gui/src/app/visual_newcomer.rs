// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Opt-in pictures of what a first-time user meets: a fresh profile, first with nothing connected,
//! then with the simulated rig, in German and Dark on a normal and a wide window.

use super::{App, Area, InterfaceChange, SettingsTab, tests, viewer};
use crate::test_window::BuildCtx;
use crate::{shell::Action, theme::Theme, ui_preferences::Language};
use eframe::egui;
use egui_kittest::{
    Harness,
    kittest::Queryable,
    wgpu::{WgpuTestRenderer, create_render_state, default_wgpu_setup},
};
use ferrosky_proto::DeviceKindDto;
use std::{path::PathBuf, time::Duration};

#[test]
#[ignore = "requires a GPU adapter and FERROSKY_NEWCOMER_SCREENSHOTS"]
#[allow(clippy::mut_mut)] // the harness state is the borrowed app
fn newcomer_walkthrough() {
    let output = PathBuf::from(
        std::env::var_os("FERROSKY_NEWCOMER_SCREENSHOTS")
            .expect("set FERROSKY_NEWCOMER_SCREENSHOTS to a local output directory"),
    );
    std::fs::create_dir_all(&output).unwrap();
    let (daemon, mut app, _ctx, _profile, _temp) =
        tests::workstation_with_sky(crate::focus::SIMULATOR_SKY);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let client = app.client.clone().unwrap();
        app.runtime
            .block_on(client.disconnect(DeviceKindDto::Camera))
            .unwrap();
        let gpu = create_render_state(
            default_wgpu_setup(),
            eframe::egui_wgpu::RendererOptions::PREDICTABLE,
        );
        app.max_texture = viewer::install(&gpu);
        let mut themed = false;
        let mut h = Harness::builder()
            .with_render_cursor(false)
            .renderer(WgpuTestRenderer::from_render_state(gpu))
            .with_size(egui::vec2(1440., 900.))
            .build_ctx_state(
                move |ctx, app: &mut &mut App| {
                    if std::mem::replace(&mut themed, true) {
                        app.show(&mut crate::test_window::root(ctx));
                    } else {
                        app.theme.apply(ctx);
                        ctx.request_repaint();
                    }
                },
                &mut app,
            );
        let ctx = h.ctx.clone();
        h.run_steps(4);
        h.state_mut()
            .apply_interface(&ctx, InterfaceChange::Theme(Theme::Dark));
        h.state_mut()
            .apply_interface(&ctx, InterfaceChange::Language(Language::German));
        shoot(&mut h, &output, "fresh");
        for kind in DeviceKindDto::ALL {
            if kind == DeviceKindDto::Guider {
                continue;
            }
            let id = format!("sim:{}", kind.path());
            let app = h.state();
            app.runtime
                .block_on(client.connect_and_wait(kind, Some(&id), Duration::from_secs(30)))
                .unwrap();
        }
        h.state_mut()
            .apply_interface(&ctx, InterfaceChange::ShowLoad(true));
        shoot(&mut h, &output, "ready");
        if wanted("atlas") {
            atlas(&mut h, &output);
        }
        if wanted("targets") {
            targets(&mut h, &output);
        }
        if wanted("updates") {
            updates(&mut h, &output);
        }
        if wanted("sequence") {
            night_plans(&mut h, &output);
        }
        if wanted("plugins") {
            plugins(&mut h, &output);
        }
        if wanted("tonight") {
            running_sequence(&mut h, &output, &client);
        }
    }));
    tests::runtime_shutdown(daemon, app);
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}

/// `FERROSKY_NEWCOMER_AREAS=tonight,rig` limits the walk to these pages.
fn wanted(name: &str) -> bool {
    let only = std::env::var("FERROSKY_NEWCOMER_AREAS").unwrap_or_default();
    only.is_empty() || only.split(',').any(|area| area == name)
}

fn shoot(h: &mut Harness<'_, &mut App>, output: &std::path::Path, tag: &str) {
    let ctx = h.ctx.clone();
    let areas = [
        (Area::Tonight, "tonight"),
        (Area::Rig, "rig"),
        (Area::Polar, "polar"),
        (Area::Focus, "focus"),
        (Area::Targets, "targets"),
        (Area::Atlas, "atlas"),
        (Area::Guiding, "guiding"),
        (Area::Capture, "capture"),
        (Area::Sequence, "sequence"),
        (Area::Calibration, "calibration"),
    ];
    let tabs = [
        (SettingsTab::Workstation, "workstation"),
        (SettingsTab::Solvers, "solvers"),
        (SettingsTab::Surveys, "surveys"),
        (SettingsTab::Notifications, "notifications"),
        (SettingsTab::SiteTime, "site"),
        (SettingsTab::Web, "web"),
        (SettingsTab::Images, "images"),
        (SettingsTab::Guiding, "guiding"),
        (SettingsTab::Telescope, "telescope"),
        (SettingsTab::Mcp, "mcp"),
        (SettingsTab::Plugins, "plugins"),
    ];
    for (area, name) in areas.into_iter().filter(|(_, name)| wanted(name)) {
        h.state_mut().shell_action(&ctx, Action::Open(area));
        picture(h, output, &format!("{tag}-{name}"));
    }
    if tag == "fresh" && wanted("settings") {
        for (tab, name) in tabs {
            h.state_mut().settings_tab = tab;
            h.state_mut()
                .shell_action(&ctx, Action::Open(Area::Settings));
            picture(h, output, &format!("settings-{name}"));
        }
    }
}

/// The same page at the smallest size, a common one and a wide one, and small in red light.
fn sizes(h: &mut Harness<'_, &mut App>, output: &std::path::Path, name: &str) {
    let ctx = h.ctx.clone();
    for (tag, size) in [
        ("small", [810., 550.]),
        ("middle", [1264., 740.]),
        ("wide", [1900., 1000.]),
    ] {
        h.set_size(size.into());
        picture(h, output, &format!("{name}-{tag}"));
    }
    h.set_size(egui::vec2(810., 550.));
    h.state_mut().shell_action(&ctx, Action::ToggleNight);
    picture(h, output, &format!("{name}-small-night"));
    h.state_mut().shell_action(&ctx, Action::ToggleNight);
    h.set_size(egui::vec2(1440., 900.));
}

/// Targets: nothing chosen, a match of the catalogue, a full library and typed coordinates.
fn targets(h: &mut Harness<'_, &mut App>, output: &std::path::Path) {
    let words = Language::German;
    let ctx = h.ctx.clone();
    h.state_mut()
        .shell_action(&ctx, Action::Open(Area::Targets));
    sizes(h, output, "targets-empty");
    for i in 0..24 {
        let point = crate::targets::Selection {
            name: format!("NGC {}", 200 + i * 317),
            coordinates: ferrosky_proto::Coordinates {
                ra_deg: f64::from(i) * 15.0,
                dec_deg: f64::from(i) * 3.0 - 10.0,
                epoch: ferrosky_proto::EpochDto::J2000,
            },
            rotation_deg: Some(12.5),
        };
        let spec = point.spec();
        let app = h.state();
        app.runtime
            .block_on(app.client.as_ref().unwrap().sequence_library_create(
                ferrosky_sequencer::store::Collection::Targets,
                &spec.name,
                &serde_json::to_value(&spec).unwrap(),
            ))
            .unwrap();
    }
    h.state_mut().target_library.invalidate();
    h.run_steps(4);
    h.get_by_role_and_label(
        egui::accesskit::Role::TextInput,
        words.t("targets-object-name-catalogue-number"),
    )
    .click();
    h.run_steps(2);
    h.event(egui::Event::Text("M 31".to_owned()));
    h.run_steps(2);
    h.get_by_label(words.t("targets-search")).click();
    picture(h, output, "targets-results");
    h.query_all_by_label_contains(" (")
        .next()
        .expect("a match")
        .click();
    h.run_steps(4);
    sizes(h, output, "targets-object");
    h.set_size(egui::vec2(810., 550.));
    h.run_steps(4);
    // Every row is on the page; the chosen target comes into view by itself.
    h.get_by_label("NGC 517").click_accesskit();
    picture(h, output, "targets-library-chosen");
    sizes(h, output, "targets-library");
    h.state_mut().manual_ra = "05 35 17".to_owned();
    h.state_mut().manual_dec = "-05 23 28".to_owned();
    sizes(h, output, "targets-coordinates");
}

/// The update page in the states that differ, and the note on Tonight.
fn updates(h: &mut Harness<'_, &mut App>, output: &std::path::Path) {
    let ctx = h.ctx.clone();
    h.state_mut()
        .shell_action(&ctx, Action::Settings(SettingsTab::Updates));
    for (name, panel) in crate::platform::update::examples() {
        h.state_mut().updates = panel;
        picture(h, output, name);
        if name == "update-available" {
            sizes(h, output, name);
            h.state_mut()
                .shell_action(&ctx, Action::Open(Area::Tonight));
            sizes(h, output, "update-news");
            h.state_mut()
                .shell_action(&ctx, Action::Settings(SettingsTab::Updates));
        }
    }
}

/// The night plan: empty, after loading the example, and the page of saved plans.
fn night_plans(h: &mut Harness<'_, &mut App>, output: &std::path::Path) {
    let words = Language::German;
    let ctx = h.ctx.clone();
    h.state_mut()
        .shell_action(&ctx, Action::Open(Area::Sequence));
    h.run_steps(4);
    h.get_by_label(words.t("scheduler-title")).click();
    picture(h, output, "night-plan-empty");
    h.get_by_label(words.t("scheduler-plan-example")).click();
    picture(h, output, "night-plan-loading");
    sizes(h, output, "night-plan-example");
    h.get_by_label(words.t("scheduler-plans")).click();
    picture(h, output, "night-plan-saved");
    sizes(h, output, "night-plan-saved");
}

/// Every state of the plugins page, and the question before an installation.
fn plugins(h: &mut Harness<'_, &mut App>, output: &std::path::Path) {
    let ctx = h.ctx.clone();
    h.state_mut().settings_tab = SettingsTab::Plugins;
    h.state_mut()
        .shell_action(&ctx, Action::Open(Area::Settings));
    h.set_size(egui::vec2(810., 1400.));
    for (name, page) in crate::plugins::manager::tests::examples() {
        h.state_mut().plugin_manager = page;
        picture(h, output, name);
    }
    h.set_size(egui::vec2(810., 550.));
    let prompt = serde_json::from_value(serde_json::json!({
        "id": ferrosky_proto::Uuid::now_v7(), "kind": "pluginPermissions", "title": "t", "message": "m",
        "options": ["Install", "Cancel"], "defaultOption": 1, "state": "open",
        "plugin": {"id": "star-counter", "name": "Star counter", "version": "1.3.0",
            "updateFrom": "1.2.0", "trust": "unlisted", "scope": "control",
            "permissions": {"network": true, "frameStream": true,
                "devices": ["camera", "filterWheel"], "routes": []}}
    }));
    let update = crate::prompts::Update::Fetched(Ok(vec![prompt.unwrap()]));
    h.state_mut().prompts.apply(update);
    picture(h, output, "plugins-question");
    h.state_mut().shell_action(&ctx, Action::ToggleNight);
    picture(h, output, "plugins-question-night");
    h.state_mut().shell_action(&ctx, Action::ToggleNight);
    h.state_mut().prompts.clear();
    h.state_mut().plugin_manager.clear();
    h.set_size(egui::vec2(1440., 900.));
}

/// The atlas with a search, every tool, the smallest window and the red theme.
fn atlas(h: &mut Harness<'_, &mut App>, output: &std::path::Path) {
    let words = Language::German;
    let ctx = h.ctx.clone();
    h.state_mut().shell_action(&ctx, Action::Open(Area::Atlas));
    h.run_steps(4);
    h.get_by_label(words.t("atlas-find")).click();
    h.run_steps(2);
    h.event(egui::Event::Text("M 31".to_owned()));
    picture(h, output, "atlas-matches");
    h.key_press(egui::Key::Enter);
    picture(h, output, "atlas-target");
    assert!(h.state().selected.is_some(), "Enter takes the first match");
    for (key, name) in [
        ("atlas-layers", "layers"),
        ("atlas-frame", "framing"),
        ("atlas-time", "time"),
        ("atlas-telescope", "telescope"),
    ] {
        h.get_by_label(words.t(key)).click();
        picture(h, output, &format!("atlas-{name}"));
        if name == "framing" {
            h.state_mut().atlas.set_grid(2, 2);
            picture(h, output, "atlas-mosaic");
            h.set_size(egui::vec2(810., 550.));
            picture(h, output, "atlas-mosaic-small");
            h.state_mut().shell_action(&ctx, Action::ToggleNight);
            picture(h, output, "atlas-mosaic-small-night");
            h.state_mut().shell_action(&ctx, Action::ToggleNight);
            h.set_size(egui::vec2(1920., 1080.));
            picture(h, output, "atlas-mosaic-wide");
            h.set_size(egui::vec2(1440., 900.));
            h.state_mut().atlas.set_grid(1, 1);
            h.run_steps(4);
        }
    }
}

/// Tonight while a sequence takes frames, in every theme and at the smallest window size.
fn running_sequence(
    h: &mut Harness<'_, &mut App>,
    output: &std::path::Path,
    client: &ferrosky_client::Client,
) {
    use ferrosky_sequencer::{Node, SequenceDoc};
    let frames = |filter: &str, count: u32| {
        let mut node = Node::new("imaging.takeManyExposures");
        node.params = serde_json::json!({
            "type": "light", "exposureS": 3.0, "count": count, "filter": filter, "save": false
        })
        .as_object()
        .unwrap()
        .clone();
        node
    };
    let mut target = Node::new("container.deepSkyObject");
    target.params = serde_json::json!({"name": "M 31, Andromeda"})
        .as_object()
        .unwrap()
        .clone();
    target.items = vec![frames("L", 20), frames("R", 8), frames("G", 8)];
    let mut root = Node::new("container.sequential");
    root.items = vec![target];
    let job = h.state().runtime.block_on(async {
        client
            .sequencer_load(&SequenceDoc::new(root), None)
            .await
            .unwrap();
        client.sequencer_start(false, None).await.unwrap()
    });
    let ctx = h.ctx.clone();
    h.state_mut()
        .shell_action(&ctx, Action::Open(Area::Tonight));
    for _ in 0..8 {
        picture(h, output, "running-tonight");
    }
    h.set_size(egui::vec2(810., 550.));
    picture(h, output, "running-tonight-small");
    h.state_mut().shell_action(&ctx, Action::ToggleNight);
    picture(h, output, "running-tonight-small-night");
    h.set_size(egui::vec2(1440., 900.));
    picture(h, output, "running-tonight-night");
    h.state_mut().shell_action(&ctx, Action::ToggleNight);
    h.state_mut().shell_action(&ctx, Action::StopAll);
    let finished = h
        .state()
        .runtime
        .block_on(client.wait_job(job.id, Duration::from_secs(30)))
        .unwrap();
    assert!(finished.state.is_terminal());
    picture(h, output, "stopped-tonight");
}

fn picture(h: &mut Harness<'_, &mut App>, output: &std::path::Path, name: &str) {
    // Panels load their data in the background.
    for _ in 0..40 {
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(25));
    }
    h.render()
        .unwrap()
        .save(output.join(format!("{name}.png")))
        .unwrap();
}
