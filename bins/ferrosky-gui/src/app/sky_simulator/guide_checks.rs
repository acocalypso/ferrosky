// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Calibration, correction and dither checks against Sky Simulator.

use super::{App, Area, Harness, Path, Queryable, click, guide_test, pump_render};

fn calibrate(h: &mut Harness<'_, &mut App>, output: &Path) {
    use ferrosky_proto::GuiderStateKind as State;
    click(h, "Recalibrate");
    h.run_steps(4);
    click(h, "Recalibrate and guide");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(540);
    let mut previous = None;
    loop {
        h.run_steps(1);
        let app = h.state();
        let g = &app.snapshot.as_ref().unwrap().guider;
        if previous != Some(g.state) {
            eprintln!(
                "guide {:?} {:?} frame {} {:?}",
                g.state, g.last_error, g.frame_number, g.last_alert
            );
            if g.state == State::Guiding {
                let calibration = app
                    .runtime
                    .block_on(app.client.as_ref().unwrap().guider_calibration())
                    .unwrap();
                eprintln!("guide calibration {calibration:?}");
            }
            previous = Some(g.state);
            h.render()
                .unwrap()
                .save(output.join(format!("guide-{:?}.png", previous.unwrap())))
                .unwrap();
            continue;
        }
        if g.state == State::Guiding
            && g.calibrated
            && !app.guiding_pending
            && !g.settling
            && g.last_step_seq >= 3
        {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline
                && g.state != State::Failed
                && (app.guiding_pending || app.shell.toasts.last_error().is_none()),
            "guide {g:?} {:?}",
            app.shell.toasts.last_error()
        );
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let guider = &h.state().snapshot.as_ref().unwrap().guider;
    eprintln!(
        "guide calibrated {:?} latest {:?} rms {:?}",
        guider.calibrated, guider.last_alert, guider.rms
    );
    check_corrections(h, output);
}

fn check_corrections(h: &mut Harness<'_, &mut App>, output: &Path) {
    use ferrosky_proto::GuiderStateKind as State;
    click(h, "Pause");
    pump_render(h, "guide pause", |h| {
        h.state().snapshot.as_ref().unwrap().guider.state == State::Paused
            && !h.state().guiding_pending
    });
    click(h, "Resume");
    pump_render(h, "guide resume", |h| {
        h.state().snapshot.as_ref().unwrap().guider.state == State::Guiding
            && !h.state().guiding_pending
    });
    let app = h.state();
    let steps = app
        .runtime
        .block_on(
            app.client
                .as_ref()
                .unwrap()
                .guider_steps(&ferrosky_proto::StepsQuery::default()),
        )
        .unwrap();
    let corrections = steps
        .steps
        .iter()
        .filter(|s| s.ra_duration_ms > 0 || s.dec_duration_ms > 0)
        .count();
    eprintln!(
        "guide steps {} corrections {corrections}",
        steps.steps.len()
    );
    assert!(corrections > 0);
    h.render()
        .unwrap()
        .save(output.join("guide-resumed.png"))
        .unwrap();
    super::super::visual_slice5::dither(h);
    h.query_all_by_label("Stop guiding")
        .min_by(|a, b| a.rect().top().total_cmp(&b.rect().top()))
        .unwrap()
        .click();
}

pub(super) fn guiding(h: &mut Harness<'_, &mut App>, output: &Path) {
    use ferrosky_proto::GuiderStateKind;
    h.state_mut().shell.nav.area = Area::Guiding;
    click(h, "Connect guider");
    pump_render(h, "guider connection", |h| {
        h.state().snapshot.as_ref().unwrap().guider.connected && !h.state().guiding_pending
    });
    click(h, "Loop guide camera");
    pump_render(h, "guide image", |h| {
        h.query_by_label("Guide camera frame").is_some()
    });
    click(h, "Auto-select guide star");
    pump_render(h, "guide star", |h| {
        !h.state().guiding_pending
            && h.state().snapshot.as_ref().unwrap().guider.state == GuiderStateKind::Selected
    });
    assert_eq!(h.state().shell.toasts.last_error(), None);
    h.render()
        .unwrap()
        .save(output.join("guide-star.png"))
        .unwrap();
    if guide_test() {
        calibrate(h, output);
    } else {
        click(h, "Stop looping");
    }
    pump_render(h, "guider stopped", |h| {
        h.state().snapshot.as_ref().unwrap().guider.state == GuiderStateKind::Stopped
    });
    if guide_test() {
        click(h, "Disconnect guider");
    } else {
        let ctx = h.ctx.clone();
        h.state_mut()
            .run_guiding(&ctx, crate::guiding_controls::Request::Disconnect);
    }
    pump_render(h, "guider disconnected", |h| {
        !h.state().snapshot.as_ref().unwrap().guider.connected
    });
}
