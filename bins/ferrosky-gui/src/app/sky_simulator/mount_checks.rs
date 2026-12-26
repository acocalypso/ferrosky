// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Opt-in checks on the already identified loopback Sky Simulator mount.

use super::{App, Area, Harness, NodeT, Path, Queryable, click, egui, pump_render, read_alpaca};

fn ensure_tracking(app: &App) {
    let client = app.client.as_ref().unwrap();
    app.runtime.block_on(async {
        if read_alpaca("telescope/0", "atpark").await == true {
            client.mount_unpark().await.unwrap();
        }
        if read_alpaca("telescope/0", "tracking").await == false {
            client
                .mount_tracking(&ferrosky_proto::TrackingRequest {
                    mode: ferrosky_proto::TrackingModeDto::Sidereal,
                })
                .await
                .unwrap();
        }
    });
}

fn ready(h: &mut Harness<'_, &mut App>, label: &str) {
    pump_render(h, label, |h| {
        h.query_by_label(label)
            .is_some_and(|n| !n.accesskit_node().is_disabled())
    });
    h.get_by_label(label).scroll_to_me();
    h.run_steps(15);
}

fn run(h: &mut Harness<'_, &mut App>, output: &Path) {
    h.state_mut().shell.nav.area = Area::Rig;
    h.set_size(egui::vec2(1440., 1100.));
    h.run_steps(6);
    ready(h, "Park mount");
    h.render()
        .unwrap()
        .save(output.join("park-controls.png"))
        .unwrap();
    click(h, "Park mount");
    click(h, "Keep position");
    assert_eq!(
        h.state()
            .runtime
            .block_on(read_alpaca("telescope/0", "atpark")),
        false
    );
    click(h, "Park mount");
    h.run_steps(10);
    let cancel = h.get_by_label("Keep position").rect().center().y;
    h.query_all_by_label("Park mount")
        .min_by(|a, b| {
            (a.rect().center().y - cancel)
                .abs()
                .total_cmp(&(b.rect().center().y - cancel).abs())
        })
        .unwrap()
        .click();
    h.run_steps(3);
    ready(h, "Unpark mount");
    assert_eq!(
        h.state()
            .runtime
            .block_on(read_alpaca("telescope/0", "atpark")),
        true
    );
    click(h, "Unpark mount");
    ready(h, "Park mount");
    assert_eq!(
        h.state()
            .runtime
            .block_on(read_alpaca("telescope/0", "atpark")),
        false
    );
    if h.query_by_label("Start tracking").is_some() {
        click(h, "Start tracking");
    }
    ready(h, "Stop tracking");
    assert_eq!(
        h.state()
            .runtime
            .block_on(read_alpaca("telescope/0", "tracking")),
        true
    );
    h.state_mut().shell.nav.area = Area::Polar;
    h.set_size(egui::vec2(1280., 720.));
    h.run_steps(6);
    h.get_by_label("Rotate RA by hand").click();
    click(h, "Start alignment");
    pump_render(h, "polar session", |h| h.query_by_label("Pause").is_some());
    click(h, "Pause");
    pump_render(h, "polar paused", |h| h.query_by_label("Resume").is_some());
    h.render()
        .unwrap()
        .save(output.join("polar-paused.png"))
        .unwrap();
    click(h, "Resume");
    pump_render(h, "manual rotation", |h| {
        h.query_by_label("Manual rotation").is_some()
            || h.query_by_label("Alignment failed").is_some()
    });
    h.render()
        .unwrap()
        .save(output.join("polar-manual.png"))
        .unwrap();
    assert!(h.query_by_label("Manual rotation").is_some());
    click(h, "Stop alignment");
    pump_render(h, "polar stopped", |h| {
        h.query_by_label("Alignment stopped").is_some()
    });
    click(h, "New alignment");
    assert!(h.query_by_label("Start alignment").is_some());
}

fn slew(app: &App, ra: f64, dec: f64) {
    use ferrosky_proto::{Coordinates, EpochDto, JobState, SlewRequest};
    let client = app.client.as_ref().unwrap();
    app.runtime.block_on(async {
        let request = SlewRequest {
            target: Some(Coordinates {
                ra_deg: ra * 15.,
                dec_deg: dec,
                epoch: EpochDto::Jnow,
            }),
            alt_az: None,
            guard: None,
        };
        let job = client.mount_slew(&request).await.unwrap();
        let done = client
            .wait_job(job.id, std::time::Duration::from_secs(100))
            .await
            .unwrap();
        assert_eq!(done.state, JobState::Succeeded, "{done:?}");
    });
}

pub(super) fn session(h: &mut Harness<'_, &mut App>, output: &Path) {
    let read = |key| {
        h.state()
            .runtime
            .block_on(read_alpaca("telescope/0", key))
            .as_f64()
            .unwrap()
    };
    let ra = read("rightascension");
    let dec = read("declination");
    let sidereal = read("siderealtime");
    assert_eq!(read("equatorialsystem"), 1.);
    assert_eq!(
        h.state()
            .runtime
            .block_on(read_alpaca("telescope/0", "tracking")),
        true
    );
    assert_eq!(
        h.state()
            .runtime
            .block_on(read_alpaca("telescope/0", "atpark")),
        false
    );
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if center_test() {
            center(h, output, (sidereal - 1.5).rem_euclid(24.));
            return;
        }
        if !super::guide_test() {
            run(h, output);
            slew(h.state(), (sidereal + 1.5) % 24., 65.);
            automatic(h, output);
            return;
        }
        slew(h.state(), (sidereal - 1.5).rem_euclid(24.), 15.);
        let id = h.state().equipment.active_profile_id().unwrap();
        h.state_mut()
            .interface
            .apply(super::super::InterfaceChange::ProfileMode(
                id,
                super::super::InterfaceMode::Advanced,
            ));
        super::guide_checks::guiding(h, output);
    }));
    let app = h.state();
    if result.is_err() && super::guide_test() {
        let client = app.client.as_ref().unwrap();
        if let Ok(steps) = app
            .runtime
            .block_on(client.guider_steps(&ferrosky_proto::StepsQuery::default()))
        {
            for s in steps.steps.iter().rev().take(12).rev() {
                eprintln!(
                    "step {} ({:.2}, {:.2}) {:?} {} ms {:?} {} ms",
                    s.seq,
                    s.dx,
                    s.dy,
                    s.ra_direction,
                    s.ra_duration_ms,
                    s.dec_direction,
                    s.dec_duration_ms
                );
            }
        }
        let _ = app.runtime.block_on(client.guider_stop());
        let _ = app.runtime.block_on(client.guider_disconnect());
    }
    ensure_tracking(app);
    slew(app, ra, dec);
    let restored_ra = app
        .runtime
        .block_on(read_alpaca("telescope/0", "rightascension"))
        .as_f64()
        .unwrap();
    let restored_dec = app
        .runtime
        .block_on(read_alpaca("telescope/0", "declination"))
        .as_f64()
        .unwrap();
    assert!(
        (dec - restored_dec).abs() < 0.001
            && ((ra - restored_ra) * 15. * dec.to_radians().cos()).abs() < 0.001
    );
    if let Err(e) = result {
        std::panic::resume_unwind(e);
    }
}

fn automatic(h: &mut Harness<'_, &mut App>, output: &Path) {
    use std::time::{Duration, Instant};
    h.run_steps(5);
    let manual = h.get_by_label("Rotate RA by hand");
    if manual.accesskit_node().toggled() == Some(egui::accesskit::Toggled::True) {
        manual.click();
        h.run_steps(4);
    }
    h.get_by_label("Auto-finish within tolerance").click();
    h.run_steps(4);
    click(h, "Start alignment");
    let deadline = Instant::now() + Duration::from_secs(180);
    let mut previous = "";
    loop {
        h.run_steps(1);
        let step = [
            "Reference 1 of 3",
            "Reference 2 of 3",
            "Reference 3 of 3",
            "Live adjustment",
            "Verifying alignment",
            "Alignment complete",
            "Alignment failed",
        ]
        .into_iter()
        .find(|label| h.query_by_label(label).is_some())
        .unwrap_or("");
        if step != previous {
            eprintln!("polar {step}");
            previous = step;
        }
        if matches!(step, "Alignment complete" | "Alignment failed") || Instant::now() > deadline {
            h.run_steps(5);
            h.render()
                .unwrap()
                .save(output.join("polar-result.png"))
                .unwrap();
            if h.query_by_label("Stop alignment").is_some() {
                click(h, "Stop alignment");
                pump_render(h, "end polar session", |h| {
                    h.query_by_label("New alignment").is_some()
                });
            }
            assert_eq!(step, "Alignment complete");
            click(h, "Next: focus");
            assert_eq!(h.state().shell.nav.area, Area::Focus);
            break;
        }
        std::thread::sleep(Duration::from_millis(150));
    }
}

pub(super) fn center_test() -> bool {
    std::env::var("FERROSKY_TEST_CENTER").as_deref() == Ok("1")
}

fn center(h: &mut Harness<'_, &mut App>, output: &Path, hours: f64) {
    use std::time::{Duration, Instant};
    h.state_mut().shell.nav.area = Area::Targets;
    h.set_size(egui::vec2(810., 550.));
    h.run_steps(12);
    for (field, text) in [
        ("Right ascension (J2000)", format!("{hours:.6}")),
        ("Declination (J2000)", "45".to_owned()),
    ] {
        let input = h.get_by_role_and_label(egui::accesskit::Role::TextInput, field);
        input.scroll_to_me();
        h.run_steps(12);
        h.get_by_role_and_label(egui::accesskit::Role::TextInput, field)
            .click();
        h.run_steps(2);
        h.event(egui::Event::Text(text));
        h.run_steps(3);
    }
    h.get_by_label("Allow mount sync when centering").click();
    h.run_steps(4);
    assert!(!h.state().sync_on_center);
    ready(h, "Slew and center");
    click(h, "Slew and center");
    let deadline = Instant::now() + Duration::from_secs(180);
    let feedback = loop {
        h.run_steps(1);
        if let Some(result) = h.state().target_motion.feedback.as_ref() {
            break result.clone();
        }
        assert!(Instant::now() < deadline, "center timeout");
        std::thread::sleep(Duration::from_millis(100));
    };
    eprintln!("center result {feedback:?}");
    assert!(h.query_by_label("Centering target").is_none());
    let text = feedback.unwrap();
    assert!(text.starts_with("Centered, residual"));
    h.run_steps(20);
    let status = h.get_by_label(&text).rect();
    assert!(status.top() >= 58. && status.bottom() <= 445., "{status:?}");
    h.render()
        .unwrap()
        .save(output.join("center-small.png"))
        .unwrap();
    h.set_size(egui::vec2(1440., 1100.));
    ready(h, "Slew and center");
    h.render()
        .unwrap()
        .save(output.join("center-result.png"))
        .unwrap();
}
