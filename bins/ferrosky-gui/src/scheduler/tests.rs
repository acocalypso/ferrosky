// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use super::*;
use crate::test_window::{BuildCtx, RunCtx};
use crate::{i18n::SCHEDULER_WAIT_PREFIX, theme::Theme};
use egui_kittest::{
    Harness,
    wgpu::{WgpuTestRenderer, create_render_state, default_wgpu_setup},
};
use ferrosky_scheduler::{
    planner::{Rejection, WaitReason},
    store::StoredProject,
    wire::SchedulerStatus,
};

fn fixture() -> Panel {
    let now = ferrosky_proto::Timestamp::now().0;
    let projects = [
        ("M 31", 10.685, 41.269),
        ("M 33", 23.462, 30.660),
        ("M 81", 148.888, 69.065),
    ]
    .map(|(name, ra, dec)| {
        let mut project = editor::Draft::new().unwrap().project;
        project.name = format!("{name} · L");
        project.targets[0].coordinates.ra_deg = ra;
        project.targets[0].coordinates.dec_deg = dec;
        project.targets[0].name = name.to_owned();
        project.targets[0].goals[0].filter = Some("L".to_owned());
        StoredProject {
            project,
            revision: "abc".into(),
            updated_at: now,
        }
    })
    .to_vec();
    let progress = projects
        .iter()
        .map(|stored| {
            use ferrosky_scheduler::ledger::{GoalProgress, TargetProgress};
            let target = &stored.project.targets[0];
            let goal = &target.goals[0];
            (
                stored.project.id,
                vec![TargetProgress {
                    target_id: target.id,
                    percent: 40.,
                    goals: vec![GoalProgress {
                        goal_id: goal.id,
                        wanted: 10,
                        acquired: 4,
                        accepted: 3,
                        rejected: 1,
                        pending: 0,
                        complete: false,
                    }],
                }],
            )
        })
        .collect();
    let status = SchedulerStatus {
        running: false,
        visit: None,
        last: None,
        pin_next: None,
        skipped: Vec::new(),
        last_decision_at: None,
    };
    let mut panel = Panel::default();
    panel.apply(Ok(Reply::Snapshot(Box::new(Snapshot {
        moon: Some((13.5, 35.)),
        filters: vec!["L".to_owned()],
        projects,
        status,
        progress,
    }))));
    panel
}

#[test]
fn reasons_in_both_languages() {
    let at = ferrosky_proto::Timestamp::now().0;
    for l in [Language::German, Language::English] {
        for reason in [
            Rejection::Disabled,
            Rejection::Skipped,
            Rejection::Complete,
            Rejection::NoFilter,
            Rejection::DateRange,
            Rejection::NotVisible,
            Rejection::MaxAltitude,
            Rejection::MeridianWindow,
            Rejection::FlipPause,
            Rejection::HourAngle,
            Rejection::Twilight,
            Rejection::Moon,
            Rejection::MoonMustBeDown,
            Rejection::VisibleLater { at },
            Rejection::Unsafe,
            Rejection::Outscored,
        ] {
            let text = timeline::rejection(l, reason);
            assert_ne!(text, "—", "{reason:?}");
            if matches!(reason, Rejection::VisibleLater { .. }) {
                assert!(text.contains(&crate::platform::local_time(at, "%H:%M")));
            }
        }
        for reason in [
            WaitReason::NothingVisible,
            WaitReason::Twilight,
            WaitReason::Unsafe,
        ] {
            assert!(
                l.t_dynamic(SCHEDULER_WAIT_PREFIX, reason.reason_id())
                    .is_some()
            );
        }
    }
}

#[test]
fn failed_save_keeps_the_draft() {
    let mut panel = fixture();
    panel.edit = Some(editor::Draft::new().unwrap());
    panel.apply(Err("stale".into()));
    assert!(panel.edit.is_some());
    assert!(!panel.pending);
    assert!(panel.error.is_some());
}

#[test]
fn loading_errors_and_long_names_fit() {
    for theme in [Theme::Day, Theme::Dark, Theme::Night] {
        for language in [Language::German, Language::English] {
            let ctx = egui::Context::default();
            theme.apply(&ctx);
            let mut panel = Panel::default();
            for state in 0..8 {
                match state {
                    1 => panel.apply(Err("Offline".into())),
                    6 => {
                        panel = fixture();
                        preview_fixture(&mut panel);
                    }
                    7 => {
                        panel = fixture();
                        let data = panel.snapshot.as_mut().unwrap();
                        let targets = &mut data.projects[0].project.targets;
                        targets.resize(50, targets[0].clone());
                        for (i, target) in targets.iter_mut().enumerate() {
                            target.id = ferrosky_proto::Uuid::from_u128(i as u128 + 1);
                        }
                    }
                    2 => {
                        panel = fixture();
                        panel.snapshot.as_mut().unwrap().projects.clear();
                    }
                    3 => {
                        panel = fixture();
                        panel.snapshot.as_mut().unwrap().projects[0].project.name = "M".repeat(200);
                    }
                    4 => panel.edit = Some(editor::Draft::new().unwrap()),
                    5 => {
                        panel.edit = None;
                        panel.replace = Some("abc".into());
                    }
                    _ => {}
                }
                let input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(560., 310.),
                    )),
                    ..Default::default()
                };
                let _ = ctx.run_ctx(input, |ctx| {
                    egui::CentralPanel::default().show(&mut crate::test_window::root(ctx), |ui| {
                        let width = ui.available_width();
                        let _ = panel.show(ui, language, Some("abc".into()));
                        assert!(
                            ui.min_rect().width() <= width + 1.,
                            "{state} {:?}",
                            ui.min_rect()
                        );
                    });
                });
            }
        }
    }
}

#[test]
#[ignore = "opt-in GPU screenshots of the night plan"]
fn render_night_plan() {
    let output =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/agents/s1-shots");
    std::fs::create_dir_all(&output).unwrap();
    let gpu = create_render_state(
        default_wgpu_setup(),
        eframe::egui_wgpu::RendererOptions::PREDICTABLE,
    );
    let mut init = true;
    let mut harness = Harness::builder()
        .with_render_cursor(false)
        .renderer(WgpuTestRenderer::from_render_state(gpu))
        .build_ctx_state(
            move |ctx, (panel, l): &mut (Panel, Language)| {
                if std::mem::take(&mut init) {
                    Theme::Dark.apply(ctx);
                    ctx.request_repaint();
                    return;
                }
                egui::CentralPanel::default().show(&mut crate::test_window::root(ctx), |ui| {
                    let _ = panel.show(ui, *l, Some("abc".into()));
                });
            },
            (fixture(), Language::English),
        );
    for (theme, language, width, height, name) in [
        (Theme::Dark, Language::English, 1020., 480., "projects"),
        (Theme::Dark, Language::German, 1020., 640., "editor"),
        (Theme::Dark, Language::German, 1020., 640., "visibility"),
        (Theme::Day, Language::German, 560., 310., "compact"),
        (Theme::Night, Language::German, 560., 310., "red"),
        (Theme::Dark, Language::English, 1020., 640., "preview"),
        (Theme::Day, Language::German, 1900., 1000., "wide"),
        (Theme::Night, Language::German, 780., 900., "red-preview"),
        (Theme::Dark, Language::German, 780., 900., "delete"),
    ] {
        theme.apply(&harness.ctx);
        let panel = &mut harness.state_mut().0;
        panel.edit = if name == "editor" {
            let mut draft = editor::Draft::new().unwrap();
            draft.project = panel.snapshot.as_ref().unwrap().projects[0].project.clone();
            draft.project.targets[0].goals[0].moon.enabled = true;
            Some(draft)
        } else {
            None
        };
        panel.chart = if name == "visibility" {
            Some(Box::new(test_chart(panel)))
        } else {
            None
        };
        if name == "preview" {
            preview_fixture(panel);
        }
        if name == "wide" {
            // A night full of work, with one target that never rises.
            let projects = &mut panel.snapshot.as_mut().unwrap().projects;
            for (stored, wanted) in projects.iter_mut().zip([150, 90, 200]) {
                stored.project.targets[0].goals[0].wanted = wanted;
            }
            let mut south = projects[0].project.targets[0].clone();
            south.id = Uuid::from_u128(7);
            south.name = "NGC 104".to_owned();
            south.coordinates.dec_deg = -72.;
            projects[0].project.targets.push(south);
            preview_fixture(panel);
        }
        panel.delete = (name == "delete").then(|| first(panel));
        harness.state_mut().1 = language;
        harness.set_size(egui::vec2(width, height));
        harness.run_steps(3);
        let frame = harness.render().unwrap();
        frame.save(output.join(format!("{name}.png"))).unwrap();
        if theme == Theme::Night {
            assert!(frame.pixels().all(|px| px[1] == 0 && px[2] == 0));
        }
    }
}

fn test_site() -> ferrosky_scheduler::sky::SiteModel {
    let site = serde_json::from_value(
        serde_json::json!({"latitudeDeg":48.137,"longitudeDeg":11.575,"elevationM":520.0}),
    )
    .unwrap();
    ferrosky_app::scheduler::site_model(&site, None)
}

fn preview_fixture(panel: &mut Panel) {
    prepare_preview(panel, false);
}

fn prepare_preview(panel: &mut Panel, start_at_visit: bool) {
    use ferrosky_scheduler::{
        preview::{PreviewInput, PreviewOptions, preview},
        sky::NightContext,
    };
    let site = test_site();
    let at = ferrosky_proto::Timestamp("2027-01-15T20:00:00Z".parse().unwrap());
    let night = NightContext::compute(&site, at.0).unwrap();
    let data = panel.snapshot.as_ref().unwrap();
    let projects: Vec<_> = data.projects.iter().map(|p| p.project.clone()).collect();
    let input = PreviewInput {
        site: &site,
        night: &night,
        projects: &projects,
        ledgers: &std::collections::HashMap::new(),
        filters: &data.filters,
        settings: &ferrosky_scheduler::planner::PlannerSettings::default(),
        previous: None,
        pin_next: None,
        skipped: &[],
    };
    let options = PreviewOptions {
        start: night.night.start,
        ..PreviewOptions::default()
    };
    let mut plan = preview(&input, &options).unwrap();
    if start_at_visit {
        let start = plan
            .blocks
            .iter()
            .find_map(|block| match block {
                ferrosky_scheduler::preview::PreviewBlock::Visit { start, .. } => Some(*start),
                ferrosky_scheduler::preview::PreviewBlock::Wait { .. } => None,
            })
            .unwrap();
        plan = preview(&input, &PreviewOptions { start, ..options }).unwrap();
    }
    panel.sky = timeline::SkyStrip::compute(&site, &plan, &data.projects);
    panel.preview = Some(plan);
}

fn test_chart(panel: &Panel) -> visibility::Chart {
    let site = test_site();
    let p = &panel.snapshot.as_ref().unwrap().projects[0].project;
    visibility::Chart::compute(
        &site,
        p,
        p.targets[0].id,
        ferrosky_proto::Timestamp("2027-01-15T19:00:00Z".parse().unwrap()),
    )
    .unwrap()
}

#[test]
fn visibility_uses_the_selected_target() {
    let panel = fixture();
    assert_eq!(
        test_chart(&panel).id,
        panel.snapshot.as_ref().unwrap().projects[0].project.targets[0].id
    );
}

#[tokio::test]
#[ignore = "opt-in daemon and editor boundary"]
async fn night_plan_against_simulator() {
    use ferrosky_client::{Client, ClientConfig};
    use ferrosky_testkit::daemon::{self, SpawnOptions};
    let root = tempfile::tempdir().unwrap();
    let server = daemon::spawn(
        daemon::binary().await.unwrap(),
        root.path(),
        "s1-sched-gui",
        SpawnOptions {
            port: Some(0),
            ..SpawnOptions::default()
        },
    )
    .await
    .unwrap();
    let client = Client::with_http_builder(
        ClientConfig::new(server.base_url().clone()).with_token(&server.admin_token),
        reqwest::Client::builder().no_proxy(),
    )
    .unwrap();
    let mut panel = Panel::default();
    let mut projects = fixture().snapshot.unwrap().projects;
    for stored in projects.drain(..) {
        let mut p = stored.project;
        p.targets[0].goals[0].filter = None;
        Request::Save(Box::new(p), None)
            .execute(&client)
            .await
            .unwrap();
    }
    panel.apply(Ok(Request::Refresh.execute(&client).await.unwrap()));
    let data = panel.snapshot.as_ref().unwrap();
    assert_eq!(data.projects.len(), 3);
    let first = data.projects[0].project.clone();
    let id = first.targets[0].id;
    let tag = format!("\"{}\"", data.projects[0].revision);
    projects::order(&data.projects, 0, 2)
        .execute(&client)
        .await
        .unwrap();
    assert_eq!(
        client.scheduler().projects().await.unwrap().projects[2]
            .project
            .id,
        first.id
    );
    let mut draft = first.clone();
    draft.name.push_str(" III");
    Request::Save(Box::new(draft), Some(tag.clone()))
        .execute(&client)
        .await
        .unwrap();
    assert!(
        Request::Save(Box::new(first.clone()), Some(tag))
            .execute(&client)
            .await
            .is_err()
    );
    panel.apply(Ok(Request::Chart(id, Box::new(first))
        .execute(&client)
        .await
        .unwrap()));
    assert_eq!(panel.chart.as_ref().unwrap().id, id);
    let before = client.sequencer_tree().await.unwrap().etag;
    panel.apply(Ok(Request::Preview.execute(&client).await.unwrap()));
    assert!(panel.preview.is_some());
    assert_eq!(before, client.sequencer_tree().await.unwrap().etag);
    let loaded = SequenceRequest::LoadNight {
        etag: before,
        name: "Plan".into(),
    }
    .execute(&client)
    .await;
    assert!(matches!(loaded, crate::sequence::Update::Command(Ok(_))));
    assert_eq!(
        client.sequencer_tree().await.unwrap().value.root.items[1].items[0].kind,
        "container.scheduler"
    );
    server.shutdown().await.unwrap();
}

#[test]
fn keyboard_and_drag_send_priority_order() {
    use egui_kittest::kittest::Queryable;
    for drag in [false, true] {
        let mut init = true;
        let panel = fixture();
        let data = panel.snapshot.as_ref().unwrap();
        let mut expected = data
            .projects
            .iter()
            .map(|p| p.project.id)
            .collect::<Vec<_>>();
        expected.swap(0, 1);
        let mut h = Harness::builder()
            .with_size(egui::vec2(1020., 800.))
            .build_ctx_state(
                move |ctx, (panel, sent): &mut (Panel, Option<Vec<Uuid>>)| {
                    if std::mem::take(&mut init) {
                        Theme::Dark.apply(ctx);
                        ctx.request_repaint();
                        return;
                    }
                    egui::CentralPanel::default().show(&mut crate::test_window::root(ctx), |ui| {
                        if let Some(SequenceRequest::Night(Request::Order(ids))) =
                            panel.show(ui, Language::English, None)
                        {
                            *sent = Some(ids);
                        }
                    });
                },
                (panel, None),
            );
        h.run_steps(3);
        if drag {
            let handles = h
                .query_all_by_label("Drag to reorder")
                .map(|n| n.rect().center())
                .collect::<Vec<_>>();
            h.hover_at(handles[0]);
            h.drag_at(handles[0]);
            h.run_steps(2);
            h.hover_at(handles[1]);
            h.run_steps(2);
            h.drop_at(handles[1]);
        } else {
            h.query_all_by_label("Drag to reorder")
                .next()
                .unwrap()
                .focus();
            h.run_steps(2);
            h.key_press_modifiers(egui::Modifiers::ALT, egui::Key::ArrowDown);
        }
        h.run_steps(3);
        assert_eq!(h.state().1.as_ref(), Some(&expected), "drag={drag}");
    }
}

pub(crate) fn ready() -> Panel {
    let mut panel = fixture();
    panel.next = Some(Instant::now() + Duration::from_secs(3600));
    panel.simulation = Simulation::Idle;
    panel
}

pub(crate) fn has_preview(panel: &Panel) -> bool {
    panel.preview.is_some()
}

pub(crate) fn projects(panel: &Panel) -> usize {
    panel
        .snapshot
        .as_ref()
        .map_or(0, |data| data.projects.len())
}

pub(crate) fn editing(panel: &Panel) -> bool {
    panel.edit.is_some()
}

pub(crate) async fn seed(client: &ferrosky_client::Client) {
    for stored in fixture().snapshot.unwrap().projects {
        let mut project = stored.project;
        project.targets[0].goals[0].filter = None;
        Request::Save(Box::new(project), None)
            .execute(client)
            .await
            .unwrap();
    }
}

pub(crate) fn loaded(panel: &Panel) -> bool {
    !panel.pending
        && panel.simulation == Simulation::Idle
        && panel.snapshot.is_some()
        && panel.next.is_some()
}

pub(crate) fn first(panel: &Panel) -> Uuid {
    panel.snapshot.as_ref().unwrap().projects[0].project.id
}

pub(crate) fn first_name(panel: &Panel) -> String {
    panel.snapshot.as_ref().unwrap().projects[0]
        .project
        .name
        .clone()
}

/// What the page is doing, for the message of a failed test.
pub(crate) fn state(panel: &Panel) -> String {
    format!(
        "projects {}, pending {}, editing {}, error {:?}, preview error {:?}",
        projects(panel),
        panel.pending,
        editing(panel),
        panel.error,
        panel.preview_error
    )
}

pub(crate) fn has_chart(panel: &Panel) -> bool {
    panel.chart.is_some()
}

pub(crate) fn states(language: Language) -> Vec<(Panel, &'static str)> {
    use ferrosky_scheduler::planner::{Decision, Outcome};
    let mut cases = Vec::new();
    let mut empty = ready();
    empty.snapshot.as_mut().unwrap().projects.clear();
    cases.push((empty, "scheduler-empty"));
    let mut loading = ready();
    loading.pending = true;
    cases.push((loading, "scheduler-loading"));
    let mut invalid = ready();
    invalid.error = Some(language.t("scheduler-site-error").into());
    cases.push((invalid, "scheduler-site-error"));
    let mut confirm = ready();
    confirm.replace = Some("abc".into());
    cases.push((confirm, "scheduler-confirm"));
    for (reason, key) in [
        (
            Some(WaitReason::NothingVisible),
            "scheduler-wait-nothing-visible",
        ),
        (Some(WaitReason::Unsafe), "scheduler-wait-unsafe"),
        (Some(WaitReason::Twilight), "scheduler-wait-twilight"),
        (None, "scheduler-done"),
    ] {
        let mut panel = ready();
        let decision = reason.map_or(Decision::Done, |reason| Decision::Wait {
            until: "2027-01-15T20:00:00Z".parse().unwrap(),
            reason,
            next_target: None,
        });
        panel.snapshot.as_mut().unwrap().status.last = Some(Outcome {
            decision,
            scores: Vec::new(),
            rejections: Vec::new(),
            continued: false,
        });
        cases.push((panel, key));
    }
    for continued in [false, true] {
        let mut running = ready();
        prepare_preview(&mut running, true);
        let mut outcome = running.preview.take().unwrap().first;
        let Decision::Exposure { visit, .. } = &outcome.decision else {
            panic!("expected a scheduled visit")
        };
        let status = &mut running.snapshot.as_mut().unwrap().status;
        status.running = true;
        status.visit = Some(visit.clone());
        outcome.continued = continued;
        status.last = Some(outcome);
        cases.push((
            running,
            if continued {
                "scheduler-continue"
            } else {
                "scheduler-next"
            },
        ));
    }
    let mut stale = ready();
    stale.edit = Some(editor::Draft::new().unwrap());
    stale.apply(Err("HTTP 412".into()));
    cases.push((stale, "scheduler-cancel"));
    let mut many = ready();
    let project = &mut many.snapshot.as_mut().unwrap().projects[0].project;
    project.name = "X".repeat(200);
    let sample = project.targets[0].clone();
    project.targets = (1..=50u128)
        .map(|id| {
            let mut target = sample.clone();
            target.id = Uuid::from_u128(id);
            target.goals[0].id = Uuid::from_u128(id + 50);
            target.name = format!("Field {id}");
            target
        })
        .collect();
    cases.push((many, "scheduler-projects"));
    cases
}

// No science frame is acquired by the navigation test. Exercise the frame list
// with a nonzero counter, retaining the daemon's actual project and goal ids.
pub(crate) fn sample_progress(panel: &mut Panel) {
    panel.next = Some(Instant::now() + Duration::from_secs(3600));
    for targets in panel.snapshot.as_mut().unwrap().progress.values_mut() {
        for target in targets {
            target.goals[0].acquired = 1;
            target.goals[0].pending = 1;
        }
    }
}
