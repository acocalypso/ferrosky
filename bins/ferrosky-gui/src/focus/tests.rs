// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use super::*;
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use ferrosky_client::{ClientConfig, StreamItem};
use ferrosky_proto::DeviceKindDto;
use ferrosky_testkit::daemon::{self, SpawnOptions};
use futures::StreamExt as _;

const WAIT: Duration = Duration::from_secs(20);

#[tokio::test]
async fn simulator_focus_moves_halts_and_plots_the_autofocus_measurements() {
    let temp = tempfile::tempdir().unwrap();
    let claims = serde_json::json!(temp.path().join("claims"));
    let daemon = daemon::spawn(
        daemon::binary().await.unwrap(),
        temp.path(),
        "focus-test",
        SpawnOptions {
            port: Some(0),
            deployment: Some(format!(
                "[alpaca]\ndiscover=false\n[ascom]\nenabled=false\n[paths]\nclaim_runtime_dir={claims}\n{SIMULATOR_SKY}"
            )),
            ..SpawnOptions::default()
        },
    )
    .await
    .unwrap();
    let client =
        Client::new(ClientConfig::new(daemon.base_url().clone()).with_token(&daemon.admin_token))
            .unwrap();
    for (kind, id) in [
        (DeviceKindDto::Camera, "sim:camera"),
        (DeviceKindDto::Focuser, "sim:focuser"),
    ] {
        client.connect_and_wait(kind, Some(id), WAIT).await.unwrap();
    }

    let mut panel = Panel::default();
    check_manual(&client, &mut panel).await;
    check_autofocus(&client, &mut panel).await;
    daemon.shutdown().await.unwrap();
}

async fn check_manual(client: &Client, panel: &mut Panel) {
    let initial = client
        .focuser_state()
        .await
        .unwrap()
        .status
        .unwrap()
        .position;
    let movement = panel.manual_request(focuser::Request::MoveBy(100));
    panel.apply(movement.execute(client).await);
    assert!(panel.motion.error.is_none(), "{:?}", panel.motion.error);
    let arrived = client
        .focuser_state()
        .await
        .unwrap()
        .status
        .unwrap()
        .position;
    assert_eq!(arrived, initial + 100);

    let movement = panel.manual_request(focuser::Request::MoveBy(20_000));
    let other = client.clone();
    let moving = tokio::spawn(async move { movement.execute(&other).await });
    tokio::time::timeout(WAIT, async {
        while !client.focuser_state().await.unwrap().status.unwrap().moving {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let halt = panel
        .manual_request(focuser::Request::Halt)
        .execute(client)
        .await;
    assert!(matches!(
        &halt.0,
        Change::Manual(focuser::Request::Halt, Ok(()))
    ));
    panel.apply(halt);
    panel.apply(tokio::time::timeout(WAIT, moving).await.unwrap().unwrap());
    let stopped = client.focuser_state().await.unwrap().status.unwrap();
    assert!(!stopped.moving);
    assert!(stopped.position < arrived + 20_000);
    assert!(panel.motion.error.is_none(), "{:?}", panel.motion.error);
}

async fn check_autofocus(client: &Client, panel: &mut Panel) {
    let mut events = client
        .events(&["autofocus.point", "autofocus.fit"], None)
        .await
        .unwrap();
    let Request(Task::Start(_)) = panel.start() else {
        panic!("autofocus command missing");
    };
    let started = Request(Task::Start(simulator_settings()))
        .execute(client)
        .await;
    assert!(matches!(&started.0, Change::Start(Ok(_))));
    panel.apply(started);
    let Sweep::Running(active) = &panel.sweep else {
        panic!("run did not start");
    };
    let id = active.id;
    let delivery = tokio::time::timeout(WAIT, async {
        while let Some(item) = events.next().await {
            let Ok(StreamItem::Event(message)) = item else {
                continue;
            };
            if let Some(update) = event(&message.topic, &message.data) {
                let fit = matches!(&update.0, Change::Fit(event) if event.run_id == id);
                panel.apply(update);
                if fit {
                    break;
                }
            }
        }
    })
    .await;
    let live_received = matches!(
        &panel.sweep,
        Sweep::Running(run) if !run.points.is_empty() && run.fit.is_some()
            && run.steps.len() == run.points.len() && run.curve.is_some()
    );
    let job = client.wait_job(id, WAIT).await.unwrap();
    panel.apply(Request(Task::Observe(id)).execute(client).await);
    let report = panel
        .report()
        .unwrap_or_else(|| panic!("no report for autofocus job {job:?}"))
        .clone();
    assert!(
        matches!(report.outcome, RunOutcome::Succeeded),
        "{report:?}"
    );
    assert!(
        delivery.is_ok() && live_received,
        "missing live autofocus events for {report:?}"
    );
    assert_eq!(report.points.len(), 7);
    assert!(report.fit.is_some());
    assert_eq!(report.steps.len(), 7);
    assert_eq!(report.curve.as_ref().map(|c| c.samples.len()), Some(64));
    for step in &report.steps {
        assert!(step.star_count.is_some_and(|stars| stars > 0), "{step:?}");
        assert!(step.preview.is_some(), "{step:?}");
    }
    // Every tile's preview and the stars of one step come through the daemon.
    for step in &report.steps {
        panel.apply(Request(Task::Preview(id, step.index)).execute(client).await);
        assert!(
            matches!(
                panel.previews.state(id, step.index),
                Some(strip::Preview::Decoded(_))
            ),
            "no preview for {step:?}"
        );
    }
    panel.apply(Request(Task::Stars(id, 3)).execute(client).await);
    assert!(
        panel
            .previews
            .stars(id, 3)
            .is_some_and(|stars| stars.as_ref().is_some_and(|stars| !stars.is_empty()))
    );
    check_view(panel, &report);
}

/// The Focus view of a finished run in a wide and a compact window.
#[allow(
    clippy::mut_mut,
    reason = "the harness state is a borrowed panel, and its closure gets a reference to it"
)]
#[allow(
    clippy::too_many_lines,
    reason = "one walk through both window classes"
)]
fn check_view(panel: &mut Panel, report: &RunReport) {
    let names: Vec<String> = {
        let mut steps = report.steps.clone();
        steps.sort_by_key(|step| step.position);
        steps
            .iter()
            .map(|step| {
                format!(
                    "Step {}, position {}, HFR {:.2}",
                    step.index + 1,
                    step.position,
                    step.hfr_px.unwrap()
                )
            })
            .collect()
    };
    for (width, wide) in [(1300.0, true), (700.0, false)] {
        let mut initialize = true;
        let mut harness = Harness::builder()
            .with_size(egui::vec2(width, 800.0))
            .build_ui_state(
                |ui: &mut egui::Ui, panel: &mut &mut Panel| {
                    if std::mem::take(&mut initialize) {
                        Theme::Dark.apply(ui.ctx());
                        ui.ctx().request_repaint();
                        return;
                    }
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        panel.show(
                            ui,
                            Workspace {
                                theme: Theme::Dark,
                                language: Language::English,
                                controls: true,
                                snapshot: None,
                            },
                        );
                    });
                },
                &mut *panel,
            );
        harness.run();
        let curve = harness.get_by_label("Autofocus curve");
        assert!(
            curve
                .accesskit_node()
                .value()
                .unwrap()
                .starts_with("7 measurements"),
            "{:?}",
            curve.accesskit_node().value()
        );
        for name in &names {
            assert!(harness.query_by_label(name).is_some(), "no tile {name}");
        }
        // The hooks into Rig: the settings, and the missing device (no daemon snapshot here).
        // The curve takes the room the window has, so the hooks can lie below the fold.
        harness
            .get_by_label("Edit autofocus settings")
            .scroll_to_me();
        harness.run();
        harness.get_by_label("Edit autofocus settings").click();
        harness.run();
        assert_eq!(
            harness.state_mut().take_link(),
            Some(Link::AutofocusSettings)
        );
        harness.get_by_label("Open Rig").scroll_to_me();
        harness.run();
        harness.get_by_label("Open Rig").click();
        harness.run();
        assert_eq!(
            harness.state_mut().take_link(),
            Some(Link::Rig(DeviceKindDto::Camera))
        );
        // Selecting a tile fills the inspector (a column when wide, a dialog when compact).
        let target = &report.steps[2];
        harness
            .get_by_label(&format!(
                "Step 3, position {}, HFR {:.2}",
                target.position,
                target.hfr_px.unwrap()
            ))
            .click();
        harness.run();
        assert_eq!(harness.state().selected, Some(2));
        assert_eq!(harness.state().inspector_open, !wide);
        assert!(harness.query_all_by_label("Step 3").next().is_some());
        assert!(harness.query_by_label("Move focuser here").is_some());
        if !wide {
            harness.key_press(egui::Key::ArrowRight);
            harness.run();
            let sorted_index = {
                let mut steps = report.steps.clone();
                steps.sort_by_key(|step| step.position);
                steps.iter().position(|step| step.index == 2).unwrap()
            };
            let mut steps = report.steps.clone();
            steps.sort_by_key(|step| step.position);
            assert_eq!(
                harness.state().selected,
                Some(steps[sorted_index + 1].index)
            );
            // The dialog has buttons besides the keys.
            assert!(harness.query_by_label("Previous step").is_some());
            harness.get_by_label("Next step").click();
            harness.run();
            assert_eq!(
                harness.state().selected,
                Some(steps[sorted_index + 2].index)
            );
            harness.get_by_label("Previous step").click();
            harness.run();
            assert_eq!(
                harness.state().selected,
                Some(steps[sorted_index + 1].index)
            );
        }
        drop(harness);
        panel.selected = None;
        panel.user_selected = false;
        panel.inspector_open = false;
    }
}

#[test]
fn cancelled_report_distinguishes_confirmed_partial_and_unknown_return() {
    let now = "2026-12-12T00:00:00Z".parse().unwrap();
    for (position, expected) in [
        (Some(25000), "Wieder an der Startposition (25000 Schritte)"),
        (Some(24900), "Start 25000, Endposition 24900 Schritte"),
        (None, "Start 25000, Endposition unbekannt"),
    ] {
        let report = RunReport {
            id: Uuid::now_v7(),
            started_at: now,
            finished_at: now,
            options: ferrosky_autofocus::run::ReportOptions::default(),
            star_detection: None,
            filter: None,
            original_position: 25000,
            final_position: position,
            points: Vec::new(),
            fit: None,
            outcome: RunOutcome::Cancelled,
            restoration_error: None,
            steps: Vec::new(),
            curve: None,
        };
        let mut h = Harness::new_ui(|ui| show_outcome(ui, Language::German, &report));
        h.run();
        assert!(h.query_by_label(expected).is_some());
    }
}
