// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Deterministic read-register screenshots through the production panel renderers.

use super::*;
use crate::test_window::BuildCtx;
use crate::{coach, incidents};
use egui_kittest::{
    Harness,
    kittest::Queryable,
    wgpu::{WgpuTestRenderer, create_render_state, default_wgpu_setup},
};
use ferrosky_proto::GuideLogEventDto;
use serde_json::json;

struct Workspace {
    log: Panel,
    coach: coach::Panel,
    incidents: incidents::Panel,
    theme: Theme,
    tab: usize,
}

#[test]
#[ignore = "requires a GPU adapter and FERROSKY_ALIGN_SCREENSHOTS"]
fn render_guiding_reports_in_all_themes() {
    let output = std::env::var_os("FERROSKY_ALIGN_SCREENSHOTS")
        .map(std::path::PathBuf::from)
        .expect("set FERROSKY_ALIGN_SCREENSHOTS to a local output directory");
    std::fs::create_dir_all(&output).unwrap();
    let gpu = create_render_state(
        default_wgpu_setup(),
        eframe::egui_wgpu::RendererOptions::PREDICTABLE,
    );
    let mut initialize = true;
    let mut harness = Harness::builder()
        .with_render_cursor(false)
        .renderer(WgpuTestRenderer::from_render_state(gpu))
        .build_ctx_state(
            move |ctx, state: &mut Workspace| {
                if std::mem::take(&mut initialize) {
                    state.theme.apply(ctx);
                    ctx.request_repaint();
                    return;
                }
                egui::CentralPanel::default().show(&mut crate::test_window::root(ctx), |ui| {
                    match state.tab {
                        0 => {
                            state.log.show(
                                ui,
                                state.theme,
                                true,
                                crate::ui_preferences::Language::English,
                            );
                        }
                        1 => {
                            state.coach.show(
                                ui,
                                state.theme,
                                true,
                                crate::ui_preferences::Language::English,
                            );
                        }
                        _ => {
                            state.incidents.show(
                                ui,
                                state.theme,
                                true,
                                crate::ui_preferences::Language::English,
                            );
                        }
                    }
                });
            },
            Workspace {
                log: populated_log(),
                coach: coach::visual_fixture(),
                incidents: incidents::visual_fixture(),
                theme: Theme::Day,
                tab: 0,
            },
        );
    for theme in [Theme::Day, Theme::Dark, Theme::Night] {
        harness.state_mut().theme = theme;
        theme.apply(&harness.ctx);
        for (tab, stage) in ["guiding-log", "guiding-coach", "guiding-incidents"]
            .into_iter()
            .enumerate()
        {
            harness.state_mut().tab = tab;
            for (size, width, height) in [("desktop", 1280.0, 900.0), ("minimum", 810.0, 550.0)] {
                harness.set_size(egui::vec2(width, height));
                harness.run_steps(3);
                if tab == 0 {
                    harness.get_by_label("RA and Dec guide error in arcsec, 119 guide frames");
                }
                let frame = harness.render().unwrap();
                if theme == Theme::Night {
                    assert!(
                        frame.pixels().all(|pixel| pixel[1] == 0 && pixel[2] == 0),
                        "{stage} at {size} contains light outside the Night palette"
                    );
                }
                frame
                    .save(output.join(format!("{stage}-{theme:?}-{size}.png")))
                    .unwrap();
            }
        }
    }
}

fn populated_log() -> Panel {
    let file: GuideLogFileDto = serde_json::from_value(json!({
        "name": "GuideLog_2026-12-11.txt", "kind": "guide",
        "sizeBytes": 65624, "modifiedAt": "2026-12-11T22:36:00Z",
        "night": "2026-12-11", "active": true
    }))
    .unwrap();
    let stats: GuideLogStatsDto = serde_json::from_value(json!({
        "frames": 119, "includedFrames": 114, "droppedFrames": 1, "settlingFrames": 5,
        "dithers": 1, "durationS": 238.0, "rmsRaPx": 0.39, "rmsDecPx": 0.28, "rmsTotalPx": 0.48,
        "rmsRaArcsec": 0.55, "rmsDecArcsec": 0.39, "rmsTotalArcsec": 0.67,
        "peakRaPx": 0.81, "peakDecPx": 0.59, "peakRaArcsec": 1.13, "peakDecArcsec": 0.83,
        "raDriftArcsecPerMin": 0.08, "decDriftArcsecPerMin": -0.02,
        "polarAlignmentErrorArcmin": 1.9, "oscillationIndex": 0.41, "oscillationAlert": false,
        "raDutyPercent": 68.0, "decDutyPercent": 30.0
    }))
    .unwrap();
    let section: GuideLogSectionDto = serde_json::from_value(json!({
        "index": 0, "kind": "guiding", "startedAt": "2026-12-11T22:32:00",
        "endedAt": "2026-12-11T22:36:00", "complete": true,
        "header": {"lines": [], "equipmentProfile": "Portable rig", "pixelScaleArcsec": 1.4},
        "sampleCount": 120, "eventCount": 2, "calibrationSteps": [],
        "calibrationResults": [], "stats": stats
    }))
    .unwrap();
    let session = serde_json::from_value(json!({
        "index": 0, "appVersion": "Ferrosky", "enabledAt": "2026-12-11T22:31:00",
        "sections": [section], "events": []
    }))
    .unwrap();
    let events = [
        (GuideLogEventKindDto::Dither, 120.0, "Dither"),
        (GuideLogEventKindDto::SettleDone, 130.0, "Settled"),
    ]
    .map(|(kind, time_s, text)| GuideLogEventDto {
        kind,
        time_s,
        after_frame: None,
        text: text.to_owned(),
        dither: None,
    });
    Panel {
        files: Some(vec![file.clone()]),
        file: Some(file.name.clone()),
        log: Some(GuideLogDto {
            file,
            sessions: vec![session],
            skipped_lines: 0,
        }),
        selection: Some((0, 0)),
        samples: Some(GuideLogSamplesDto {
            session: 0,
            section: 0,
            pixel_scale_arcsec: Some(1.4),
            total_samples: 120,
            downsampled: false,
            samples: (0..120).map(sample).collect(),
            events: events.into(),
        }),
        ..Panel::default()
    }
}

fn sample(frame: u32) -> GuideLogSampleDto {
    let step = f64::from(frame);
    serde_json::from_value(json!({
        "frame": frame, "timeS": step * 2.0, "dropped": frame == 67,
        "settling": (60..65).contains(&frame),
        "raRawPx": (step * 0.17).sin() * 0.5 + (step * 1.7).sin() * 0.19,
        "decRawPx": (step * 0.11).cos() * 0.35 + (step * 2.8).cos() * 0.09,
        "raDurationMs": 60 + (frame % 14) * 7, "raDirection": if frame.is_multiple_of(2) { "east" } else { "west" },
        "decDurationMs": 40 + (frame % 7) * 6, "decDirection": if frame.is_multiple_of(4) { "north" } else { "south" },
        "snr": 30.0 + (step * 0.31).sin() * 8.0,
    })).unwrap()
}
