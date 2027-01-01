// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Opt-in GPU renders of what belongs to devices: own names, combined devices, the devices of each
//! instance, and the starts that a running sequence blocks.

use super::rig::Page;
use super::{App, Area, SettingsTab, Theme, tests, viewer};
use crate::test_window::BuildCtx;
use crate::ui_preferences::Language;
use eframe::egui;
use egui_kittest::{
    Harness,
    kittest::Queryable,
    wgpu::{WgpuTestRenderer, create_render_state, default_wgpu_setup},
};
use ferrosky_proto::DeviceKindDto as Kind;
use ferrosky_sequencer::{Node, SequenceDoc};
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// Longer than most: a name with many words and one that has no place to break.
const FOCUSER: &str = "Okularauszug am großen Refraktor in der Gartensternwarte";

#[test]
#[ignore = "requires a GPU adapter and FERROSKY_DEVICES_SCREENSHOTS"]
fn render_devices() {
    let output = std::env::var_os("FERROSKY_DEVICES_SCREENSHOTS")
        .map(PathBuf::from)
        .expect("set FERROSKY_DEVICES_SCREENSHOTS to a local output directory");
    std::fs::create_dir_all(&output).unwrap();
    let (daemon, mut app, ctx, profile, _temp) = tests::workstation_fixture();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let client = app.client.clone().unwrap();
        app.runtime.block_on(async {
            for (kind, id) in [
                (Kind::Focuser, "sim:focuser"),
                (Kind::Mount, "sim:mount"),
                (Kind::Weather, "sim:weather"),
            ] {
                client
                    .connect_and_wait(kind, Some(id), Duration::from_secs(20))
                    .await
                    .unwrap();
            }
            client
                .set_device_name("sim:focuser", Some(FOCUSER))
                .await
                .unwrap();
            let hubs = serde_json::json!({"hubs": [
                {"id": "weather-1", "kind": "weather", "name": "Wetter auf dem Dach",
                 "members": ["sim:weather", "alpaca:http://192.168.1.20:11111/observingconditions/0"],
                 "sensorSources": {"humidity": "sim:weather"}},
                {"id": "safety-1", "kind": "safetyMonitor", "name": "Alles sicher",
                 "members": ["sim:safety-monitor", "sim:weather"], "minSafe": 1},
            ]});
            client.patch_profile_settings(profile, &hubs).await.unwrap();
            client
                .sequencer_load(&SequenceDoc::new(hasty()), None)
                .await
                .unwrap();
        });
        app.equipment.invalidate_profiles();
        tests::pump(&mut app, &ctx, "the own name", |app| {
            app.equipment
                .device_name(Kind::Focuser, "sim:focuser", Language::English)
                == FOCUSER
        });
        render(&mut app, &output);
    }));
    tests::runtime_shutdown(daemon, app);
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}

/// A sequence with several likely mistakes.
fn hasty() -> Node {
    let mut focus = Node::new("trigger.autofocusAfterExposures");
    focus.params.insert("count".into(), 1.into());
    let mut root = Node::new("container.sequential");
    root.triggers = vec![focus];
    root.items = ["M 31", "NGC 7000, Nordamerikanebel mit Pelikannebel"]
        .into_iter()
        .map(|name| {
            let mut target = Node::new("container.deepSkyObject");
            target.params.insert("name".into(), name.into());
            target.items = vec![Node::new("imaging.takeExposure")];
            target
        })
        .collect();
    root
}

#[allow(clippy::too_many_lines, reason = "one script of views")]
fn render(app: &mut App, output: &Path) {
    let gpu = create_render_state(
        default_wgpu_setup(),
        eframe::egui_wgpu::RendererOptions::PREDICTABLE,
    );
    app.max_texture = viewer::install(&gpu);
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
    for (theme, language, width, height, name) in [
        (Theme::Day, Language::German, 810.0, 550.0, "day-de-810x550"),
        (
            Theme::Night,
            Language::German,
            810.0,
            550.0,
            "night-de-810x550",
        ),
        (
            Theme::Dark,
            Language::German,
            1600.0,
            900.0,
            "dark-de-1600x900",
        ),
        (
            Theme::Day,
            Language::English,
            1600.0,
            900.0,
            "day-en-1600x900",
        ),
    ] {
        h.state_mut().theme = theme;
        h.state_mut().interface.language = language;
        theme.apply(&h.ctx);
        h.set_size(egui::vec2(width, height));
        let settle = |h: &mut Harness<'_, &mut App>| {
            for _ in 0..12 {
                h.run_steps(2);
                std::thread::sleep(Duration::from_millis(40));
            }
        };
        let shoot = |h: &mut Harness<'_, &mut App>, view: &str| {
            let frame = h.render().unwrap();
            frame
                .save(output.join(format!("{view}-{name}.png")))
                .unwrap();
            if theme == Theme::Night {
                assert!(
                    frame.pixels().all(|pixel| pixel[1] == 0 && pixel[2] == 0),
                    "{view} contains light outside the Night palette"
                );
            }
        };
        h.state_mut().shell.nav.area = Area::Rig;
        for kind in [Kind::Focuser, Kind::Mount] {
            h.state_mut().rig_state.open_device(kind);
            settle(&mut h);
            shoot(&mut h, &format!("rig-{}", kind.path()));
        }
        // A device that the search does not find: the address of its Alpaca server.
        h.state_mut().rig_state.open_device(Kind::Switch);
        settle(&mut h);
        if let Some(other) = h.query_by_label(language.t("rig-other-device")) {
            other.click();
            settle(&mut h);
        }
        if h.query_by_label(language.t("equipment-alpaca-server-address"))
            .is_none()
        {
            h.get_by_label(language.t("equipment-alpaca-not-found"))
                .click();
            settle(&mut h);
        }
        h.get_by_label(language.t("equipment-alpaca-not-found"))
            .scroll_to_me();
        settle(&mut h);
        shoot(&mut h, "rig-alpaca");
        h.state_mut().rig_select(Page::Add, false);
        settle(&mut h);
        for (own, view) in [(false, "rig-practice-offer"), (true, "rig-practice-on")] {
            h.state_mut().equipment_discovery.show_practice(own);
            settle(&mut h);
            h.get_by_label(language.t("equipment-practice-title"))
                .scroll_to_me();
            settle(&mut h);
            shoot(&mut h, view);
        }
        let network = language.t("rig-add-network");
        if h.query_by_label(language.t("profile-hubs")).is_none() {
            h.get_by_label(network).click();
            settle(&mut h);
        }
        h.get_by_label(language.t("profile-hubs")).scroll_to_me();
        settle(&mut h);
        shoot(&mut h, "rig-combined");
        h.state_mut().shell.nav.area = Area::Settings;
        h.state_mut().settings_tab = SettingsTab::Instances;
        for (view, panel) in crate::platform::instances::examples() {
            if matches!(view, "instances-devices" | "instances-choose-device") {
                h.state_mut().instances = panel;
                settle(&mut h);
                shoot(&mut h, view);
            }
        }
        h.state_mut().instances = crate::platform::instances::Panel::default();
        h.state_mut().shell.nav.area = Area::Sequence;
        settle(&mut h);
        shoot(&mut h, "sequence-advice");
        // A sequence runs: the snapshot says so until the next one arrives.
        for area in [Area::Focus, Area::Polar] {
            h.state_mut().shell.nav.area = area;
            // No later answer may take the place of the snapshot below.
            h.state_mut().next_poll = Instant::now() + Duration::from_secs(3600);
            settle(&mut h);
            let app = h.state_mut();
            app.next_poll = Instant::now() + Duration::from_secs(3600);
            if let Some(snapshot) = &mut app.snapshot {
                snapshot.jobs = vec![
                    serde_json::from_value(serde_json::json!({
                        "id": "00000000-0000-0000-0000-000000000001", "kind": "sequence.run",
                        "state": "running", "progress": {}, "resources": [],
                        "createdAt": "2026-12-31T00:00:00Z",
                    }))
                    .unwrap(),
                ];
            }
            h.run_steps(3);
            shoot(
                &mut h,
                if area == Area::Focus {
                    "focus-blocked"
                } else {
                    "polar-blocked"
                },
            );
        }
        h.state_mut().next_poll = Instant::now();
        settle(&mut h);
    }
}
