// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Whole-window keyboard paths for the night plan, using an isolated simulator.

use super::{
    App, Area,
    tests::{runtime_shutdown, workstation_fixture},
};
use crate::i18n::tr;
use crate::test_window::BuildCtx;
use crate::{
    scheduler::tests::{editing, ready},
    theme::Theme,
    ui_preferences::Language,
};
use eframe::egui::{Key, Modifiers};
use egui_kittest::{Harness, kittest::Queryable};

type Window<'a, 'b> = Harness<'a, &'b mut App>;

fn focus(h: &mut Window<'_, '_>, key: &'static str) {
    let label = h.state().interface.language.t(key);
    focus_label(h, label);
}

fn focus_label(h: &mut Window<'_, '_>, label: &str) {
    for _ in 0..100 {
        h.key_press(Key::Tab);
        h.run_steps(2);
        let focused = h
            .query_all_by_label(label)
            .find(egui_kittest::Node::is_focused)
            .map(|n| n.rect());
        if let Some(rect) = focused {
            assert!(
                rect.left() >= 0.
                    && rect.right() <= 810.
                    && rect.top() >= 0.
                    && rect.bottom() <= 550.,
                "clipped {label} {rect:?}"
            );

            return;
        }
    }
    panic!(
        "unreachable {label}, {}, matching nodes: {:?}",
        crate::scheduler::tests::state(&h.state().sequence.night),
        h.query_all_by_label(label)
            .map(|n| n.rect())
            .collect::<Vec<_>>()
    );
}

fn activate(h: &mut Window<'_, '_>, key: &'static str) {
    focus(h, key);
    h.key_press(Key::Enter);
    h.run_steps(3);
}

#[test]
fn night_plan_full_window() {
    let (daemon, mut app, _ctx, _profile, _temp) = workstation_fixture();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        app.runtime
            .block_on(crate::scheduler::tests::seed(app.client.as_ref().unwrap()));
        for theme in [Theme::Day, Theme::Dark, Theme::Night] {
            for language in [Language::English, Language::German] {
                walk(&mut app, theme, language);
            }
        }
    }));
    runtime_shutdown(daemon, app);
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}

fn walk(app: &mut App, theme: Theme, language: Language) {
    app.interface.language = language;
    app.theme = theme;
    app.shell.nav.area = Area::Sequence;
    app.sequence.night = crate::scheduler::Panel::default();
    let mut init = true;
    let mut h = Harness::builder().with_size([810., 550.]).build_ctx_state(
        |ctx, app| {
            if std::mem::take(&mut init) {
                app.theme.apply(ctx);
                ctx.request_repaint();
            } else {
                app.show(&mut crate::test_window::root(ctx));
            }
        },
        app,
    );
    h.run_steps(5);
    activate(&mut h, "scheduler-title");
    assert!(h.state().sequence.night.open);
    wait_loaded(&mut h);
    activate(&mut h, "scheduler-new");
    focus(&mut h, "scheduler-add-target");
    assert!(editing(&h.state().sequence.night));
    activate(&mut h, "scheduler-cancel");
    wait_loaded(&mut h);
    assert!(!editing(&h.state().sequence.night));
    activate(&mut h, "scheduler-edit");
    assert!(editing(&h.state().sequence.night));
    activate(&mut h, "scheduler-save");
    wait_loaded(&mut h);
    let first = crate::scheduler::tests::first(&h.state().sequence.night);
    focus(&mut h, "scheduler-rank");
    h.key_press_modifiers(Modifiers::ALT, Key::ArrowDown);
    h.run_steps(3);
    wait_loaded(&mut h);
    assert_ne!(
        first,
        crate::scheduler::tests::first(&h.state().sequence.night)
    );
    activate(&mut h, "scheduler-visibility");
    wait_loaded(&mut h);
    assert!(crate::scheduler::tests::has_chart(
        &h.state().sequence.night
    ));
    crate::scheduler::tests::sample_progress(&mut h.state_mut().sequence.night);
    h.run_steps(3);
    activate(&mut h, "scheduler-frames");
    wait_loaded(&mut h);
    activate(&mut h, "scheduler-back");
    wait_loaded(&mut h);
    // The night is simulated without a button.
    assert!(crate::scheduler::tests::has_preview(
        &h.state().sequence.night
    ));
    let before = crate::scheduler::tests::projects(&h.state().sequence.night);
    let name = crate::scheduler::tests::first_name(&h.state().sequence.night);
    let delete = tr!(language, "scheduler-delete-named", name = name);
    focus_label(&mut h, &delete);
    h.key_press(Key::Enter);
    h.run_steps(3);
    activate(&mut h, "scheduler-cancel");
    assert_eq!(
        crate::scheduler::tests::projects(&h.state().sequence.night),
        before
    );
    h.state_mut().sequence.night = ready();
    h.run_steps(3);
    for (mut panel, key) in crate::scheduler::tests::states(language) {
        panel.open = true;
        h.state_mut().sequence.night = panel;
        h.run_steps(3);
        let label = language.t(key);
        assert!(
            h.query_all_by_label_contains(label).next().is_some(),
            "missing {label}"
        );
    }
    h.state_mut().sequence.night = ready();
    h.state_mut().sequence.night.open = true;
    let client = h.state_mut().client.take();
    h.run_steps(2);
    h.get_by_label(language.t("sequence-connect-ferrosky-daemon-build-run"));
    h.state_mut().client = client;
    h.state_mut().sequence.night.open = false;
    h.run_steps(4);
    activate(&mut h, "scheduler-title");
    assert!(h.state().sequence.night.open);
    wait_loaded(&mut h);
}

/// The example fills an empty night plan with four targets; a plan is saved, deleted and loaded.
#[test]
fn saved_night_plans() {
    let (daemon, mut app, _ctx, _profile, _temp) = workstation_fixture();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        plans(&mut app);
    }));
    runtime_shutdown(daemon, app);
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}

fn plans(app: &mut App) {
    let l = Language::English;
    app.interface.language = l;
    app.shell.nav.area = Area::Sequence;
    let mut init = true;
    let mut h = Harness::builder().with_size([810., 550.]).build_ctx_state(
        |ctx, app| {
            if std::mem::take(&mut init) {
                app.theme.apply(ctx);
                ctx.request_repaint();
            } else {
                app.show(&mut crate::test_window::root(ctx));
            }
        },
        app,
    );
    let until = |h: &mut Window<'_, '_>, label: &str| {
        let start = std::time::Instant::now();
        while h.query_all_by_label_contains(label).next().is_none() {
            assert!(start.elapsed().as_secs() < 20, "missing {label}");
            h.step();
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        h.run_steps(3);
    };
    let press = |h: &mut Window<'_, '_>, label: &str| {
        until(h, label);
        h.get_by_label(label).click_accesskit();
        h.run_steps(3);
    };
    let targets = |h: &Window<'_, '_>| {
        let app = h.state();
        let client = app.client.as_ref().unwrap();
        let list = app.runtime.block_on(client.scheduler().projects()).unwrap();
        list.projects
            .iter()
            .filter(|stored| stored.project.enabled)
            .map(|stored| stored.project.targets.len())
            .sum::<usize>()
    };
    h.run_steps(3);
    press(&mut h, l.t("scheduler-title"));
    press(&mut h, l.t("scheduler-plan-example"));
    // The night is shown at once.
    until(&mut h, l.t("scheduler-lunar"));
    assert_eq!(targets(&h), 4);

    press(&mut h, l.t("scheduler-plans"));
    until(&mut h, "Load plan Example night");
    h.get_by_role_and_label(
        eframe::egui::accesskit::Role::TextInput,
        l.t("scheduler-plan-name"),
    )
    .focus();
    h.run_steps(2);
    h.event(eframe::egui::Event::Text("Winter".to_owned()));
    h.run_steps(2);
    press(&mut h, l.t("scheduler-plan-save"));
    until(&mut h, "Load plan Winter");
    press(&mut h, "Delete plan Example night");
    press(&mut h, l.t("scheduler-plan-delete-yes"));
    let start = std::time::Instant::now();
    while h.query_by_label("Load plan Example night").is_some() {
        assert!(start.elapsed().as_secs() < 20, "the plan stays");
        h.step();
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    press(&mut h, "Load plan Winter");
    until(&mut h, l.t("scheduler-lunar"));
    assert_eq!(targets(&h), 4);
}

fn wait_loaded(h: &mut Window<'_, '_>) {
    let start = std::time::Instant::now();
    while !crate::scheduler::tests::loaded(&h.state().sequence.night) {
        assert!(start.elapsed().as_secs() < 10, "scheduler did not load");
        h.step();
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    h.run_steps(3);
}
