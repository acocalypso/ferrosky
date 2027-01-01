// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use super::{
    Action, Area, Confirm, Nav, Safety, Shell, Stop, chips, rail, shortcuts, status_word, stop,
    top_bar,
};
use crate::test_window::{BuildCtx, RunCtx};
use crate::theme::{self, Density, Theme, components::Status};
use crate::ui_preferences::Language;
use eframe::egui::{self, Key, Modifiers};
use egui_kittest::{Harness, kittest::Queryable};

fn load() -> crate::host_load::Line {
    let mut load = crate::host_load::HostLoad::default();
    load.apply(Some(crate::host_load::example()));
    load.line(Language::German).expect("a full reading")
}

fn key_event(key: Key, modifiers: Modifiers) -> egui::Event {
    egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    }
}

fn actions(shell: &Shell, safety: &Safety, key: Key, modifiers: Modifiers) -> Vec<Action> {
    let ctx = egui::Context::default();
    let input = egui::RawInput {
        events: vec![
            egui::Event::ModifiersChanged(modifiers),
            key_event(key, modifiers),
        ],
        ..Default::default()
    };
    let mut result = Vec::new();
    let _ = ctx.run_ctx(input, |ctx| {
        result = shortcuts::read(ctx, shell, safety, shortcuts::Context::default());
    });
    result
}

#[test]
fn keyboard_opens_all_night_phases_and_toggles_night() {
    let shell = Shell::default();
    let safety = Safety::default();
    let keys = [
        Key::Num1,
        Key::Num2,
        Key::Num3,
        Key::Num4,
        Key::Num5,
        Key::Num6,
        Key::Num7,
        Key::Num8,
        Key::Num9,
        Key::Num0,
    ];
    assert_eq!(Area::rail().count(), keys.len());
    for (key, area) in keys.into_iter().zip(Area::rail()) {
        assert_eq!(
            actions(&shell, &safety, key, Modifiers::COMMAND),
            [Action::Open(area)]
        );
    }
    assert_eq!(
        actions(
            &shell,
            &safety,
            Key::N,
            Modifiers::COMMAND | Modifiers::SHIFT
        ),
        [Action::ToggleNight]
    );
}

#[test]
fn escape_confirms_single_frame_and_can_confirm_all_stops() {
    let mut shell = Shell::default();
    let mut safety = Safety {
        frames_left: Some(1),
        ..Default::default()
    };
    safety.active[Stop::Exposure.index()] = Some("Exposing".into());
    shell.observe(&safety);
    assert_eq!(
        actions(&shell, &safety, Key::Escape, Modifiers::NONE),
        [Action::Confirm(Confirm::One(Stop::Exposure))]
    );
    assert_eq!(
        actions(
            &shell,
            &safety,
            Key::Escape,
            Modifiers::COMMAND | Modifiers::SHIFT
        ),
        [Action::Confirm(Confirm::All)]
    );
}

#[test]
fn enter_keeps_a_running_exposure() {
    let mut styled = false;
    let mut harness = Harness::builder().build_ctx_state(
        move |ctx, answer| {
            if !styled {
                Theme::Dark.apply(ctx);
                styled = true;
                ctx.request_repaint();
                return;
            }
            if answer.is_none() {
                *answer = stop::confirm(
                    ctx,
                    Confirm::One(Stop::Exposure),
                    &Safety::default(),
                    Language::English,
                );
            }
        },
        None::<stop::Answer>,
    );
    harness.run();
    harness.key_press(Key::Enter);
    harness.run();
    assert_eq!(*harness.state(), Some(stop::Answer::Keep));
}

#[test]
fn short_rail_reveals_selected_phase_after_resize() {
    let mut harness = Harness::builder().with_size([64.0, 720.0]).build_ui(|ui| {
        let nav = Nav {
            area: Area::Calibration,
            ..Nav::default()
        };
        let _ = rail::show(ui, nav, [Status::Idle; 9], &[], Language::English, true);
    });
    harness.run_steps(3);
    harness.set_size(egui::vec2(64., 300.));
    harness.run_steps(5);
    let active = harness.get_by_label("Flats").rect();
    assert!(active.top() >= 0. && active.bottom() <= 300., "{active:?}");
    assert!(harness.query_by_label("Settings").is_some());
}

#[test]
fn collapsed_rail_exposes_all_destination_names() {
    let mut styled = false;
    let mut harness = Harness::builder()
        .with_size([64.0, 720.0])
        .build_ui(move |ui| {
            if !styled {
                Theme::Night.apply(ui.ctx());
                styled = true;
                ui.ctx().request_repaint();
                return;
            }
            let mut phases = [Status::Idle; 9];
            phases[Area::Sequence.phase().unwrap()] = Status::Running;
            let _ = rail::show(ui, Nav::default(), phases, &[], Language::English, true);
        });
    harness.run();
    for area in Area::rail().filter(|area| *area != Area::Sequence) {
        let _ = harness.get_by_label(area.label(Language::English));
    }
    // Only what runs says so.
    let running = status_word(Status::Running, Language::English);
    let _ = harness.get_by_label(&format!("Sequence, {running}"));
    let _ = harness.get_by_label("Settings");
}

#[test]
fn plugins_with_a_page_follow_the_phases_in_the_rail() {
    let long = "A plugin with a very long name that no rail has room for";
    let mut panels = crate::plugins::Panels::default();
    let panel = serde_json::json!({"id": "main", "title": "T", "placement": "toolsPage",
        "items": [{"type": "text", "text": "x"}]});
    let described = crate::plugins::Described::new("long", long, vec![panel]);
    panels.loaded(Ok(vec![described]));
    let plugins = panels.pages();
    let area = Area::Plugin(plugins[0].0);
    let opened = std::rc::Rc::new(std::cell::Cell::new(None));
    let seen = opened.clone();
    let mut harness = Harness::builder()
        .with_size([180.0, 550.0])
        .build_ui(move |ui| {
            let phases = [Status::Idle; 9];
            let nav = Nav::default();
            if let Some(action) = rail::show(ui, nav, phases, &plugins, Language::English, false) {
                seen.set(Some(action));
            }
        });
    harness.run_steps(3);
    harness
        .ctx
        .memory_mut(|memory| memory.request_focus(rail::row_id(Area::Calibration)));
    harness.run_steps(2);
    harness.key_press(Key::ArrowDown);
    harness.run_steps(5);
    assert!(
        harness
            .ctx
            .memory(|memory| memory.has_focus(rail::row_id(area)))
    );
    let row = harness.get_by_label(long).rect();
    let settings = harness.get_by_label("Settings").rect();
    assert!(
        row.right() <= 180. && row.bottom() <= settings.top(),
        "{row:?}"
    );
    harness.key_press(Key::Enter);
    harness.run_steps(2);
    assert_eq!(opened.get(), Some(Action::Open(area)));
    harness.key_press(Key::ArrowDown);
    harness.run_steps(2);
    assert!(
        harness
            .ctx
            .memory(|memory| memory.has_focus(rail::row_id(Area::Settings)))
    );
}

/// Two running instances, the first one shown here.
fn instances() -> Vec<ferrosky_proto::instances::LocalInstanceDto> {
    [("camera-with-a-long-name", true), ("slave1", false)]
        .map(|(name, here)| {
            serde_json::from_value(serde_json::json!({
                "name": name, "port": if here { 7420 } else { 7421 }, "state": "running", "current": here, "main": here,
                "managed": !here, "busy": false, "role": "standalone",
            }))
            .unwrap()
        })
        .into()
}

/// Draw the top bar with `chips` and `safety` and report the last action.
fn bar(
    ctx: &egui::Context,
    chips: &chips::Chips,
    safety: &Safety,
    language: Language,
) -> Option<Action> {
    let profile = "Garden with a rather long profile name";
    bar_of(ctx, chips, safety, language, profile, None)
}

/// The same with the profile of this name; `alone` names the only instance.
fn bar_of(
    ctx: &egui::Context,
    chips: &chips::Chips,
    safety: &Safety,
    language: Language,
    profile: &str,
    alone: Option<&str>,
) -> Option<Action> {
    let instances = alone.map_or_else(instances, |_| Vec::new());
    let place = alone.map_or_else(
        || "this computer".to_owned(),
        |name| format!("{name}, this computer"),
    );
    top_bar::show(
        &mut crate::test_window::root(ctx),
        &top_bar::TopBar {
            place: &place,
            instances: instances.iter().collect(),
            state: "Connected",
            status: Status::Done,
            retry: false,
            error: None,
            theme: Theme::Night,
            profile: Some(profile),
            language,
            chips,
            safety,
            confirming: false,
            other_version: Some("0.1.0"),
            update: Some("99.12.10".to_owned()),
            load: Some(load()),
        },
    )
}

#[test]
fn the_top_bar_leads_to_another_instance() {
    let mut styled = false;
    let mut harness = Harness::builder().with_size([810., 550.]).build_ctx_state(
        move |ctx, action: &mut Option<Action>| {
            if !styled {
                Theme::Dark.apply(ctx);
                styled = true;
                ctx.request_repaint();
                return;
            }
            let new = bar(
                ctx,
                &chips::Chips::default(),
                &Safety::default(),
                Language::German,
            );
            *action = new.or(*action);
        },
        None,
    );
    harness.run_steps(3);
    harness
        .get_by_label("Instanz camera-with-a-long-name")
        .click();
    harness.run_steps(3);
    harness.get_by_label("slave1").click();
    harness.run_steps(3);
    assert_eq!(*harness.state(), Some(Action::Instance(7421)));
}

#[test]
fn the_top_bar_names_an_instance_once() {
    for (alone, profile, place) in [
        (None, "Camera-with-a-long-name", "this computer"),
        (None, "Garden", "Garden, this computer"),
        (Some("roof"), "roof", "roof, this computer"),
        (Some("roof"), "Garden", "Garden, roof, this computer"),
    ] {
        let mut styled = false;
        let mut harness = Harness::builder().with_size([1277., 740.]).build_ctx_state(
            move |ctx, (): &mut ()| {
                if !styled {
                    Theme::Dark.apply(ctx);
                    styled = true;
                    ctx.request_repaint();
                    return;
                }
                let _ = bar_of(
                    ctx,
                    &chips::Chips::default(),
                    &Safety::default(),
                    Language::English,
                    profile,
                    alone,
                );
            },
            (),
        );
        harness.run_steps(3);
        let _ = harness.get_by_label(place);
        let switch = harness.query_by_label("Instance camera-with-a-long-name");
        assert_eq!(switch.is_some(), alone.is_none());
    }
}

#[test]
fn stop_is_always_active_large_enough_and_above_dialogs() {
    let everything = Safety {
        active: Stop::ALL.map(|_| Some("running".into())),
        frames_left: None,
    };
    for size in [[810., 550.], [800., 480.], [1900., 1000.]] {
        for language in [Language::English, Language::German] {
            check_stop(size, language, Safety::default());
            check_stop(size, language, everything.clone());
        }
    }
}

fn check_stop(size: [f32; 2], language: Language, safety: Safety) {
    let mut styled = false;
    let mut harness = Harness::builder().with_size(size).build_ctx_state(
        move |ctx, last_action| {
            if !styled {
                theme::configure(ctx, Density::Field, true);
                Theme::Night.apply(ctx);
                styled = true;
                ctx.request_repaint();
                return;
            }
            let chips = chips::Chips {
                sequence: safety.any(),
                rms: safety.any().then_some(0.62),
                prompts: 1,
                ..Default::default()
            };
            if let Some(action) = bar(ctx, &chips, &safety, language) {
                *last_action = Some(action);
            }
            crate::theme::components::Dialog::new(
                "test-prompt",
                crate::theme::components::DialogSize::Small,
                "Waiting for an answer",
            )
            .show(ctx, |ui, _| ui.label("Check the equipment"));
        },
        None,
    );
    harness.run();
    let rect = harness.get_by_label(stop::stop_all_label(language)).rect();
    assert!(rect.width() >= 48.0 && rect.height() >= 48.0, "{rect:?}");
    assert!(
        rect.top() >= 0.0 && rect.right() <= size[0] && rect.left() > size[0] / 2.0,
        "{rect:?}"
    );
    harness.get_by_label(stop::stop_all_label(language)).click();
    harness.run();
    assert_eq!(*harness.state(), Some(Action::StopAll));
}

#[test]
fn the_bar_names_the_version_and_a_newer_one_opens_the_updates() {
    for size in [[810., 550.], [1900., 1000.]] {
        let mut styled = false;
        let mut harness = Harness::builder().with_size(size).build_ctx_state(
            move |ctx, last_action| {
                if !std::mem::replace(&mut styled, true) {
                    Theme::Night.apply(ctx);
                    ctx.request_repaint();
                    return;
                }
                let (chips, safety) = (chips::Chips::default(), Safety::default());
                if let Some(action) = bar(ctx, &chips, &safety, Language::German) {
                    *last_action = Some(action);
                }
            },
            None,
        );
        harness.run();
        let _ = harness.get_by_label(env!("CARGO_PKG_VERSION"));
        harness
            .get_by_label("Ferrosky 99.12.10 ist verfügbar.")
            .click();
        harness.run();
        assert_eq!(
            *harness.state(),
            Some(Action::Settings(crate::app::SettingsTab::Updates))
        );
    }
}

#[test]
fn single_stops_appear_only_while_their_action_runs() {
    let mut safety = Safety::default();
    for running in [false, true] {
        safety.active[Stop::Exposure.index()] = running.then(|| "exposing".to_owned());
        let safety = safety.clone();
        let mut styled = false;
        let mut harness = Harness::builder().with_size([1280., 720.]).build_ctx_state(
            move |ctx, last_action| {
                if !std::mem::replace(&mut styled, true) {
                    Theme::Dark.apply(ctx);
                    ctx.request_repaint();
                    return;
                }
                let chips = chips::Chips::default();
                if let Some(action) = bar(ctx, &chips, &safety, Language::German) {
                    *last_action = Some(action);
                }
            },
            None,
        );
        harness.run();
        let name = "Belichtung abbrechen, exposing";
        assert_eq!(harness.query_by_label(name).is_some(), running);
        if running {
            harness.get_by_label(name).click();
            harness.run();
            assert_eq!(*harness.state(), Some(Action::Stop(Stop::Exposure)));
        }
    }
}

#[test]
fn chips_name_what_runs_and_open_its_source() {
    use ferrosky_proto::{DeviceKindDto, GuiderAlertSeverity};
    let alert = |severity| chips::Chips {
        alert: Some((severity, "Lost guide star".into())),
        ..Default::default()
    };
    let cases = [
        (
            alert(GuiderAlertSeverity::Warning),
            "Guiding alert: Lost guide star",
            Action::Guiding(super::GuidingTab::Incidents),
        ),
        (
            alert(GuiderAlertSeverity::Info),
            "Guiding info: Lost guide star",
            Action::Guiding(super::GuidingTab::Incidents),
        ),
        (
            alert(GuiderAlertSeverity::Critical),
            "Critical guiding alert: Lost guide star",
            Action::Guiding(super::GuidingTab::Incidents),
        ),
        (
            chips::Chips {
                fault: Some((DeviceKindDto::Mount, "Mount".into())),
                ..Default::default()
            },
            "Mount has a fault",
            Action::OpenDevice(DeviceKindDto::Mount),
        ),
        (
            chips::Chips {
                room: Some((crate::host_load::Room::Critical, 3_200_000_000)),
                ..Default::default()
            },
            "Only 3.2 GB left for images",
            Action::Settings(crate::app::SettingsTab::Images),
        ),
        (
            chips::Chips {
                job: Some("Autofocus".into()),
                ..Default::default()
            },
            "Autofocus",
            Action::ToggleJobs,
        ),
    ];
    for (chips, name, expected) in cases {
        let mut styled = false;
        let mut harness = Harness::builder().with_size([1280., 720.]).build_ctx_state(
            move |ctx, last_action| {
                if !std::mem::replace(&mut styled, true) {
                    Theme::Dark.apply(ctx);
                    ctx.request_repaint();
                    return;
                }
                if let Some(action) = bar(ctx, &chips, &Safety::default(), Language::English) {
                    *last_action = Some(action);
                }
            },
            None,
        );
        harness.run();
        harness.get_by_label(name).click();
        harness.run();
        assert_eq!(*harness.state(), Some(expected), "{name}");
    }
}
