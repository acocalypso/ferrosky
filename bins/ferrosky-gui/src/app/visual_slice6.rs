// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Opt-in full workstation walkthrough (redesign plan, slice 6): every rail area, every sub-view
//! and every dialog against the built-in simulator daemon with populated state, in Day, Dark and
//! Night, at 1280x720 and 810x550, in English and German.
//!
//! Every rendered state is checked automatically: labelled widgets stay inside the window and are
//! not clipped sideways, interactive widgets keep clear of the safety bar and the status strip, no
//! label is a raw Fluent id, Night paints red only, and dialogs keep their safe action reachable
//! and close on Escape. Failures are collected over the whole matrix and reported together.

use super::{App, Area, InterfaceChange, InterfaceMode, SettingsTab, tests, viewer};
use crate::test_window::BuildCtx;
use crate::{
    focus, prompts,
    shell::{Action, Confirm, GuidingTab, Stop},
    theme::Theme,
    ui_preferences::Language,
};
use eframe::egui::{self, accesskit::Role, containers::panel::PanelState};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
    wgpu::{WgpuTestRenderer, create_render_state, default_wgpu_setup},
};
use ferrosky_proto::{DeviceKindDto, JobState};
use std::{
    collections::{BTreeSet, HashSet},
    fmt::Write as _,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

type H<'a, 'b> = Harness<'a, &'b mut App>;

const THEMES: [Theme; 3] = [Theme::Day, Theme::Dark, Theme::Night];
const SIZES: [(u16, u16); 2] = [(1280, 720), (810, 550)];
const LANGUAGES: [Language; 2] = [Language::English, Language::German];

#[test]
#[ignore = "requires a GPU adapter and FERROSKY_WALKTHROUGH_SCREENSHOTS"]
fn full_workstation_walkthrough() {
    let output = std::env::var_os("FERROSKY_WALKTHROUGH_SCREENSHOTS")
        .map(PathBuf::from)
        .expect("set FERROSKY_WALKTHROUGH_SCREENSHOTS to a local output directory");
    std::fs::create_dir_all(&output).unwrap();
    let started = Instant::now();
    let (daemon, mut app, ctx, profile, _temp) = tests::workstation_with_sky(focus::SIMULATOR_SKY);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if std::env::var_os("FERROSKY_TREE_REVIEW").is_some() {
            app.interface.apply(InterfaceChange::ProfileMode(
                profile,
                InterfaceMode::Advanced,
            ));
            app.interface.apply(InterfaceChange::CompactRail(true));
        } else {
            populate(&mut app, &ctx, profile);
        }
        let mut walk = Walk::new(output.clone());
        walk_all(&mut app, &mut walk);
        walk.finish(started.elapsed())
    }));
    tests::runtime_shutdown(daemon, app);
    match result {
        Ok(report) => assert!(report.is_empty(), "{report}"),
        Err(panic) => std::panic::resume_unwind(panic),
    }
}

/// Connect the whole rig, run an autofocus sweep and start guiding, so every area has content.
fn populate(app: &mut App, ctx: &egui::Context, profile: ferrosky_proto::Uuid) {
    let client = app.client.clone().unwrap();
    app.runtime.block_on(async {
        let wait = Duration::from_secs(30);
        for kind in DeviceKindDto::ALL {
            if matches!(kind, DeviceKindDto::Camera | DeviceKindDto::Guider) {
                continue;
            }
            let id = format!("sim:{}", kind.path());
            client
                .connect_and_wait(kind, Some(&id), wait)
                .await
                .unwrap();
        }
        let job = client
            .autofocus_start(&focus::simulator_settings(), None)
            .await
            .unwrap();
        client
            .wait_job(job.id, Duration::from_secs(120))
            .await
            .unwrap();
    });
    // The focus workspace loads the report while it is open.
    app.shell.nav.area = Area::Focus;
    tests::pump_for(app, ctx, "focus sweep", Duration::from_secs(90), |app| {
        app.focus
            .report()
            .is_some_and(|report| report.fit.is_some() && report.points.len() >= 5)
    });
    tests::frame_and_guide(app, ctx, &client, profile);
    app.interface.apply(InterfaceChange::ProfileMode(
        profile,
        InterfaceMode::Advanced,
    ));
}

#[allow(clippy::too_many_lines, reason = "one block per opt-in review")]
fn walk_all(app: &mut App, walk: &mut Walk) {
    let gpu = create_render_state(
        default_wgpu_setup(),
        eframe::egui_wgpu::RendererOptions::PREDICTABLE,
    );
    app.max_texture = viewer::install(&gpu);
    app.guide_telemetry.reload_image();
    let mut initialize = true;
    let mut h = Harness::builder()
        .with_render_cursor(false)
        .renderer(WgpuTestRenderer::from_render_state(gpu))
        .with_size(egui::vec2(1280., 720.))
        .with_pixels_per_point(pixels_per_point())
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
    h.run_steps(4);
    if std::env::var_os("FERROSKY_TREE_REVIEW").is_some() {
        sequence_tree(&mut h, walk);
        return;
    }
    if std::env::var_os("FERROSKY_ACCESS_REVIEW").is_some() {
        remote_dialogs(&mut h, walk);
        web_pages(&mut h, walk);
        return;
    }
    if std::env::var_os("FERROSKY_SIMPLE_REVIEW").is_some() {
        simple_mode(&mut h, walk);
        return;
    }
    areas(&mut h, walk);
    if std::env::var_os("FERROSKY_WORKSTATION_REVIEW").is_some() {
        open(&mut h, Area::Atlas);
        walk.view(&mut h, "atlas", None);
        guiding(&mut h, walk);
        capture(&mut h, walk);
        reset(&mut h);
        assert!(press(&mut h, "capture-frame-details"));
        h.run_steps(12);
        walk.view(&mut h, "capture-details", None);
        reset(&mut h);
        assert!(press(&mut h, "capture-hide-tools"));
        h.run_steps(3);
        assert!(h.state().interface.hide_inspector);
        h.state_mut()
            .interface
            .apply(InterfaceChange::CompactRail(true));
        walk.view(&mut h, "capture-expanded", None);
        reset(&mut h);
        assert!(press(&mut h, "capture-image-only"));
        walk.view(&mut h, "capture-image-only", None);
        reset(&mut h);
        assert!(press(&mut h, "capture-back-controls"));
        assert!(press(&mut h, "capture-show-tools"));
        h.run_steps(3);
        assert!(!h.state().interface.hide_inspector);
        open(&mut h, Area::Rig);
        h.state_mut().rig_state.open_group();
        walk.view(&mut h, "multi-rig", None);
        open(&mut h, Area::Sequence);
        walk.view(&mut h, "sequence", None);
        sequence_tree(&mut h, walk);
        reset(&mut h);
        running(&mut h, walk);
        open(&mut h, Area::Calibration);
        walk.view(&mut h, "calibration", None);
        settings(&mut h, walk);
        reset(&mut h);
        let label = Language::English.t("settings-find");
        let field = h
            .query_all_by_label(label)
            .find(|node| node.accesskit_node().role() == Role::TextInput)
            .map(|node| point_of(&node));
        if let Some(position) = field {
            click_at(&mut h, position);
            h.event(egui::Event::Text("gain".into()));
            h.run_steps(8);
            walk.view(&mut h, "settings-search", None);
            reset(&mut h);
            assert!(press(&mut h, "settings-reset-search"));
        } else {
            walk.missing("settings-search (no field)");
        }
        return;
    }
    if std::env::var_os("FERROSKY_WALKTHROUGH_AREAS_ONLY").is_some() {
        return;
    }
    guiding(&mut h, walk);
    capture(&mut h, walk);
    sequence(&mut h, walk);
    running(&mut h, walk);
    shell_dialogs(&mut h, walk);
    settings(&mut h, walk);
    platform(&mut h, walk);
    calibration(&mut h, walk);
    recalibration(&mut h, walk);
}

/// Every workspace in Simple mode, then the Add target dialog and the job list.
fn simple_mode(h: &mut H<'_, '_>, walk: &mut Walk) {
    let profile = h.state().equipment.active_profile_id().unwrap();
    h.state_mut()
        .interface
        .apply(InterfaceChange::ProfileMode(profile, InterfaceMode::Simple));
    assert!(!h.state().advanced());
    areas(h, walk);
    guiding(h, walk);
    open(h, Area::Capture);
    walk.view(h, "capture", None);
    open(h, Area::Calibration);
    walk.view(h, "calibration", None);
    open(h, Area::Settings);
    walk.view(h, "settings", None);
    open(h, Area::Sequence);
    walk.view(h, "sequence", None);
    reset(h);
    assert!(press(h, "sequence-add-target"));
    h.run_steps(4);
    walk.dialog(
        h,
        "dialog-add-target",
        DialogSpec::new("sequence-add-target", "sequence-close"),
    );
    reset(h);
    running(h, walk);
}

fn areas(h: &mut H<'_, '_>, walk: &mut Walk) {
    open(h, Area::Tonight);
    wait(h, "observing forecast", 30, |h| h.state().night.loaded());
    walk.view(h, "tonight", None);

    open(h, Area::Rig);
    walk.view(h, "rig", None);
    reset(h);
    open_device(h, DeviceKindDto::Mount);
    if let Some(node) = h
        .query_all_by_label(Language::English.t("devices-park-mount"))
        .last()
    {
        node.scroll_to_me();
    }
    h.run_steps(4);
    walk.view(h, "rig-devices", None);
    reset(h);
    // Profile and session sit in a header that is closed on a short page.
    press(h, "rig-profile-and-session");
    // Let the header finish opening before its buttons are pressed.
    h.run_steps(12);
    if press(h, "equipment-manage-profiles") {
        walk.dialog(
            h,
            "dialog-profiles",
            DialogSpec::new("equipment-manage-profiles", "equipment-close"),
        );
    } else {
        walk.missing("dialog-profiles");
    }
    reset(h);
    if press(h, "rig-end-session") {
        walk.dialog(
            h,
            "dialog-end-session",
            DialogSpec::new("session-end-session", "sequence-close"),
        );
    } else {
        walk.missing("dialog-end-session");
    }

    open(h, Area::Polar);
    h.state_mut().shell.nav.area = Area::Polar;
    walk.view(h, "align-polar", None);
    h.state_mut().shell.nav.area = Area::Focus;
    walk.view(h, "align-focus", None);

    open(h, Area::Targets);
    walk.view(h, "targets", None);
    reset(h);
    target_search(h, walk);
}

fn target_search(h: &mut H<'_, '_>, walk: &mut Walk) {
    let label = Language::English.t("targets-object-name-catalogue-number");
    let field = h
        .query_all_by_label(label)
        .find(|node| node.accesskit_node().role() == Role::TextInput)
        .map(|node| point_of(&node));
    let Some(field) = field else {
        walk.missing("targets-results (no search field)");
        return;
    };
    click_at(h, field);
    h.event(egui::Event::Text("M 42".into()));
    h.run_steps(3);
    if !press(h, "targets-search") {
        walk.missing("targets-results (search button)");
        return;
    }
    let found = wait_soft(h, 30, |h| {
        h.query_all_by_label_contains(" (").next().is_some()
            || h.query_by_label(
                Language::English.t("targets-no-matches-check-name-enter-coordinates"),
            )
            .is_some()
    });
    if !found {
        walk.missing("targets-results (no answer)");
        return;
    }
    walk.view(h, "targets-results", None);
    reset(h);
    let first = h
        .query_all_by_label_contains(" (")
        .find(|node| node.accesskit_node().role() == Role::Button);
    if let Some(node) = first {
        node.click_accesskit();
        h.run_steps(6);
        walk.view(h, "targets-selected", None);
    }
}

fn guiding(h: &mut H<'_, '_>, walk: &mut Walk) {
    for (tab, name) in [
        (GuidingTab::Live, "guiding-live"),
        (GuidingTab::Log, "guiding-log"),
        (GuidingTab::Coach, "guiding-coach"),
        (GuidingTab::Incidents, "guiding-incidents"),
    ] {
        let ctx = h.ctx.clone();
        h.state_mut().shell_action(&ctx, Action::Guiding(tab));
        h.run_steps(10);
        walk.view(h, name, None);
    }
}

fn capture(h: &mut H<'_, '_>, walk: &mut Walk) {
    open(h, Area::Capture);
    walk.view(h, "capture-idle", None);
    reset(h);
    start_capture(h, 0.25);
    let loaded = wait_soft(h, 60, |h| {
        let app = h.state();
        app.capture.image.is_some() && app.snapshot.as_ref().is_some_and(|s| !s.imaging.busy)
    });
    if !loaded {
        walk.missing("capture-viewer (no image)");
        return;
    }
    h.run_steps(10);
    walk.view(h, "capture-viewer", None);
}

fn sequence_tree(h: &mut H<'_, '_>, walk: &mut Walk) {
    use ferrosky_sequencer::build::{TEMPLATE_LRGB, builtin_template};
    let doc = builtin_template(TEMPLATE_LRGB).unwrap().document.clone();
    {
        let app = h.state();
        let client = app.client.clone().unwrap();
        app.runtime
            .block_on(client.sequencer_load(&doc, None))
            .unwrap();
    }
    open(h, Area::Sequence);
    reset(h);
    settle(h, Duration::from_secs(3));
    // Select an item for the inspector with the keyboard path of the tree.
    for _ in 0..3 {
        h.key_press(egui::Key::ArrowDown);
        h.run_steps(2);
    }
    settle(h, Duration::from_secs(1));
    walk.view_with(h, "sequence-tree", Some("sequence-sequence"), None);
}

fn sequence(h: &mut H<'_, '_>, walk: &mut Walk) {
    sequence_tree(h, walk);
    walk.view_with(h, "sequence-palette", Some("sequence-add-items"), None);
    walk.view_with(
        h,
        "sequence-inspector",
        Some("sequence-item-settings"),
        None,
    );
    reset(h);
    press(h, "sequence-sequence");
    // One edit through the palette gives the undo history content.
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::K);
    h.run_steps(3);
    h.event(egui::Event::Text("Annotation".into()));
    h.run_steps(3);
    h.key_press(egui::Key::Enter);
    let edited = wait_soft(h, 20, |h| {
        h.query_by_label(Language::English.t("sequence-undo-2"))
            .is_some_and(|node| !node.accesskit_node().is_disabled())
    });
    if edited {
        if let Some(node) = h.query_by_label(Language::English.t("sequence-undo-2")) {
            node.hover();
        }
        h.run_steps(30);
        walk.view(h, "sequence-history", None);
    } else {
        walk.missing("sequence-history (palette edit did not land)");
    }

    for (button, name, spec, pages) in [
        (
            "sequence-documents",
            "dialog-documents",
            DialogSpec::new("sequence-sequence-documents", "sequence-close"),
            &[
                ("sequence-documents-tab-new", "dialog-documents-new"),
                ("sequence-documents-tab-save", "dialog-documents-save"),
                ("sequence-documents-tab-import", "dialog-documents-import"),
            ][..],
        ),
        (
            "sequence-new-sequence",
            "dialog-wizard",
            DialogSpec::new("sequence-new-sequence", "common-cancel"),
            &[
                ("sequence-wizard-tab-exposures", "dialog-wizard-exposures"),
                ("sequence-wizard-tab-options", "dialog-wizard-options"),
            ][..],
        ),
        (
            "sequence-add-target",
            "dialog-add-target",
            DialogSpec::new("sequence-add-target", "sequence-close"),
            &[][..],
        ),
    ] {
        reset(h);
        if !press(h, button) {
            walk.missing(name);
            continue;
        }
        h.run_steps(4);
        walk.view(h, name, Some(spec));
        for (tab, page) in pages {
            reset(h);
            press(h, tab);
            walk.view(h, page, Some(spec));
        }
        walk.escape(h, name, spec);
    }
}

/// States that need running work: a sequence prompt, the sequence stop confirmation, and the
/// keyboard stop confirmations while an exposure, guiding and the sequence run.
fn running(h: &mut H<'_, '_>, walk: &mut Walk) {
    use ferrosky_sequencer::{Node, SequenceDoc};
    let message = "Rotate the dew shield before the next target, then continue.";
    let mut item = Node::new("utility.messageBox");
    item.params
        .insert("text".into(), serde_json::json!(message));
    let mut root = Node::new("container.sequential");
    root.items.push(item);
    let job = {
        let app = h.state();
        let client = app.client.clone().unwrap();
        app.runtime.block_on(async {
            client
                .sequencer_load(&SequenceDoc::new(root), None)
                .await
                .unwrap();
            client.sequencer_start(false, None).await.unwrap()
        })
    };
    open(h, Area::Capture);
    wait(h, "sequence prompt", 30, |h| {
        h.state().prompts.current(None).is_some()
    });
    h.run_steps(6);
    assert!(
        h.query_by_label(
            h.state()
                .interface
                .language
                .t("prompts-sequence-confirmation")
        )
        .is_some()
    );
    walk.dialog(
        h,
        "dialog-prompt",
        DialogSpec::new_literal(message, "prompts-later"),
    );
    reset(h);

    open(h, Area::Sequence);
    settle(h, Duration::from_secs(1));
    if press(h, "sequence-stop") {
        walk.view(h, "sequence-stop-confirm", None);
        reset(h);
        press(h, "sequence-keep-running");
    } else {
        walk.missing("sequence-stop-confirm");
    }

    open(h, Area::Capture);
    start_capture(h, 60.);
    wait(h, "long exposure", 30, |h| {
        h.state()
            .snapshot
            .as_ref()
            .is_some_and(|s| s.imaging.busy && s.imaging.current_job_id.is_some())
    });
    h.run_steps(4);
    walk.view(h, "capture-running", None);
    for (confirm, name) in [
        (Confirm::One(Stop::Exposure), "dialog-abort-exposure"),
        (Confirm::All, "dialog-stop-all"),
    ] {
        reset(h);
        let ctx = h.ctx.clone();
        h.state_mut().shell_action(&ctx, Action::Confirm(confirm));
        h.run_steps(4);
        let title = match confirm {
            Confirm::One(_) => "shell-abort-exposure-2",
            Confirm::All => "shell-stop-everything",
        };
        walk.dialog(h, name, DialogSpec::new(title, "shell-keep-running"));
    }

    clean_up_running(h, walk, job.id);
}

/// Cancel the exposure, answer the prompt like the operator and let the sequence finish.
fn clean_up_running(h: &mut H<'_, '_>, walk: &mut Walk, job: ferrosky_proto::Uuid) {
    let app = h.state();
    let client = app.client.clone().unwrap();
    if let Some(active) = app.snapshot.as_ref().and_then(|s| s.imaging.current_job_id) {
        let cancelled = app.runtime.block_on(async {
            client.cancel_job(active).await.unwrap();
            client
                .wait_job(active, Duration::from_secs(20))
                .await
                .unwrap()
        });
        assert_eq!(cancelled.state, JobState::Cancelled);
    }
    // "Later" hid the prompt; bring it back and answer it like the operator.
    h.state_mut().prompts.reopen();
    h.run_steps(3);
    if let Some(id) = h.state().prompts.current(None).map(|prompt| prompt.id) {
        let ctx = h.ctx.clone();
        h.state()
            .run_prompt(&ctx, prompts::Request::Answer { id, option: 0 });
    } else {
        walk.failures
            .insert("dialog-prompt: the hidden prompt could not be reopened".into());
    }
    settle(h, Duration::from_secs(1));
    let app = h.state();
    let finished = app.runtime.block_on(async {
        if let Ok(finished) = client.wait_job(job, Duration::from_secs(30)).await {
            finished
        } else {
            client.sequencer_stop().await.unwrap();
            client.wait_job(job, Duration::from_secs(30)).await.unwrap()
        }
    });
    if finished.state != JobState::Succeeded {
        walk.failures.insert(format!(
            "dialog-prompt: answering the prompt did not finish the sequence ({:?})",
            finished.state
        ));
    }
    wait(h, "camera idle", 30, |h| {
        h.state()
            .snapshot
            .as_ref()
            .is_some_and(|s| !s.imaging.busy && s.imaging.current_job_id.is_none())
    });
}

fn shell_dialogs(h: &mut H<'_, '_>, walk: &mut Walk) {
    open(h, Area::Tonight);
    let ctx = h.ctx.clone();
    h.state_mut().shell_action(&ctx, Action::ToggleJobs);
    walk.view(h, "jobs-panel", None);
    h.state_mut().shell_action(&ctx, Action::ToggleJobs);
    for (action, name, spec) in [
        (
            Some(Action::Setup),
            "dialog-setup",
            DialogSpec::new("setup-set-up-ferrosky", "shell-close"),
        ),
        (
            Some(Action::Diagnostics),
            "dialog-diagnostics",
            DialogSpec::new("dialogs-diagnostics-bundle", "shell-close"),
        ),
        (
            Some(Action::About),
            "dialog-about",
            DialogSpec::new("shell-about-ferrosky", "shell-close"),
        ),
        (
            Some(Action::Help),
            "dialog-shortcuts",
            DialogSpec::new("shell-keyboard-shortcuts", "shell-close"),
        ),
        (
            None,
            "dialog-remote",
            DialogSpec::new("dialogs-remote-connection", "shell-close"),
        ),
    ] {
        reset(h);
        let app = h.state_mut();
        if let Some(action) = action {
            app.shell_action(&ctx, action);
        } else {
            app.remote
                .apply(crate::remote::Update::Saved(Ok(Vec::new())));
            app.remote.open();
            app.remote
                .apply(crate::remote::Update::Access(Ok(access_tokens())));
        }
        h.run_steps(4);
        walk.dialog(h, name, spec);
    }
    remote_dialogs(h, walk);
    h.state_mut().nina_import = crate::nina_import::tests::sample();
    h.run_steps(4);
    walk.dialog(
        h,
        "dialog-nina-import",
        DialogSpec::new("import-title", "import-close"),
    );
    reset(h);
    h.state_mut().shell_action(&ctx, Action::Connection);
    h.run_steps(4);
    walk.view(h, "connection", None);
    // The screen opened from a running workstation closes without reconnecting.
    h.state_mut().launch.open = false;
    h.run_steps(4);
}

/// The sign-in form in every state, and the form for a new password.
fn remote_dialogs(h: &mut H<'_, '_>, walk: &mut Walk) {
    for (name, panel) in crate::remote::examples() {
        reset(h);
        h.state_mut().remote = panel;
        h.run_steps(4);
        walk.dialog(
            h,
            name,
            DialogSpec::new("dialogs-remote-connection", "shell-close"),
        );
    }
    h.state_mut().remote = crate::remote::Panel::default();
    reset(h);
}

/// Settings > Web interface in every state.
fn web_pages(h: &mut H<'_, '_>, walk: &mut Walk) {
    open(h, Area::Settings);
    h.state_mut().settings_tab = SettingsTab::Web;
    for (name, panel) in crate::platform::web::examples() {
        h.state_mut().web = panel;
        stage(h, walk, name, None);
    }
}

/// The daemon's administrator, a phone with the longest name and an expired script token.
fn access_tokens() -> Vec<ferrosky_proto::TokenDto> {
    serde_json::from_value(serde_json::json!([
        {"name": "admin", "scope": "admin", "prefix": "fsk_ab12",
         "createdAt": "2026-11-19T16:00:00Z"},
        {"name": "pair-0193f2c1a7b47000800000000000abcd-Wohnzimmer-Tablet-Dachwar", "scope": "control",
         "prefix": "fsk_cd34", "createdAt": "2026-12-01T18:30:00Z",
         "expiresAt": "2099-12-01T18:30:00Z"},
        {"name": "nightly-report", "scope": "read", "prefix": "fsk_ef56",
         "createdAt": "2026-10-01T08:00:00Z", "expiresAt": "2026-11-01T08:00:00Z"}
    ]))
    .unwrap()
}

fn settings(h: &mut H<'_, '_>, walk: &mut Walk) {
    open(h, Area::Settings);
    for (tab, name) in [
        (SettingsTab::Workstation, "settings-workstation"),
        (SettingsTab::Solvers, "settings-solvers"),
        (SettingsTab::Surveys, "settings-hips"),
        (SettingsTab::Images, "settings-images"),
        (SettingsTab::Guiding, "settings-guiding"),
    ] {
        h.state_mut().settings_tab = tab;
        h.run_steps(6);
        if matches!(tab, SettingsTab::Images | SettingsTab::Guiding) {
            wait(h, "profile fields", 30, |h| {
                let label = h.state().interface.language.t("profile-more");
                h.query_by_label(label).is_some()
            });
        }
        walk.view(h, name, None);
        if tab == SettingsTab::Solvers {
            h.state_mut().solvers.open_skyshot();
            settle(h, Duration::from_secs(2));
            walk.view(h, "settings-solvers-index", None);
        }
    }
}

/// Render one state: a dialog (with its Escape check) or a plain view.
fn stage(h: &mut H<'_, '_>, walk: &mut Walk, name: &str, spec: Option<DialogSpec>) {
    reset(h);
    h.run_steps(4);
    match spec {
        Some(spec) => walk.dialog(h, name, spec),
        None => walk.view(h, name, None),
    }
}

/// Notifications, site and time, planetarium target, live stack and the MCP card with injected
/// states: loading, empty, data, error and every question.
#[allow(clippy::too_many_lines)] // one script of injected states
fn platform(h: &mut H<'_, '_>, walk: &mut Walk) {
    use crate::platform::{
        livestack::Done,
        notifications::Kind,
        view_tests::{
            capabilities, fix, gnss, list, loaded, notification_data, picture, planetarium_target,
            session,
        },
    };
    use ferrosky_proto::Uuid;
    use serde_json::json;
    let ctx = h.ctx.clone();
    h.state_mut().features.set(capabilities(&json!({
        "livestackAvailable": true, "mcpEnabled": true,
        "notificationChannels": ["ntfy", "pushover", "discord", "webhook"],
        "planetariumSources": ["stellarium", "cartesDuCiel"]
    })));

    // Settings > Notifications.
    open(h, Area::Settings);
    h.state_mut().settings_tab = SettingsTab::Notifications;
    h.state_mut().notifications.set_loading();
    stage(h, walk, "notify-loading", None);
    h.state_mut()
        .notifications
        .set_failed("The daemon did not answer.");
    stage(h, walk, "notify-error", None);
    h.state_mut()
        .notifications
        .set_data(notification_data(false));
    stage(h, walk, "notify-empty", None);
    h.state_mut()
        .notifications
        .set_data(notification_data(true));
    h.state_mut().notifications.set_test(
        Uuid::from_u128(1),
        "Phone",
        Some(Err("The server answered 401.".to_owned())),
    );
    stage(h, walk, "notify-data", None);
    h.state_mut()
        .notifications
        .set_test(Uuid::from_u128(1), "Phone", None);
    stage(h, walk, "notify-testing", None);
    h.state_mut()
        .notifications
        .set_test(Uuid::from_u128(1), "Phone", Some(Ok(())));
    stage(h, walk, "notify-tested", None);
    h.state_mut().notifications.open_new(Kind::Webhook);
    stage(
        h,
        walk,
        "dialog-notify-add",
        Some(DialogSpec::new(
            "platform-notify-add-title",
            "platform-cancel",
        )),
    );
    h.state_mut().notifications.open_first();
    stage(
        h,
        walk,
        "dialog-notify-edit",
        Some(DialogSpec::new(
            "platform-notify-edit-title",
            "platform-cancel",
        )),
    );
    h.state_mut().notifications.ask_delete_first();
    stage(
        h,
        walk,
        "dialog-notify-delete",
        Some(DialogSpec::new(
            "platform-notify-delete-title",
            "platform-notify-keep",
        )),
    );
    h.state_mut().notifications.set_opened(
        Uuid::from_u128(9),
        "# Session report\n\nTargets: M 42, NGC 7000\nImages: 240 (12 h)\n\n- 01:12 Sequence started\n- 03:12 Sequence finished",
    );
    stage(
        h,
        walk,
        "dialog-notify-report",
        Some(DialogSpec::new("platform-report-view", "shell-close")),
    );

    // Settings > Site and time.
    h.state_mut().settings_tab = SettingsTab::SiteTime;
    h.state_mut().site_sync.set_loading();
    stage(h, walk, "site-loading", None);
    for (state, extra, name) in [
        ("off", json!({}), "site-gnss-off"),
        ("searching", json!({}), "site-gnss-searching"),
        ("fix", fix(), "site-gnss-fix"),
        (
            "error",
            json!({"source": "gpsd", "reason": "gnss-link-lost", "detail": "gpsd closed"}),
            "site-gnss-error",
        ),
    ] {
        let panel = loaded(gnss(state, &extra), state == "fix");
        h.state_mut().site_sync = panel;
        stage(h, walk, name, None);
    }
    h.state_mut().site_sync = loaded(gnss("fix", &fix()), true);
    h.state_mut().site_sync.ask_far_move(912.4, 100.0);
    stage(
        h,
        walk,
        "dialog-site-far-move",
        Some(DialogSpec::new("platform-far-title", "platform-keep-as-is")),
    );
    h.state_mut().site_sync.ask_force_time();
    stage(
        h,
        walk,
        "dialog-site-force-time",
        Some(DialogSpec::new(
            "platform-force-title",
            "platform-keep-as-is",
        )),
    );
    h.state_mut()
        .site_sync
        .set_time_result(Err("The clock could not be set.".to_owned()));
    stage(h, walk, "site-time-error", None);

    web_pages(h, walk);

    // Settings > Updates.
    h.state_mut().settings_tab = SettingsTab::Updates;
    for (name, panel) in crate::platform::update::examples() {
        h.state_mut().updates = panel;
        stage(h, walk, name, None);
    }

    // Settings > MCP.
    h.state_mut().settings_tab = SettingsTab::Mcp;
    for (name, panel) in crate::platform::mcp::examples() {
        h.state_mut().mcp = panel;
        stage(h, walk, name, None);
    }

    // Targets > From planetarium.
    open(h, Area::Targets);
    h.state_mut().planetarium.clear();
    walk.scroll = Some("platform-planetarium-title");
    stage(h, walk, "planetarium-idle", None);
    h.state_mut().planetarium.set_loading();
    stage(h, walk, "planetarium-loading", None);
    h.state_mut()
        .planetarium
        .set_failed("Stellarium is not running on this computer.");
    stage(h, walk, "planetarium-error", None);
    h.state_mut().planetarium.set_target(planetarium_target(
        &json!({"name": "M 42", "rotationDeg": 23.5,
        "catalogObjectId": "M42", "catalogObjectName": "Orion Nebula",
        "catalogSeparationArcmin": 0.3}),
    ));
    stage(h, walk, "planetarium-target", None);
    walk.scroll = None;

    // Capture > Live stack.
    open(h, Area::Capture);
    h.state_mut().capture_tab = super::CaptureTab::LiveStack;
    h.state_mut().livestack.set_loading();
    stage(h, walk, "livestack-loading", None);
    h.state_mut()
        .livestack
        .set_failed("The daemon did not answer.");
    stage(h, walk, "livestack-error", None);
    h.state_mut().livestack.set_list(list(vec![]));
    stage(h, walk, "livestack-empty", None);
    h.state_mut()
        .livestack
        .set_list(list(vec![session(1, "waiting", "L", 0, 1)]));
    stage(h, walk, "livestack-waiting", None);
    h.state_mut().livestack.set_list(list(vec![
        session(1, "running", "L", 24, 1),
        session(2, "stopped", "Ha", 12, 1),
        session(3, "failed", "OIII", 0, 1),
    ]));
    h.state_mut().livestack.set_preview(&ctx, picture());
    stage(h, walk, "livestack-running", None);
    h.state_mut().livestack.set_note(Ok(Done::Stopped));
    stage(h, walk, "livestack-note", None);
    h.state_mut().livestack.ask_stop();
    stage(
        h,
        walk,
        "dialog-livestack-stop",
        Some(DialogSpec::new(
            "platform-live-stop-title",
            "platform-live-keep-running",
        )),
    );
    h.state_mut().capture_tab = super::CaptureTab::Frames;

    // Remote connection > AI clients (MCP), scrolled into view.
    open(h, Area::Tonight);
    for (enabled, name) in [
        (true, "dialog-remote-mcp"),
        (false, "dialog-remote-mcp-off"),
    ] {
        h.state_mut()
            .features
            .set(capabilities(&json!({"mcpEnabled": enabled})));
        reset(h);
        let app = h.state_mut();
        app.remote
            .apply(crate::remote::Update::Saved(Ok(Vec::new())));
        app.remote.open();
        app.remote
            .apply(crate::remote::Update::Access(Ok(access_tokens())));
        h.run_steps(4);
        walk.scroll = Some("platform-mcp-title");
        walk.dialog(
            h,
            name,
            DialogSpec::new("dialogs-remote-connection", "shell-close"),
        );
        walk.scroll = None;
    }
}

fn calibration(h: &mut H<'_, '_>, walk: &mut Walk) {
    open(h, Area::Calibration);
    h.state_mut().flats.invalidate();
    if !wait_soft(h, 30, |h| h.state().flats.filter_count() >= 2) {
        walk.missing("flats-editor (filters never loaded)");
        return;
    }
    h.run_steps(4);
    walk.view(h, "flats-editor", None);
    let ctx = h.ctx.clone();
    let requests = h.state_mut().flats.start_first_filters(3, 6);
    for request in requests {
        h.state().run_flats(&ctx, request);
    }
    let running = |h: &H<'_, '_>| {
        h.state().snapshot.as_ref().and_then(|s| {
            s.jobs
                .iter()
                .find(|job| job.kind == "flats.run" && !job.state.is_terminal())
                .map(|job| job.id)
        })
    };
    if !wait_soft(h, 30, |h| running(h).is_some()) {
        walk.missing("flats-progress (no flat run job)");
        return;
    }
    settle(h, Duration::from_secs(3));
    walk.view(h, "flats-progress", None);
    if h.state().flats.visible_prompt().is_some() {
        walk.view(h, "flats-prompt", None);
    }
    reset(h);
    if press(h, "flats-cancel-run") {
        walk.dialog(
            h,
            "dialog-flats-cancel",
            DialogSpec::new("flats-cancel-flat-run", "flats-keep-running"),
        );
    } else {
        walk.missing("dialog-flats-cancel");
    }
    if !wait_soft(h, 120, |h| running(h).is_none()) {
        let app = h.state();
        walk.missing(&format!(
            "flats-finished (run did not finish; frames {:?}, prompt {:?})",
            app.flats.finished_frames(),
            app.flats.visible_prompt()
        ));
        if let Some(id) = running(h) {
            let app = h.state();
            let client = app.client.clone().unwrap();
            let _ = app.runtime.block_on(async {
                client.cancel_job(id).await?;
                client.wait_job(id, Duration::from_secs(30)).await
            });
        }
        return;
    }
    if !wait_soft(h, 30, |h| h.state().flats.trained_count() >= 2) {
        walk.missing("flats-trained (no trained exposures)");
    }
    h.run_steps(6);
    walk.view(h, "flats-finished", None);
    reset(h);
    // Trained exposures and their clear action live in the editor of the next run.
    press(h, "flats-new-run");
    h.run_steps(4);
    if let Some(node) = h
        .query_all_by_label_contains("Trained exposures (")
        .find(|node| !node.accesskit_node().is_disabled())
    {
        node.click_accesskit();
    }
    h.run_steps(6);
    if let Some(node) = h
        .query_all_by_label(Language::English.t("flats-clear-all"))
        .last()
    {
        node.scroll_to_me();
    }
    h.run_steps(4);
    walk.view(h, "flats-trained", None);
    reset(h);
    if press(h, "flats-clear-all") {
        walk.dialog(
            h,
            "dialog-flats-clear",
            DialogSpec::new("flats-delete-all-trained-exposures", "flats-keep-them"),
        );
    } else {
        walk.missing("dialog-flats-clear");
    }
}

/// The recalibration confirmation needs guiding stopped first.
fn recalibration(h: &mut H<'_, '_>, walk: &mut Walk) {
    use ferrosky_proto::GuiderStateKind as State;
    let ctx = h.ctx.clone();
    h.state_mut()
        .shell_action(&ctx, Action::Guiding(GuidingTab::Live));
    h.state_mut()
        .run_guiding(&ctx, crate::guiding_controls::Request::Stop);
    wait(h, "guiding stopped", 60, |h| {
        let app = h.state();
        !app.guiding_pending
            && app
                .snapshot
                .as_ref()
                .is_some_and(|s| s.guider.state == State::Stopped)
    });
    reset(h);
    if press(h, "guiding-recalibrate") {
        walk.dialog(
            h,
            "dialog-recalibrate",
            DialogSpec::new("guiding-replace-guide-calibration", "common-cancel"),
        );
    } else {
        walk.missing("dialog-recalibrate");
    }
    // Park is disabled while guide pulses run.
    open(h, Area::Rig);
    open_device(h, DeviceKindDto::Mount);
    reset(h);
    if let Some(node) = h
        .query_all_by_label(Language::English.t("devices-park-mount"))
        .last()
    {
        node.scroll_to_me();
    }
    h.run_steps(4);
    if press(h, "devices-park-mount") {
        walk.dialog(
            h,
            "dialog-park",
            DialogSpec::new("devices-park-mount-question", "devices-keep-position"),
        );
    } else {
        walk.missing("dialog-park");
    }
}

// ---------------------------------------------------------------------------------------------
// Matrix and checks

#[derive(Clone, Copy)]
struct DialogSpec {
    /// Fluent id of the title, or the literal title.
    title: Text,
    /// Fluent id of the safe action (close, cancel, keep running).
    safe: &'static str,
}

#[derive(Clone, Copy)]
enum Text {
    Id(&'static str),
    Literal(&'static str),
}

impl Text {
    fn get(self, language: Language) -> &'static str {
        match self {
            Self::Id(id) => language.t(id),
            Self::Literal(text) => text,
        }
    }
}

impl DialogSpec {
    fn new(title: &'static str, safe: &'static str) -> Self {
        Self {
            title: Text::Id(title),
            safe,
        }
    }

    fn new_literal(title: &'static str, safe: &'static str) -> Self {
        Self {
            title: Text::Literal(title),
            safe,
        }
    }
}

struct Probe {
    layer: egui::LayerId,
    rect: egui::Rect,
    interact: egui::Rect,
    interactive: bool,
    focusable: bool,
    enabled: bool,
    label: Option<String>,
}

struct Walk {
    output: PathBuf,
    ids: HashSet<String>,
    prefixes: HashSet<String>,
    failures: BTreeSet<String>,
    views: Vec<String>,
    dialogs: Vec<String>,
    pngs: usize,
    /// A Fluent id scrolled into view before each render (long dialogs and pages).
    scroll: Option<&'static str>,
}

impl Walk {
    fn new(output: PathBuf) -> Self {
        let mut ids = HashSet::new();
        let locales = Path::new(env!("CARGO_MANIFEST_DIR")).join("locales/en");
        for entry in std::fs::read_dir(locales).unwrap() {
            let text = std::fs::read_to_string(entry.unwrap().path()).unwrap();
            for line in text.lines() {
                if let Some((id, _)) = line.split_once('=') {
                    let id = id.trim();
                    if !line.starts_with([' ', '\t', '#', '.', '-'])
                        && !id.is_empty()
                        && id
                            .chars()
                            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
                    {
                        ids.insert(id.to_owned());
                    }
                }
            }
        }
        let prefixes = ids
            .iter()
            .filter_map(|id| id.split('-').next())
            .map(str::to_owned)
            .collect();
        Self {
            output,
            ids,
            prefixes,
            failures: BTreeSet::new(),
            views: Vec::new(),
            dialogs: Vec::new(),
            pngs: 0,
            scroll: None,
        }
    }

    fn missing(&mut self, view: &str) {
        self.failures
            .insert(format!("{view}: state could not be reached"));
    }

    fn view(&mut self, h: &mut H<'_, '_>, name: &str, dialog: Option<DialogSpec>) {
        self.view_with(h, name, None, dialog);
    }

    fn dialog(&mut self, h: &mut H<'_, '_>, name: &str, spec: DialogSpec) {
        self.view(h, name, Some(spec));
        self.escape(h, name, spec);
    }

    /// Render one state over the whole matrix; `tab` is a Fluent id clicked before each render
    /// when present (compact panes reset when the window grows).
    fn view_with(
        &mut self,
        h: &mut H<'_, '_>,
        name: &str,
        tab: Option<&'static str>,
        dialog: Option<DialogSpec>,
    ) {
        if dialog.is_some() {
            if !self
                .dialogs
                .iter()
                .any(|known| name.starts_with(known.as_str()))
            {
                self.dialogs.push(name.to_owned());
            }
        } else {
            self.views.push(name.to_owned());
        }
        for theme in THEMES {
            let sizes: &[(u16, u16)] = if std::env::var_os("FERROSKY_WORKSTATION_REVIEW").is_some()
            {
                // Keep all three themes and both languages on the constrained
                // windows. Sample the larger desktop classes on the views
                // with width-dependent columns, canvases and preview tools.
                if theme == Theme::Dark
                    && matches!(
                        name,
                        "tonight"
                            | "align-focus"
                            | "targets-selected"
                            | "guiding-live"
                            | "capture-viewer"
                            | "atlas"
                            | "rig"
                            | "sequence-tree"
                    )
                {
                    &[
                        (1280, 720),
                        (810, 550),
                        (800, 480),
                        (1024, 600),
                        (1024, 640),
                        (1920, 1080),
                        (2560, 1440),
                        (3840, 2160),
                    ]
                } else {
                    &[(1280, 720), (810, 550), (800, 480)]
                }
            } else {
                &SIZES
            };
            for &(width, height) in sizes {
                for language in LANGUAGES {
                    configure(h, theme, language, width, height);
                    if let Some(tab) = tab {
                        press(h, tab);
                    }
                    h.run_steps(3);
                    if let Some(id) = self.scroll {
                        let label = language.t(id);
                        if let Some(node) = h.query_all_by_label(label).last() {
                            node.scroll_to_me();
                        }
                        h.run_steps(4);
                    }
                    let scale = pixels_per_point();
                    let scale = if (scale - 1.0).abs() < f32::EPSILON {
                        String::new()
                    } else {
                        format!("@{scale}x")
                    };
                    let tag = format!(
                        "{}-{}-{width}x{height}{scale}-{name}",
                        theme_name(theme),
                        language_code(language)
                    );
                    match h.render() {
                        Ok(frame) => {
                            match frame.save(self.output.join(format!("{tag}.png"))) {
                                Ok(()) => self.pngs += 1,
                                Err(error) => {
                                    self.failures.insert(format!("{tag}: save failed: {error}"));
                                }
                            }
                            self.check(h, &frame, &tag, theme, dialog);
                        }
                        Err(error) => {
                            self.failures
                                .insert(format!("{tag}: render failed: {error}"));
                        }
                    }
                }
            }
        }
    }

    /// Escape closes the dialog and never opens a stop confirmation on the way.
    fn escape(&mut self, h: &mut H<'_, '_>, name: &str, spec: DialogSpec) {
        // Close it in the layout it was opened in: some dialogs return focus to their opener,
        // whose id can differ in the compact layout.
        reset(h);
        let language = h.state().interface.language;
        let safe = language.t(spec.safe);
        let title = spec.title.get(language);
        let had_confirm = h.state().shell.confirm.is_some();
        let before = count_label(h, safe) + count_label(h, title);
        h.key_press(egui::Key::Escape);
        h.run_steps(4);
        let after = count_label(h, safe) + count_label(h, title);
        if after >= before {
            self.failures
                .insert(format!("{name}: Escape did not close the dialog"));
        }
        if !had_confirm && h.state().shell.confirm.is_some() {
            self.failures.insert(format!(
                "{name}: Escape on the dialog also opened a stop confirmation"
            ));
            h.state_mut().shell.confirm = None;
        }
        reset(h);
    }

    #[allow(clippy::too_many_lines, reason = "one list of checks over every probe")]
    fn check(
        &mut self,
        h: &H<'_, '_>,
        frame: &image::RgbaImage,
        tag: &str,
        theme: Theme,
        dialog: Option<DialogSpec>,
    ) {
        let ctx = &h.ctx;
        let screen = ctx.content_rect();
        let probes = probes(h);
        let bar = egui::Id::unique("ferrosky.stop");
        let chrome = probes.iter().any(|probe| probe.layer.id == bar);
        let panel = |id: &str| {
            chrome
                .then(|| PanelState::load(ctx, egui::Id::unique(id)).map(|state| state.outer_rect))
                .flatten()
        };
        let regions = [("top bar", panel("ferrosky.top-bar"))];
        let mut problems = BTreeSet::new();
        overlays(ctx, &probes, bar, &mut problems);
        for probe in &probes {
            let Some(label) = probe.label.as_deref().map(str::trim) else {
                continue;
            };
            if label.is_empty() {
                continue;
            }
            if self.raw_id(label) {
                problems.insert(format!("raw Fluent id {label:?}"));
            }
            if probe.rect.area() <= 0. {
                continue;
            }
            let short = shorten(label);
            // The step strip of the focus view scrolls sideways on narrow windows (with a bar
            // drawn at rest), so its off-screen steps are not clipped content.
            if Self::scrolls_sideways(label) {
                continue;
            }
            if probe.rect.max.x <= screen.min.x + 1. || probe.rect.min.x >= screen.max.x - 1. {
                problems.insert(format!(
                    "{short:?} lies outside the window at x {:.0}..{:.0}",
                    probe.rect.min.x, probe.rect.max.x
                ));
                continue;
            }
            if !probe.interact.is_positive() {
                continue;
            }
            if probe.interact.width() + 1. < probe.rect.width() {
                problems.insert(format!(
                    "{short:?} clipped sideways: {:.0} of {:.0} pt visible",
                    probe.interact.width(),
                    probe.rect.width()
                ));
            }
            if probe.interact.right() > screen.right() + 0.5 {
                problems.insert(format!("{short:?} runs past the right window edge"));
            }
            if !probe.interactive || probe.layer.id == bar {
                continue;
            }
            for (name, region) in regions {
                let Some(region) = region else { continue };
                let overlap = probe.interact.intersect(region);
                let own = probe.layer.order == egui::Order::Background
                    && region.expand(1.).contains_rect(probe.interact);
                if overlap.is_positive() && overlap.area() > 1. && !own {
                    problems.insert(format!(
                        "{short:?} ({:?} layer) overlaps the {name} by {:.0}x{:.0} pt",
                        probe.layer.order,
                        overlap.width(),
                        overlap.height()
                    ));
                }
            }
        }
        let mut texts = Vec::new();
        for clipped in &h.output().shapes {
            collect_texts(&clipped.shape, &mut texts);
        }
        for text in texts {
            if self.raw_id(text.trim()) {
                problems.insert(format!("raw Fluent id painted: {:?}", text.trim()));
            }
        }
        if theme == Theme::Night {
            let mut lit = frame
                .enumerate_pixels()
                .filter(|(_, _, pixel)| pixel[1] != 0 || pixel[2] != 0);
            if let Some((x, y, pixel)) = lit.next() {
                problems.insert(format!(
                    "{} non-red pixels in Night, first at {x},{y} = {:?}",
                    lit.count() + 1,
                    pixel.0
                ));
            }
        }
        if let Some(spec) = dialog {
            let safe = h.state().interface.language.t(spec.safe);
            safe_action(&probes, safe, screen, &mut problems);
        }
        if let Some(error) = h.state().shell.toasts.last_error() {
            problems.insert(format!("error toast: {}", shorten(error)));
        }
        for problem in problems {
            self.failures.insert(format!("{tag}: {problem}"));
        }
    }

    /// Labels of the focus step strip, the one horizontally scrolling list in the walkthrough.
    fn scrolls_sideways(label: &str) -> bool {
        ["Step ", "Schritt "]
            .iter()
            .any(|prefix| label.starts_with(prefix))
            && label.contains("HFR")
    }

    fn raw_id(&self, text: &str) -> bool {
        if self.ids.contains(text) {
            return true;
        }
        text.contains('-')
            && text
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
            && text
                .split('-')
                .next()
                .is_some_and(|prefix| self.prefixes.contains(prefix))
            && text.split('-').count() >= 3
    }

    /// Write the report; returns it when anything failed.
    fn finish(self, elapsed: Duration) -> String {
        let mut report = String::new();
        let _ = writeln!(
            report,
            "walkthrough: {} views, {} dialogs, {} PNGs, {} failures, {:.0} s",
            self.views.len(),
            self.dialogs.len(),
            self.pngs,
            self.failures.len(),
            elapsed.as_secs_f64()
        );
        let _ = writeln!(report, "views: {}", self.views.join(", "));
        let _ = writeln!(report, "dialogs: {}", self.dialogs.join(", "));
        for failure in &self.failures {
            let _ = writeln!(report, "  {failure}");
        }
        std::fs::write(self.output.join("walkthrough-report.txt"), &report).unwrap();
        eprintln!("{report}");
        if self.failures.is_empty() {
            String::new()
        } else {
            report
        }
    }
}

/// Every widget of the last pass with its accessible label (from the accesskit tree) and its
/// clipped interaction rectangle (from egui's widget rects).
fn probes(h: &H<'_, '_>) -> Vec<Probe> {
    let ctx = &h.ctx;
    let mut rects: std::collections::HashMap<u64, egui::WidgetRect> = ctx.viewport(|viewport| {
        viewport
            .prev_pass
            .widgets
            .layers()
            .flat_map(|(_, rects)| rects.iter())
            .map(|rect| (rect.id.value(), *rect))
            .collect()
    });
    let mut labels: std::collections::HashMap<u64, String> = std::collections::HashMap::new();
    for node in h.root().children_recursive() {
        let node = node.accesskit_node();
        if let Some(label) = node.label().or_else(|| node.value()) {
            // The upper half is the id egui gave the widget, the lower half names the tree.
            #[allow(clippy::cast_possible_truncation, reason = "64 bits remain")]
            let id = (u128::from(node.id()) >> 64) as u64;
            labels.insert(id, label);
        }
    }
    rects
        .drain()
        .map(|(id, rect)| {
            let rect = ctx
                .layer_transform_to_global(rect.layer_id)
                .map_or(rect, |transform| rect.transform(transform));
            Probe {
                layer: rect.layer_id,
                rect: rect.rect,
                interact: rect.interact_rect,
                interactive: rect.sense.senses_click() || rect.sense.is_focusable(),
                focusable: rect.sense.is_focusable(),
                enabled: rect.enabled,
                label: labels.remove(&id),
            }
        })
        .collect()
}

/// Dialogs and popups (their frames carry no label) stay inside the window.
fn overlays(ctx: &egui::Context, probes: &[Probe], bar: egui::Id, problems: &mut BTreeSet<String>) {
    let screen = ctx.content_rect();
    let floating: HashSet<_> = probes
        .iter()
        .filter(|probe| probe.layer.order != egui::Order::Background && probe.layer.id != bar)
        .map(|probe| probe.layer.id)
        .collect();
    for id in floating {
        if let Some(area) = egui::AreaState::load(ctx, id) {
            let rect = area.rect();
            if rect.min.y < screen.min.y - 1. || rect.max.y > screen.max.y + 1. {
                problems.insert(format!(
                    "an overlay reaches outside the window: y {:.0}..{:.0}",
                    rect.min.y, rect.max.y
                ));
            }
        }
    }
}

/// The safe action of a dialog is present, enabled, focusable and fully visible.
fn safe_action(probes: &[Probe], safe: &str, screen: egui::Rect, problems: &mut BTreeSet<String>) {
    let Some(probe) = probes
        .iter()
        .rfind(|probe| probe.label.as_deref() == Some(safe) && probe.focusable)
    else {
        problems.insert(format!("safe action {safe:?} missing or not focusable"));
        return;
    };
    if !probe.enabled {
        problems.insert(format!("safe action {safe:?} is disabled"));
    }
    if !screen.contains_rect(probe.rect)
        || probe.interact.width() + 1. < probe.rect.width()
        || probe.interact.height() + 1. < probe.rect.height()
    {
        problems.insert(format!(
            "safe action {safe:?} not fully visible: {:?}",
            probe.rect
        ));
    }
}

fn collect_texts(shape: &egui::Shape, texts: &mut Vec<String>) {
    match shape {
        egui::Shape::Text(text) => texts.push(text.galley.text().to_owned()),
        egui::Shape::Vec(shapes) => {
            for shape in shapes {
                collect_texts(shape, texts);
            }
        }
        _ => {}
    }
}

fn count_label(h: &H<'_, '_>, label: &str) -> usize {
    probes(h)
        .iter()
        .filter(|probe| probe.label.as_deref() == Some(label) && probe.interact.is_positive())
        .count()
}

fn shorten(text: &str) -> String {
    let mut short: String = text.chars().take(48).collect();
    if short.len() < text.len() {
        short.push('…');
    }
    short
}

fn theme_name(theme: Theme) -> &'static str {
    match theme {
        Theme::Day => "day",
        Theme::Dark => "dark",
        Theme::Night => "night",
    }
}

fn language_code(language: Language) -> &'static str {
    match language {
        Language::English => "en",
        Language::German => "de",
    }
}

// ---------------------------------------------------------------------------------------------
// Driving the workstation

/// The display scale of the walkthrough from `FERROSKY_PIXELS_PER_POINT`, 1 when unset. Sizes
/// stay in points, so 2 renders a `HiDPI` screen with twice the pixels.
fn pixels_per_point() -> f32 {
    std::env::var("FERROSKY_PIXELS_PER_POINT")
        .ok()
        .and_then(|value| value.parse::<f32>().ok())
        .filter(|scale| (0.5..=4.0).contains(scale))
        .unwrap_or(1.0)
}

fn configure(h: &mut H<'_, '_>, theme: Theme, language: Language, width: u16, height: u16) {
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    if app.theme != theme {
        app.apply_interface(&ctx, InterfaceChange::Theme(theme));
    }
    if app.interface.language != language {
        app.apply_interface(&ctx, InterfaceChange::Language(language));
    }
    h.set_size(egui::vec2(f32::from(width), f32::from(height)));
    h.run_steps(3);
}

/// Back to the reference configuration used for driving the interface by its English labels.
fn reset(h: &mut H<'_, '_>) {
    configure(h, Theme::Day, Language::English, 1280, 720);
}

fn open(h: &mut H<'_, '_>, area: Area) {
    let ctx = h.ctx.clone();
    // egui keeps focus on a widget for one frame after it disappears, and the accesskit
    // consumer in kittest rejects a tree whose focus is missing; a rail click drops it too.
    if let Some(focused) = ctx.memory(egui::Memory::focused) {
        ctx.memory_mut(|memory| memory.surrender_focus(focused));
    }
    h.state_mut().shell_action(&ctx, Action::Open(area));
    h.run_steps(4);
}

/// Choose a device page on Rig (the Rig opens on the camera).
fn open_device(h: &mut H<'_, '_>, kind: DeviceKindDto) {
    let ctx = h.ctx.clone();
    if let Some(focused) = ctx.memory(egui::Memory::focused) {
        ctx.memory_mut(|memory| memory.surrender_focus(focused));
    }
    h.state_mut().shell_action(&ctx, Action::OpenDevice(kind));
    h.run_steps(4);
}

/// Click the last enabled widget labelled with this Fluent id in the current language.
fn press(h: &mut H<'_, '_>, id: &'static str) -> bool {
    let label = h.state().interface.language.t(id);
    let clicked = {
        let nodes: Vec<_> = h
            .query_all_by_label(label)
            .filter(|node| !node.accesskit_node().is_disabled())
            .collect();
        let node = nodes
            .iter()
            .rev()
            .find(|node| node.accesskit_node().role() == Role::Button)
            .or_else(|| nodes.last());
        node.map(egui_kittest::Node::click_accesskit).is_some()
    };
    h.run_steps(4);
    clicked
}

/// The center of an accessibility node in points; accesskit reports physical pixels.
fn point_of(node: &egui_kittest::Node<'_>) -> egui::Pos2 {
    (node.rect().center().to_vec2() / pixels_per_point()).to_pos2()
}

fn click_at(h: &mut H<'_, '_>, pos: egui::Pos2) {
    h.event(egui::Event::PointerMoved(pos));
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::default(),
        });
    }
    h.run_steps(3);
}

fn start_capture(h: &mut H<'_, '_>, exposure_s: f64) {
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    app.capture.exposure = exposure_s;
    app.start_capture(&ctx);
}

fn settle(h: &mut H<'_, '_>, duration: Duration) {
    let until = Instant::now() + duration;
    while Instant::now() < until {
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn wait_soft(h: &mut H<'_, '_>, seconds: u64, done: impl Fn(&H<'_, '_>) -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(seconds);
    while !done(h) {
        if Instant::now() >= deadline {
            return false;
        }
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(25));
    }
    true
}

fn wait(h: &mut H<'_, '_>, what: &str, seconds: u64, done: impl Fn(&H<'_, '_>) -> bool) {
    assert!(
        wait_soft(h, seconds, done),
        "timed out waiting for {what}; notice {:?}; toast {:?}",
        h.state().notice,
        h.state().shell.toasts.last_error()
    );
}
