// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use super::*;
use crate::test_window::RunCtx;
use ferrosky_proto::{DeviceKindDto, DeviceSummaryDto, JobProgress, Problem, Timestamp};
use serde_json::json;

fn job(state: JobState, detail: Option<serde_json::Value>) -> Job {
    Job {
        id: Uuid::now_v7(),
        kind: "flats.run".into(),
        state,
        progress: JobProgress {
            fraction: None,
            message: None,
            detail,
        },
        resources: Vec::new(),
        created_at: Timestamp::now(),
        started_at: None,
        finished_at: None,
        result: None,
        error: None,
    }
}

fn entry(state: FlatItemState) -> serde_json::Value {
    json!({
        "mode": "autoExposure", "filter": "L", "state": state, "count": 10, "framesDone": 4,
        "darkState": "pending", "darkCount": 10, "darkFramesDone": 0, "exposureS": 0.84,
        "brightness": 120, "adu": 32100.0, "targetAdu": 32767.5, "level": 0.49, "attempts": 7,
        "imageIds": [], "error": null
    })
}

fn status(phase: &str, prompt: Option<Uuid>, states: &[FlatItemState]) -> serde_json::Value {
    json!({
        "phase": phase, "entryIndex": 0, "promptId": prompt,
        "entries": states.iter().map(|s| entry(*s)).collect::<Vec<_>>(), "warnings": []
    })
}

#[test]
fn profile_flat_defaults_fill_new_lines() {
    let settings = json!({"filters": [
        {"id": Uuid::nil(), "name": "Ha", "slot": 2, "flat": {"mode": "autoBrightness", "count": 30, "exposureS": 2.0, "darkCount": 5}},
        {"id": Uuid::nil(), "name": "L", "slot": 0},
        {"id": Uuid::nil(), "name": "OIII", "slot": 1, "flat": {"mode": "nonsense"}},
        {"id": Uuid::nil(), "name": "  ", "slot": 3}
    ]});
    let filters = profile_filters(&settings);
    let names: Vec<_> = filters.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["L", "OIII", "Ha"]);
    assert!(filters[0].defaults.is_none());
    assert!(
        filters[1].defaults.is_none(),
        "an invalid flat object is ignored"
    );
    let line = new_entry(Some(&filters[2]));
    assert_eq!(line.filter.as_deref(), Some("Ha"));
    assert_eq!(line.mode, FlatMode::AutoBrightness);
    assert_eq!((line.count, line.dark_count), (30, 5));
    assert_eq!(line.exposure_s, Some(2.0));
    let plain = new_entry(Some(&filters[0]));
    assert_eq!(
        plain,
        FlatEntryRequest {
            filter: Some("L".into()),
            ..FlatEntryRequest::new(FlatMode::AutoExposure)
        }
    );

    // Wheel filters win; the profile adds defaults by name.
    let wheel = vec![ferrosky_proto::FilterDto {
        id: "1".into(),
        name: "ha".into(),
        slot: 0,
        focus_offset_steps: 0,
        current: true,
    }];
    let merged = merge_filters(Some(wheel), filters.clone());
    assert_eq!(merged.len(), 1);
    assert_eq!(merged[0].defaults.as_ref().and_then(|d| d.count), Some(30));
    assert_eq!(merge_filters(None, filters.clone()), filters);
    assert_eq!(merge_filters(Some(Vec::new()), filters.clone()), filters);
}

#[test]
fn validation_names_the_line() {
    let english = Language::English;
    assert_eq!(validate(&[], english).len(), 1);
    let mut bad = FlatEntryRequest::new(FlatMode::AutoExposure);
    bad.count = 0;
    bad.min_exposure_s = Some(5.0);
    bad.max_exposure_s = Some(1.0);
    let good = FlatEntryRequest::new(FlatMode::Sky);
    let issues = validate(&[good.clone(), bad], english);
    assert_eq!(issues.len(), 2);
    assert!(issues.iter().all(|issue| issue.row == Some(1)));
    assert_eq!(validate(&[good], english), []);
    assert_eq!(
        validate(&vec![FlatEntryRequest::new(FlatMode::Sky); 65], english).len(),
        1
    );
}

#[test]
fn refused_starts_map_pointers_to_lines() {
    let mut problem = Problem::new(ProblemCode::ValidationFailed, "invalid");
    problem.extensions.insert(
        "errors".into(),
        json!([
            {"pointer": "/entries/2/maxExposureS", "message": "must be at least minExposureS"},
            {"pointer": "/coverPromptTimeoutS", "message": "out of range"}
        ]),
    );
    let issues = start_issues(&ClientError::Problem(problem));
    assert_eq!(issues[0].row, Some(2));
    assert_eq!(
        issues[0].text,
        "maxExposureS: must be at least minExposureS"
    );
    assert_eq!(issues[1].row, None);
    let busy = start_issues(&ClientError::Problem(Problem::new(
        ProblemCode::ResourceBusy,
        "camera is busy",
    )));
    assert_eq!(busy.len(), 1);
    assert!(busy[0].text.contains("camera is busy"), "{}", busy[0].text);
}

#[test]
fn status_and_outcome_come_from_progress_result_or_error() {
    use FlatItemState::{Failed, Pending, Running, Skipped, Succeeded};
    let live = job(
        JobState::Running,
        Some(status("acquiring", None, &[Running])),
    );
    assert_eq!(run_status(&live).unwrap().phase, FlatRunPhase::Acquiring);
    assert_eq!(outcome(&live, run_status(&live).as_ref()), Outcome::Running);

    let mut done = job(JobState::Succeeded, None);
    let mut result = status("finished", None, &[Succeeded, Skipped]);
    result["imageIds"] = json!([]);
    done.result = Some(result);
    assert_eq!(outcome(&done, run_status(&done).as_ref()), Outcome::Partial);

    let mut failed = job(JobState::Failed, None);
    let mut problem = Problem::new(ProblemCode::Internal, "line 2 failed");
    problem
        .extensions
        .insert("run".into(), status("finished", None, &[Succeeded, Failed]));
    failed.error = Some(problem);
    let parsed = run_status(&failed).unwrap();
    assert_eq!(parsed.entries.len(), 2);
    assert_eq!(outcome(&failed, Some(&parsed)), Outcome::Partial);
    let all_failed = job(
        JobState::Failed,
        Some(status("finished", None, &[Failed, Pending])),
    );
    assert_eq!(
        outcome(&all_failed, run_status(&all_failed).as_ref()),
        Outcome::Failed
    );
    assert_eq!(
        outcome(&job(JobState::Cancelled, None), None),
        Outcome::Cancelled
    );
}

#[test]
fn panel_resumes_its_run_after_a_reconnect() {
    let mut panel = Panel::default();
    let requests = panel.due_requests();
    assert!(matches!(requests.as_slice(), [Request::Load(None)]));
    assert!(panel.due_requests().is_empty(), "one load at a time");
    let running = job(
        JobState::Running,
        Some(status("calibrating", None, &[FlatItemState::Running])),
    );
    let id = running.id;
    panel.apply(Update::Loaded(Ok(Loaded {
        filters: Vec::new(),
        run: Some(running),
        trained: Ok(Vec::new()),
    })));
    assert!(matches!(panel.due_requests().as_slice(), [Request::Refresh(found)] if *found == id));
    for n in 0..15 {
        panel.apply(Update::Frame(FlatFrameEvent {
            job_id: id,
            entry_index: 0,
            dark: false,
            exposure_s: 1.0,
            brightness: None,
            adu: f64::from(n),
            target_adu: Some(30_000.0),
            level: 0.5,
            accepted: true,
            image_id: None,
        }));
    }
    let frames = &panel.run.as_ref().unwrap().frames;
    assert_eq!(frames.len(), FRAME_LOG);
    assert!((frames[0].adu - 14.0).abs() < f64::EPSILON, "newest first");

    panel.rows.push(FlatEntryRequest::new(FlatMode::Sky));
    panel.reconnected();
    assert_eq!(panel.rows.len(), 1, "the run list survives a reconnect");
    assert!(panel.run.is_none());
    assert!(
        matches!(panel.due_requests().as_slice(), [Request::Load(Some(found))] if *found == id)
    );

    // A refresh answer for another run is ignored; a 404 ends the view.
    let mut panel = Panel {
        run: Some(Run::new(job(JobState::Running, None))),
        ..Panel::default()
    };
    let id = panel.run.as_ref().unwrap().job.id;
    panel.apply(Update::Refreshed(
        id,
        Err(ClientError::Problem(Problem::new(
            ProblemCode::NotFound,
            "gone",
        ))),
    ));
    let run = panel.run.as_ref().unwrap();
    assert_eq!(run.outcome(), Outcome::Cancelled);
    assert!(run.stale.is_some());
}

#[test]
fn flat_prerequisites_follow_the_selected_mode_and_filter() {
    let ctx = egui::Context::default();
    let mut devices = devices();
    let _ = ctx.run_ctx(egui::RawInput::default(), |ctx| {
        egui::CentralPanel::default().show(&mut crate::test_window::root(ctx), |ui| {
            let mut row = new_entry(None);
            let mut ready = |devices: &DevicesSummaryDto, row: &FlatEntryRequest| {
                equipment_hints(ui, Language::German, devices, std::slice::from_ref(row))
            };
            assert!(!ready(&devices, &row));
            devices.flat_device.connected = true;
            assert!(ready(&devices, &row));
            devices.flat_device.connected = false;
            row.mode = FlatMode::Sky;
            assert!(ready(&devices, &row));
            row.filter = Some("L".to_owned());
            assert!(!ready(&devices, &row));
            devices.filter_wheel.connected = true;
            assert!(ready(&devices, &row));
            devices.camera.connected = false;
            assert!(!ready(&devices, &row));
        });
    });
}

fn devices() -> DevicesSummaryDto {
    let summary = |kind, connected| DeviceSummaryDto {
        display_name: None,
        renamed: false,
        kind,
        connected,
        device_id: None,
        name: None,
        state: None,
        faulted: false,
    };
    DevicesSummaryDto {
        camera: summary(DeviceKindDto::Camera, true),
        guide_camera: summary(DeviceKindDto::GuideCamera, false),
        mount: summary(DeviceKindDto::Mount, false),
        focuser: summary(DeviceKindDto::Focuser, false),
        filter_wheel: summary(DeviceKindDto::FilterWheel, false),
        rotator: summary(DeviceKindDto::Rotator, false),
        dome: summary(DeviceKindDto::Dome, false),
        flat_device: summary(DeviceKindDto::FlatDevice, false),
        guider: summary(DeviceKindDto::Guider, false),
        safety_monitor: summary(DeviceKindDto::SafetyMonitor, false),
        switch: summary(DeviceKindDto::Switch, false),
        weather: summary(DeviceKindDto::Weather, false),
    }
}

/// Every state draws in every theme and both modes without panicking, and the prompt shows
/// its three answers.
#[test]
fn every_state_draws() {
    let prompt_id = Uuid::now_v7();
    let prompt = PromptDto {
        id: prompt_id,
        kind: "flatCover".into(),
        title: "Cover the telescope".into(),
        message: "Put the flat panel on the telescope.".into(),
        options: vec!["Done".into(), "Skip".into(), "Abort run".into()],
        default_option: Some(0),
        expires_at: None,
        state: PromptState::Open,
        answer: None,
        plugin: None,
        filter: None,
        rotation: None,
    };
    let mut states: Vec<Panel> = Vec::new();
    let mut idle = Panel::default();
    idle.rows
        .push(FlatEntryRequest::new(FlatMode::AutoExposure));
    idle.issues = vec![Issue {
        row: Some(0),
        text: "bad".into(),
    }];
    states.push(idle);
    states.push(Panel::default());
    let mut waiting = Panel::default();
    let mut run = Run::new(job(
        JobState::Running,
        Some(status(
            "awaitingCover",
            Some(prompt_id),
            &[FlatItemState::Running],
        )),
    ));
    run.prompt = Some(prompt);
    waiting.run = Some(run);
    states.push(waiting);
    states.push(Panel {
        run: Some(Run::new(job(
            JobState::Failed,
            Some(status(
                "finished",
                None,
                &[FlatItemState::Succeeded, FlatItemState::Failed],
            )),
        ))),
        trained: Some(vec![TrainedExposureDto {
            id: "abc".into(),
            profile_id: None,
            camera_id: Some("sim:camera".into()),
            filter: Some("l".into()),
            binning: Some(1),
            gain: None,
            offset: None,
            readout_mode: None,
            exposure_s: 0.5,
            brightness: Some(100),
            updated_at: None,
        }]),
        ..Panel::default()
    });
    let ctx = egui::Context::default();
    let devices = devices();
    for mut panel in states {
        for theme in [Theme::Day, Theme::Dark, Theme::Night] {
            theme.apply(&ctx);
            for (advanced, connected, language) in [
                (false, true, Language::English),
                (true, false, Language::German),
            ] {
                let mut texts = String::new();
                let output = ctx.run_ctx(egui::RawInput::default(), |ctx| {
                    egui::CentralPanel::default().show(&mut crate::test_window::root(ctx), |ui| {
                        let _ =
                            panel.show(ui, theme, language, advanced, connected, Some(&devices));
                    });
                });
                for shape in &output.shapes {
                    if let egui::Shape::Text(text) = &shape.shape {
                        texts.push_str(text.galley.text());
                        texts.push('\n');
                    }
                }
                if panel.run.as_ref().is_some_and(|run| run.prompt.is_some())
                    && language == Language::English
                {
                    for answer in ["Done", "Skip", "Abort run", "Cover the telescope"] {
                        assert!(texts.contains(answer), "{answer} missing in\n{texts}");
                    }
                }
            }
        }
    }
}

#[test]
fn cover_choices_keep_server_order_and_keyboard_focus() {
    use egui_kittest::{Harness, kittest::Queryable};
    let mut prompt = PromptDto {
        id: Uuid::now_v7(),
        kind: "flatCover".into(),
        title: "Cover the telescope".into(),
        message: "Cover the telescope light-tight for dark flats, then choose Done.".into(),
        options: vec!["Done".into(), "Skip".into(), "Abort run".into()],
        default_option: Some(1),
        expires_at: None,
        state: PromptState::Open,
        answer: None,
        plugin: None,
        filter: None,
        rotation: None,
    };
    for theme in [Theme::Day, Theme::Dark, Theme::Night] {
        for (index, label) in [(0, "Fertig"), (1, "Überspringen"), (2, "Lauf abbrechen")] {
            let mut first = true;
            let mut focus = true;
            let mut h = Harness::new_ui_state(
                |ui, answer| {
                    if std::mem::take(&mut first) {
                        theme.apply(ui.ctx());
                        ui.ctx().request_repaint();
                        return;
                    }
                    if let Some(selected) = prompt_card(
                        ui,
                        Language::German,
                        &prompt,
                        true,
                        std::mem::take(&mut focus),
                    ) {
                        *answer = Some(selected);
                    }
                },
                None,
            );
            h.run_steps(5);
            assert!(h.query_by_label("Teleskop abdecken").is_some());
            if index == 0 {
                h.key_press(egui::Key::Enter);
            } else {
                h.get_by_label(label).click();
            }
            h.run_steps(4);
            assert_eq!(*h.state(), Some(index));
        }
    }
    prompt.message.push_str(" Extra instructions.");
    assert_eq!(
        progress::cover_text(&prompt, Language::German).1,
        prompt.message
    );
}

#[test]
fn narrow_flat_results_keep_dark_counts_errors_and_adu_visible() {
    use egui_kittest::{Harness, kittest::Queryable};
    let mut value = status("finished", None, &[FlatItemState::Failed]);
    value["entries"][0]["error"] = json!("configured safety monitor is disconnected");
    value["entries"][0]["errorReason"] = json!("flat-safety-disconnected");
    value["entries"][0]["filter"] = json!("HydrogenAlpha".repeat(12));
    let run: FlatRunStatus = serde_json::from_value(value).unwrap();
    for theme in [Theme::Day, Theme::Dark, Theme::Night] {
        let mut first = true;
        let mut h = Harness::builder()
            .with_size(egui::vec2(460., 550.))
            .build_ui(|ui| {
                if std::mem::take(&mut first) {
                    theme.apply(ui.ctx());
                    ui.ctx().request_repaint();
                    return;
                }
                entries_table(ui, Language::German, &run);
                assert!(ui.min_rect().right() <= 460.);
            });
        h.run_steps(5);
        for label in [
            "Dark-Flats",
            "0/10 wartet",
            "32100",
            "Sicherheitsmonitor",
            "HydrogenAlpha",
        ] {
            let rect = h.get_by_label_contains(label).rect();
            assert!(
                rect.right() <= 460. && rect.bottom() <= 550.,
                "{label} {rect:?}"
            );
        }
    }
}

#[test]
fn compact_trained_exposure_keeps_camera_and_delete_action_in_view() {
    use egui_kittest::{Harness, kittest::Queryable};
    for theme in [Theme::Day, Theme::Dark, Theme::Night] {
        let item = TrainedExposureDto {
            id: "abc".into(),
            profile_id: None,
            camera_id: Some("sim:camera".repeat(10)),
            filter: Some("HydrogenAlpha".repeat(5)),
            binning: Some(1),
            gain: None,
            offset: None,
            readout_mode: None,
            exposure_s: 0.5,
            brightness: Some(100),
            updated_at: None,
        };
        let panel = Panel {
            trained: Some(vec![item]),
            ..Panel::default()
        };
        let mut first = true;
        let mut h = Harness::builder()
            .with_size(egui::vec2(460., 620.))
            .build_ui_state(
                |ui, (panel, requests)| {
                    if std::mem::take(&mut first) {
                        theme.apply(ui.ctx());
                        ui.ctx().request_repaint();
                        return;
                    }
                    panel.trained_view(ui, theme, Language::German, true, true, requests);
                },
                (panel, Vec::new()),
            );
        h.run_steps(4);
        h.get_by_label("Trainierte Belichtungen (1)").click();
        h.run_steps(15);
        for label in ["Kamera", "HydrogenAlpha", "Helligkeit  100", "Alle löschen"] {
            let rect = h.get_by_label_contains(label).rect();
            assert!(
                rect.right() <= 460. && rect.bottom() <= 620.,
                "{label} {rect:?}"
            );
        }
        let delete = h.get_by_label("Löschen");
        assert!(delete.rect().right() <= 460.);
        delete.click();
        h.run_steps(3);
        assert!(matches!(h.state().1.as_slice(),[Request::DeleteTrained(id)] if id=="abc"));
    }
}
