// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The tilt of an alt-azimuth mount: measure it, level the mount, or let Ferrosky correct it.

use super::mount::Request;
use crate::i18n::tr;
use crate::theme::components::{
    Button, Dialog, DialogSize, Field, Severity, dialog_actions, status_text,
};
use crate::ui_preferences::Language;
use eframe::egui;
use ferrosky_proto::mount_tilt::{MountTiltDto, MountTiltState, MountTiltTracking};

/// A lean below this needs no levelling, in degrees.
const LEVEL_DEG: f64 = 0.1;
/// Smallest range of azimuth the daemon measures.
const LEAST_SPAN_DEG: f64 = 40.0;

/// Drafts of the measurement.
pub(super) struct Panel {
    /// First and last azimuth; filled from where the mount points when it is first shown.
    range: Option<[f64; 2]>,
    exposure_s: f64,
    confirm: Option<egui::Id>,
}

impl Default for Panel {
    fn default() -> Self {
        Self {
            range: None,
            exposure_s: 2.0,
            confirm: None,
        }
    }
}

impl Panel {
    /// Draw the section; `azimuth` is where the mount points.
    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        state: &MountTiltState,
        azimuth: Option<f64>,
        language: Language,
        enabled: bool,
    ) -> Option<Request> {
        let mut request = None;
        ui.add_space(crate::theme::tokens(ui.ctx()).space.inline);
        ui.strong(language.t("devices-tilt"));
        if let Some(measured) = &state.measured {
            ui.label(summary(measured, language));
            if measured.lean_deg >= LEVEL_DEG {
                ui.label(tr!(
                    language,
                    "devices-tilt-level",
                    side = side(measured.low_side_azimuth_deg, language)
                ));
            }
            let mut on = state.compensate;
            if ui
                .add_enabled(
                    enabled,
                    egui::Checkbox::new(&mut on, language.t("devices-tilt-compensate")),
                )
                .changed()
            {
                request = Some(Request::TiltCompensation(on));
            }
            if state.compensate {
                let (severity, text) = tracking(state, language);
                status_text(ui, severity, text);
            }
        } else {
            ui.label(language.t("devices-tilt-intro"));
        }
        let from = (azimuth.unwrap_or(180.0) - 60.0).rem_euclid(360.0).round();
        let range = self.range.get_or_insert([from, (from + 120.0) % 360.0]);
        let limits = 0.0..=360.0;
        Field::new(language.t("devices-tilt-from"))
            .help(language.t("devices-tilt-range-help"))
            .read_only(!enabled)
            .number(ui, &mut range[0], limits.clone(), Some("°"));
        let narrow = narrow(*range).then(|| {
            tr!(
                language,
                "error-mount-tilt-range",
                min = language.decimal(LEAST_SPAN_DEG, 0)
            )
        });
        Field::new(language.t("devices-tilt-to"))
            .error(narrow.as_deref())
            .read_only(!enabled)
            .number(ui, &mut range[1], limits, Some("°"));
        Field::new(language.t("devices-tilt-exposure"))
            .read_only(!enabled)
            .number(ui, &mut self.exposure_s, 0.1..=60.0, Some("s"));
        let measure = ui.add_enabled(
            enabled && narrow.is_none(),
            Button::secondary(language.t(if state.measured.is_some() {
                "devices-tilt-again"
            } else {
                "devices-tilt-measure"
            })),
        );
        if measure.clicked() {
            self.confirm = Some(measure.id);
        }
        let [from, to] = *range;
        if let Some(trigger) = self.confirm
            && self.dialog(ui.ctx(), language, trigger, [from, to])
        {
            request = Some(Request::MeasureTilt {
                from_deg: from,
                to_deg: to,
                exposure_s: self.exposure_s,
            });
        }
        request
    }

    fn dialog(
        &mut self,
        ctx: &egui::Context,
        language: Language,
        trigger: egui::Id,
        [from, to]: [f64; 2],
    ) -> bool {
        let dialog = Dialog::new(
            "rig-mount-tilt",
            DialogSize::Small,
            language.t("devices-tilt-question"),
        )
        .show(ctx, |ui, first_frame| {
            ui.label(tr!(
                language,
                "devices-tilt-detail",
                from = language.decimal(from, 0),
                to = language.decimal(to, 0)
            ));
            dialog_actions(
                ui,
                Button::primary(language.t("devices-tilt-start")),
                Button::secondary(language.t("devices-keep-position")),
                first_frame,
            )
        });
        let start = dialog.inner.commit.clicked();
        if start || dialog.inner.safe.clicked() || dialog.close_requested {
            self.confirm = None;
            ctx.memory_mut(|memory| memory.request_focus(trigger));
            ctx.request_repaint();
        }
        start
    }
}

/// Whether the range is too small, clockwise from the first to the last azimuth.
fn narrow([from, to]: [f64; 2]) -> bool {
    (to - from).abs() < 360.0 && (to - from).rem_euclid(360.0) < LEAST_SPAN_DEG
}

fn summary(measured: &MountTiltDto, language: Language) -> String {
    let lean = language.decimal(measured.lean_deg, 2);
    let error = language.decimal(measured.uncertainty_deg.max(0.01), 2);
    if measured.lean_deg < LEVEL_DEG {
        return tr!(language, "devices-tilt-none", lean = lean, error = error);
    }
    tr!(
        language,
        "devices-tilt-result",
        lean = lean,
        error = error,
        side = side(measured.low_side_azimuth_deg, language),
        azimuth = language.decimal(measured.low_side_azimuth_deg, 0)
    )
}

/// The name of one of the eight directions.
fn side(azimuth_deg: f64, language: Language) -> &'static str {
    const NAMES: [&str; 8] = [
        "devices-tilt-north",
        "devices-tilt-north-east",
        "devices-tilt-east",
        "devices-tilt-south-east",
        "devices-tilt-south",
        "devices-tilt-south-west",
        "devices-tilt-west",
        "devices-tilt-north-west",
    ];
    let turned = (azimuth_deg + 22.5).rem_euclid(360.0);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // 0 to 7.
    let index = (turned / 45.0) as usize;
    language.t(NAMES[index.min(7)])
}

fn tracking(state: &MountTiltState, language: Language) -> (Severity, String) {
    let drift = language.decimal(state.drift_arcsec_per_s.unwrap_or(0.0), 2);
    match state.tracking {
        MountTiltTracking::Rate | MountTiltTracking::Pulses => (
            Severity::Success,
            tr!(language, "devices-tilt-corrects", drift = drift),
        ),
        MountTiltTracking::GotoOnly => (
            Severity::Warning,
            tr!(language, "devices-tilt-goto-only", drift = drift),
        ),
        MountTiltTracking::TooFast => (
            Severity::Warning,
            tr!(language, "devices-tilt-too-fast", drift = drift),
        ),
        MountTiltTracking::Guiding => (
            Severity::Info,
            language.t("devices-tilt-guiding").to_owned(),
        ),
        MountTiltTracking::Waiting | MountTiltTracking::Off => (
            Severity::Info,
            language.t("devices-tilt-waiting").to_owned(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::{Harness, kittest::Queryable as _};
    use serde_json::json;

    fn state(measured: bool) -> MountTiltState {
        let mut value = json!({
            "applies": true, "compensate": measured,
        });
        value["tracking"] = json!(if measured { "gotoOnly" } else { "off" });
        if measured {
            value["driftArcsecPerS"] = json!(0.42);
            value["measured"] = json!({
                "leanDeg": 1.8, "lowSideAzimuthDeg": 146.3, "uncertaintyDeg": 0.02,
                "residualArcsec": 9.0, "azimuthOffsetDeg": 3.0, "altitudeOffsetDeg": 0.1,
                "points": 4, "measuredAt": "2026-12-29T18:00:00Z",
            });
        }
        serde_json::from_value(value).unwrap()
    }

    fn harness<'a>(measured: bool, language: Language) -> Harness<'a, (Panel, Option<Request>)> {
        let state = state(measured);
        let mut h = Harness::builder()
            .with_size(egui::vec2(520.0, 700.0))
            .build_ui_state(
                move |ui, (panel, sent): &mut (Panel, Option<Request>)| {
                    crate::theme::Theme::default().apply(ui.ctx());
                    if let Some(request) = panel.show(ui, &state, Some(200.0), language, true) {
                        *sent = Some(request);
                    }
                },
                (Panel::default(), None),
            );
        h.run_steps(4);
        h
    }

    #[test]
    fn measuring_asks_first_and_covers_the_sky_around_the_mount() {
        let language = Language::English;
        let mut h = harness(false, language);
        h.get_by_label(language.t("devices-tilt-measure")).click();
        h.run_steps(4);
        assert!(h.state().1.is_none());
        h.get_by_label(language.t("devices-tilt-start")).click();
        h.run_steps(4);
        assert_eq!(
            h.state().1,
            Some(Request::MeasureTilt {
                from_deg: 140.0,
                to_deg: 260.0,
                exposure_s: 2.0
            })
        );
    }

    #[test]
    fn the_result_names_the_side_and_the_switch_sends_the_other_state() {
        for language in [Language::English, Language::German] {
            let mut h = harness(true, language);
            let side = language.t("devices-tilt-south-east");
            assert!(h.query_all_by_label_contains(side).count() >= 2);
            h.get_by_label_contains(&language.decimal(0.42, 2));
            h.get_by_label(language.t("devices-tilt-compensate"))
                .click();
            h.run_steps(4);
            assert_eq!(h.state().1, Some(Request::TiltCompensation(false)));
        }
    }

    #[test]
    #[ignore = "requires a GPU adapter and FERROSKY_RIG_SCREENSHOTS"]
    fn render_the_tilt_section() {
        use crate::theme::Theme;
        use egui_kittest::wgpu::{WgpuTestRenderer, create_render_state, default_wgpu_setup};
        let output = std::path::PathBuf::from(
            std::env::var_os("FERROSKY_RIG_SCREENSHOTS").expect("set FERROSKY_RIG_SCREENSHOTS"),
        );
        std::fs::create_dir_all(&output).unwrap();
        for (theme, language) in [
            (Theme::Day, Language::English),
            (Theme::Dark, Language::German),
            (Theme::Night, Language::German),
        ] {
            for measured in [false, true] {
                let state = state(measured);
                let gpu = create_render_state(
                    default_wgpu_setup(),
                    eframe::egui_wgpu::RendererOptions::PREDICTABLE,
                );
                let mut h = Harness::builder()
                    .with_size(egui::vec2(400.0, 520.0))
                    .renderer(WgpuTestRenderer::from_render_state(gpu))
                    .build_ui_state(
                        move |ui, panel: &mut Panel| {
                            theme.apply(ui.ctx());
                            egui::Frame::central_panel(ui.style()).show(ui, |ui| {
                                panel.show(ui, &state, Some(200.0), language, true);
                            });
                        },
                        Panel::default(),
                    );
                h.run_steps(4);
                h.render()
                    .unwrap()
                    .save(output.join(format!("tilt-{theme:?}-{measured}.png")))
                    .unwrap();
            }
        }
    }

    #[test]
    fn a_range_is_measured_clockwise() {
        assert!(narrow([100.0, 130.0]) && narrow([350.0, 20.0]) && narrow([130.0, 130.0]));
        assert!(!narrow([320.0, 80.0]) && !narrow([130.0, 100.0]) && !narrow([0.0, 360.0]));
    }
}
