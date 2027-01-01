// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Common guiding actions used by the simple and advanced workstation views.

use crate::i18n::tr;
use crate::theme::components::{Button, Dialog, DialogSize, Readout, dialog_actions};
use crate::theme::components::{Severity, status_text};
use crate::theme::{self, Theme};
use crate::ui_preferences::Language;
use eframe::egui::{self, RichText};
use ferrosky_client::{Client, ClientError, job_result};
use ferrosky_proto::{
    DitherRequest, GuiderConnectionRequest, GuiderStartRequest, GuiderStateDto, GuiderStateKind,
    Job, StarSelectRequest,
};
use std::time::Duration;

mod alerts;
pub(crate) use alerts::{ALERT_PREFIX, alert_advice, alert_title};
mod telemetry;
pub(crate) use telemetry::{POLL, Telemetry, Update};

const WAIT: Duration = Duration::from_secs(180);

/// One operator action on the connected daemon.
pub(super) enum Request {
    Connect,
    Loop,
    Select(StarSelectRequest),
    /// Start guiding; `force_calibration` discards the stored calibration first.
    Start {
        force_calibration: bool,
    },
    Dither,
    Pause,
    Resume,
    Stop,
    Disconnect,
}

impl Request {
    /// Whether the request waits for a long daemon job (connect, calibrate, dither and settle).
    pub(super) fn is_long(&self) -> bool {
        matches!(
            self,
            Self::Connect
                | Self::Loop
                | Self::Select(_)
                | Self::Start { .. }
                | Self::Dither
                | Self::Disconnect
        )
    }

    pub(super) async fn execute(
        self,
        client: &Client,
    ) -> Result<Option<ferrosky_proto::SettleResultDto>, ClientError> {
        // The daemon owns calibration and settling. A single settle alone can
        // legally take an hour. Only renew the local polling window for those
        // jobs, and never retry a transport error or submit a second command.
        let follow = matches!(self, Self::Start { .. } | Self::Dither);
        let job = match self {
            Self::Connect => {
                client
                    .guider_connect(&GuiderConnectionRequest { source: None }, None)
                    .await?
            }
            Self::Start { force_calibration } => {
                client
                    .guider_start(
                        &GuiderStartRequest {
                            force_calibration,
                            settle: None,
                        },
                        None,
                    )
                    .await?
            }
            Self::Dither => {
                client
                    .guider_dither(&DitherRequest::default(), None)
                    .await?
            }
            Self::Pause => return client.guider_pause().await.map(|()| None),
            Self::Loop => return client.guider_loop().await.map(|()| None),
            Self::Select(request) => {
                return client.guider_select_star(&request).await.map(|_| None);
            }
            Self::Resume => return client.guider_resume().await.map(|()| None),
            Self::Stop => return client.guider_stop().await.map(|()| None),
            Self::Disconnect => return client.guider_disconnect().await.map(|()| None),
        };
        let job = loop {
            match client.wait_job(job.id, WAIT).await {
                Err(ClientError::Timeout) if follow => {}
                result => break result?,
            }
        };
        if follow {
            return job_result(&job).map(Some);
        }
        let _: serde_json::Value = job_result(&job)?;
        Ok(None)
    }
}

/// A finished guide job can still have missed its settling criteria.
pub(super) fn settle_warning(
    report: &ferrosky_proto::SettleResultDto,
    language: Language,
) -> String {
    let summary = tr!(
        language,
        "guiding-settle-warning",
        lost = report.dropped_frames,
        total = report.total_frames
    );
    match report.error.as_deref().filter(|s| !s.trim().is_empty()) {
        Some(reason) => format!("{summary}, {reason}"),
        None => summary,
    }
}

/// What the live guiding view needs besides the guider state.
pub(super) struct Context<'a> {
    pub(super) language: Language,
    pub(super) theme: Theme,
    /// Connected to the daemon.
    pub(super) connected: bool,
    /// A connect, start or dither request of this window is still running.
    pub(super) pending: bool,
    pub(super) advanced: bool,
    /// The guider's running job (`current_job_id`), for calibration and settle progress.
    pub(super) job: Option<&'a Job>,
}

pub(super) fn live(
    ui: &mut egui::Ui,
    state: Option<&GuiderStateDto>,
    context: &Context<'_>,
    telemetry: &Telemetry,
    confirm: &mut Option<egui::Id>,
    next: impl FnOnce(&mut egui::Ui),
) -> Option<Request> {
    let palette = context.theme.palette();
    let Some(state) = state else {
        ui.colored_label(
            palette.muted,
            context.language.t("guiding-connect-daemon-start-guiding"),
        );
        return None;
    };
    let selecting = context.connected && !context.pending && can_select(state.state);
    // Keep the measurements next to the controls on small field displays too.
    let sizes = theme::tokens(ui.ctx()).size;
    let gap = ui.spacing().item_spacing.x;
    let columns = if ui.available_width() >= sizes.side_panel_width * 3.0 + gap * 2.0 {
        3
    } else if ui.available_width() >= sizes.device_list_width * 2.0 + gap {
        2
    } else {
        1
    };
    ui.columns(columns, |panes| {
        let action = live_controls(&mut panes[0], state, context, selecting, confirm);
        next(&mut panes[0]);
        // The camera is visible without having to scroll past the chart.
        let star = telemetry.star(
            &mut panes[columns - 1],
            context.theme,
            selecting,
            context.language,
        );
        let plot = usize::from(columns == 3);
        telemetry.chart(&mut panes[plot], context.theme, context.language);
        action.or(star)
    })
}

fn live_controls(
    ui: &mut egui::Ui,
    state: &GuiderStateDto,
    context: &Context<'_>,
    selecting: bool,
    confirm: &mut Option<egui::Id>,
) -> Option<Request> {
    ui.horizontal_wrapped(|ui| {
        theme::components::title(
            ui,
            theme::components::TitleLevel::Section,
            state_label(state.state, context.language),
        );
        if let Some(camera) = &state.camera_name {
            ui.label(camera);
        }
        if let Some(exposure) = state.exposure_s {
            ui.label(tr!(
                context.language,
                "guiding-exposure",
                seconds = context.language.decimal(exposure, 1)
            ));
        }
    });
    progress(ui, state, context);
    rms(ui, state, context.language);
    alert_slot(ui, state, context.theme, context.language);
    let failure = failure(ui, state, context);
    ui.add_space(crate::theme::space(ui).inline);
    let request = controls(ui, state, context, selecting, confirm);
    let calibration = confirm_recalibration(ui.ctx(), state, context, confirm);
    calibration.or(failure).or(request)
}

#[allow(clippy::too_many_lines, reason = "one wrapped row of guider buttons")]
fn controls(
    ui: &mut egui::Ui,
    state: &GuiderStateDto,
    context: &Context<'_>,
    selecting: bool,
    confirm: &mut Option<egui::Id>,
) -> Option<Request> {
    let mut request = None;
    ui.horizontal_wrapped(|ui| {
        let active = is_active(state.state);
        let idle = context.connected && !context.pending;
        if active {
            // Stop never waits for another request: it must work while a start is running.
            if ui
                .add_enabled(
                    context.connected,
                    Button::danger(if can_select(state.state) {
                        context.language.t("guiding-stop-looping")
                    } else {
                        context.language.t("guiding-stop-guiding")
                    }),
                )
                .clicked()
            {
                request = Some(Request::Stop);
            }
            if state.state == GuiderStateKind::Guiding
                && ui
                    .add_enabled(
                        idle && !state.settling,
                        Button::secondary(context.language.t("guiding-dither-now")),
                    )
                    .on_hover_text(
                        context
                            .language
                            .t("guiding-move-guide-star-by-random-offset-wait"),
                    )
                    .clicked()
            {
                request = Some(Request::Dither);
            }
            // Guiding can be paused elsewhere, so every mode has to offer the way back.
            if state.state == GuiderStateKind::Paused
                && ui
                    .add_enabled(
                        idle,
                        Button::secondary(context.language.t("guiding-resume")),
                    )
                    .clicked()
            {
                request = Some(Request::Resume);
            } else if context.advanced
                && state.state == GuiderStateKind::Guiding
                && ui
                    .add_enabled(idle, Button::secondary(context.language.t("guiding-pause")))
                    .clicked()
            {
                request = Some(Request::Pause);
            }
        } else if !state.connected
            && state.state != GuiderStateKind::Connecting
            && ui
                .add_enabled(
                    idle,
                    Button::primary(context.language.t("guiding-connect-guider")),
                )
                .clicked()
        {
            request = Some(Request::Connect);
        }
        if state.connected && can_prepare(state.state) {
            if ui
                .add_enabled(
                    idle,
                    Button::primary(context.language.t("guiding-start-guiding")),
                )
                .clicked()
            {
                request = Some(Request::Start {
                    force_calibration: false,
                });
            }
            if ui
                .add_enabled(
                    idle && !can_select(state.state),
                    Button::secondary(context.language.t("guiding-loop-guide-camera")),
                )
                .clicked()
            {
                request = Some(Request::Loop);
            }
            if ui
                .add_enabled(
                    selecting,
                    Button::secondary(context.language.t("guiding-auto-select-guide-star")),
                )
                .clicked()
            {
                request = Some(Request::Select(StarSelectRequest::default()));
            }
            let recalibrate = ui
                .add_enabled(
                    idle,
                    Button::secondary(context.language.t("guiding-recalibrate")),
                )
                .on_hover_text(
                    context
                        .language
                        .t("guiding-measure-new-mount-calibration-start"),
                );
            if recalibrate.clicked() {
                *confirm = Some(recalibrate.id);
            }
            if !active
                && context.advanced
                && ui
                    .add_enabled(
                        idle,
                        Button::quiet(context.language.t("guiding-disconnect-guider")),
                    )
                    .clicked()
            {
                request = Some(Request::Disconnect);
            }
        }
        if context.pending {
            ui.spinner();
        }
    });
    if idle_without_star(state, context) {
        ui.weak(context.language.t("guiding-select-needs-loop"));
    }
    request
}

/// Whether the guide star cannot be chosen because the guide camera takes no pictures.
fn idle_without_star(state: &GuiderStateDto, context: &Context<'_>) -> bool {
    context.connected
        && !context.pending
        && state.connected
        && can_prepare(state.state)
        && !can_select(state.state)
}

fn confirm_recalibration(
    ctx: &egui::Context,
    state: &GuiderStateDto,
    context: &Context<'_>,
    confirm: &mut Option<egui::Id>,
) -> Option<Request> {
    let opener = (*confirm)?;
    if !context.connected || context.pending || !state.connected || !can_prepare(state.state) {
        *confirm = None;
        return None;
    }
    let dialog = Dialog::new(
        "recalibrate-guider",
        DialogSize::Small,
        context.language.t("guiding-replace-guide-calibration"),
    )
    .show(ctx, |ui, first| {
        ui.label(
            context
                .language
                .t("guiding-mount-will-move-measure-its-response"),
        );
        ui.add_space(crate::theme::space(ui).inline);
        dialog_actions(
            ui,
            Button::danger(context.language.t("guiding-recalibrate-guide")),
            Button::secondary(context.language.t("common-cancel")),
            first,
        )
    });
    let start = dialog.inner.commit.clicked();
    if start || dialog.close_requested || dialog.inner.safe.clicked() {
        ctx.memory_mut(|memory| memory.request_focus(opener));
        *confirm = None;
    }
    start.then_some(Request::Start {
        force_calibration: true,
    })
}

fn can_prepare(state: GuiderStateKind) -> bool {
    matches!(
        state,
        GuiderStateKind::Stopped
            | GuiderStateKind::Looping
            | GuiderStateKind::Selected
            | GuiderStateKind::Failed
    )
}

fn can_select(state: GuiderStateKind) -> bool {
    matches!(state, GuiderStateKind::Looping | GuiderStateKind::Selected)
}

/// Calibration and settle progress in a row that is always present, so nothing below moves.
fn progress(ui: &mut egui::Ui, state: &GuiderStateDto, context: &Context<'_>) {
    let height = crate::theme::space(ui).section;
    ui.allocate_ui_with_layout(
        egui::vec2(ui.available_width(), height),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.set_min_height(height);
            progress_bar(ui, state, context);
        },
    );
}

fn progress_bar(ui: &mut egui::Ui, state: &GuiderStateDto, context: &Context<'_>) {
    if state.state == GuiderStateKind::Calibrating {
        let text = context
            .job
            .and_then(|job| job.progress.message.as_deref())
            .map_or_else(
                || {
                    context
                        .language
                        .t("guiding-calibrating-mount-moving-guide-star")
                        .to_owned()
                },
                |message| {
                    tr!(
                        context.language,
                        "guiding-calibrating-progress",
                        message = message
                    )
                },
            );
        let fraction = context.job.and_then(|job| job.progress.fraction);
        if let Some(fraction) = fraction {
            crate::theme::components::progress(ui, fraction as f32, Some(&text));
        } else {
            ui.spinner();
            ui.label(text);
        }
    } else if state.settling {
        let text = state.settle.as_ref().map_or_else(
            || context.language.t("guiding-settling").to_owned(),
            |settle| {
                tr!(
                    context.language,
                    "guiding-settling-progress",
                    distance = context.language.decimal(settle.distance_px, 2),
                    time = format!("{:.0}", settle.time_s),
                    limit = format!("{:.0}", settle.settle_time_s)
                )
            },
        );
        ui.spinner();
        ui.label(text);
    }
}

/// Live RMS numbers in a fixed grid.
fn rms(ui: &mut egui::Ui, state: &GuiderStateDto, language: Language) {
    let Some(rms) = &state.rms else {
        return;
    };
    ui.horizontal_wrapped(|ui| {
        for (label, value) in [
            (language.t("guiding-total-rms"), rms.total_arcsec),
            ("RA RMS", rms.ra_arcsec),
            ("Dec RMS", rms.dec_arcsec),
        ] {
            ui.add(Readout::new(label, &language.decimal(value, 2)).unit("arcsec"));
        }
    });
}

/// The guider's last alert in a slot that is always present, so the controls below never move.
fn alert_slot(ui: &mut egui::Ui, state: &GuiderStateDto, theme: Theme, language: Language) {
    let palette = theme.palette();
    let height = ui.spacing().interact_size.y;
    ui.allocate_ui_with_layout(
        egui::vec2(ui.available_width(), height),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.set_min_height(height);
            match &state.last_alert {
                Some(alert) => {
                    use ferrosky_proto::GuiderAlertSeverity;
                    let (label, severity) = match alert.severity {
                        GuiderAlertSeverity::Info => {
                            (language.t("guiding-severity-info"), Severity::Info)
                        }
                        GuiderAlertSeverity::Warning => {
                            (language.t("guiding-severity-warning"), Severity::Warning)
                        }
                        GuiderAlertSeverity::Critical => {
                            (language.t("guiding-severity-critical"), Severity::Danger)
                        }
                    };
                    let tokens = crate::theme::tokens(ui.ctx());
                    let color = severity.color(&tokens.color);
                    crate::theme::components::glyph(ui, severity.glyph(), tokens.text.body, color);
                    let response = ui.add(
                        egui::Label::new(
                            RichText::new(format!("{label}, {}", alert_title(alert, language)))
                                .strong()
                                .color(color),
                        )
                        .truncate(),
                    );
                    let original =
                        (alert_title(alert, language) != alert.title).then_some(&alert.title);
                    let [explanation, fix] = alert_advice(alert, language);
                    let detail = [
                        original.map(String::as_str),
                        alert.detail.as_deref(),
                        explanation,
                        fix,
                    ]
                    .into_iter()
                    .flatten()
                    .collect::<Vec<_>>()
                    .join("\n");
                    if !detail.is_empty() {
                        response.on_hover_text(detail);
                    }
                }
                None => {
                    ui.label(
                        RichText::new(language.t("guiding-no-guiding-alerts")).color(palette.muted),
                    );
                }
            }
        },
    );
}

/// Friendly failure text with a retry action.
fn failure(ui: &mut egui::Ui, state: &GuiderStateDto, context: &Context<'_>) -> Option<Request> {
    if is_active(state.state) || !state.connected {
        return None;
    }
    let error = state.last_error.as_deref()?;
    let alert = state.last_alert.as_ref().filter(|a| a.title == error);
    // The internal driver also stores advisory titles in last_error. A normal
    // stop after successful calibration must not invite a destructive retry.
    if state.state == GuiderStateKind::Stopped
        && alert.is_some_and(|a| a.severity != ferrosky_proto::GuiderAlertSeverity::Critical)
    {
        return None;
    }
    let code = alert.and_then(|a| a.code_name.as_deref());
    let runaway = code == Some("RunawayDetected");
    let calibration = runaway || error.to_ascii_lowercase().contains("calibrat");
    let (headline, advice, retry) = if runaway {
        (
            context.language.t("guiding-runaway-headline"),
            context
                .language
                .t("guiding-check-pier-side-dec-reversal-before"),
            context.language.t("guiding-runaway-recalibrate"),
        )
    } else if code == Some("MountNotResponding") {
        (
            context
                .language
                .t("guiding-mount-did-not-respond-corrections"),
            context
                .language
                .t("guiding-check-tracking-guide-connection-mount"),
            context.language.t("guiding-try-again"),
        )
    } else if calibration {
        (
            context.language.t("guiding-calibration-did-not-finish"),
            context
                .language
                .t("guiding-check-that-mount-connected-tracking"),
            context.language.t("guiding-retry-calibration"),
        )
    } else {
        (
            context.language.t("guiding-stopped-headline"),
            context
                .language
                .t("guiding-check-guide-camera-guide-star-then-try"),
            context.language.t("guiding-try-again"),
        )
    };
    status_text(ui, Severity::Danger, RichText::new(headline).strong());
    ui.label(advice);
    ui.label(
        RichText::new(tr!(
            context.language,
            "guiding-daemon-message",
            error = error
        ))
        .small(),
    );
    ui.add_enabled(
        context.connected && !context.pending,
        egui::Button::new(retry),
    )
    .clicked()
    .then_some(Request::Start {
        force_calibration: calibration,
    })
}

pub(super) fn is_active(state: GuiderStateKind) -> bool {
    !matches!(
        state,
        GuiderStateKind::Disconnected
            | GuiderStateKind::Connecting
            | GuiderStateKind::Stopped
            | GuiderStateKind::Failed
    )
}

pub(super) fn state_label(state: GuiderStateKind, language: Language) -> &'static str {
    match state {
        GuiderStateKind::Disconnected => language.t("guiding-guider-disconnected"),
        GuiderStateKind::Connecting => language.t("guiding-connecting-guider"),
        GuiderStateKind::Stopped => language.t("guiding-guider-ready"),
        GuiderStateKind::Looping => language.t("guiding-looking-guide-stars"),
        GuiderStateKind::Selected => language.t("guiding-guide-star-selected"),
        GuiderStateKind::Calibrating => language.t("guiding-state-calibrating"),
        GuiderStateKind::Guiding => language.t("guiding-state-guiding"),
        GuiderStateKind::LostLock => language.t("guiding-state-lost-lock"),
        GuiderStateKind::Reacquiring => language.t("guiding-reacquiring-guide-star"),
        GuiderStateKind::Paused => language.t("guiding-state-paused"),
        GuiderStateKind::Failed => language.t("guiding-state-failed"),
        GuiderStateKind::Unknown => language.t("guiding-state-unknown"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::{Harness, kittest::Queryable};

    #[test]
    fn failed_settle_report_preserves_the_measurements_and_driver_reason() {
        let report = ferrosky_proto::SettleResultDto {
            success: false,
            error: Some("Ra axis".into()),
            total_frames: 12,
            dropped_frames: 2,
            duration_s: 40.,
        };
        let text = settle_warning(&report, Language::German);
        assert!(text.contains("nicht stabil") && text.contains("2/12") && text.contains("Ra axis"));
    }

    #[test]
    fn alert_titles_preserve_unknown_provider_messages() {
        let mut alert = ferrosky_proto::GuiderAlertDto {
            at: ferrosky_proto::Timestamp::now(),
            severity: ferrosky_proto::GuiderAlertSeverity::Critical,
            code: 301,
            code_name: Some("RunawayDetected".into()),
            title: "Runaway guiding detected".into(),
            explanation: None,
            fix: None,
            detail: Some("Ra axis".into()),
        };
        assert_eq!(alert_title(&alert, Language::English), alert.title);
        assert!(alert_title(&alert, Language::German).contains("gestoppt"));
        alert.code_name = Some("SettleTimeout".into());
        assert_eq!(
            alert_title(&alert, Language::German),
            "Guiding nicht rechtzeitig stabil"
        );
        alert.code_name = Some("OtherProvider".into());
        assert_eq!(alert_title(&alert, Language::German), alert.title);
        alert.code_name = None;
        assert_eq!(alert_title(&alert, Language::German), alert.title);
    }

    #[test]
    fn stopped_after_calibration_advisory_does_not_offer_a_failure_retry() {
        use ferrosky_proto::{GuiderAlertDto, GuiderAlertSeverity, Timestamp};
        let advisory = "Calibration used few steps";
        let state = GuiderStateDto {
            connected: true,
            calibrated: true,
            state: GuiderStateKind::Stopped,
            last_error: Some(advisory.into()),
            last_alert: Some(GuiderAlertDto {
                at: Timestamp::now(),
                severity: GuiderAlertSeverity::Warning,
                code: 210,
                code_name: Some("CalibrationFewSteps".into()),
                title: advisory.into(),
                explanation: None,
                fix: None,
                detail: None,
            }),
            ..Default::default()
        };
        let context = Context {
            language: Language::English,
            theme: Theme::Dark,
            connected: true,
            pending: false,
            advanced: false,
            job: None,
        };
        let mut h = Harness::new_ui_state(
            |ui, state| {
                failure(ui, state, &context);
            },
            state,
        );
        h.run_steps(3);
        assert!(h.query_by_label("Retry calibration").is_none());
        h.state_mut().state = GuiderStateKind::Failed;
        h.state_mut().last_error = Some("Calibration failed".into());
        h.run_steps(3);
        assert!(h.query_by_label("Retry calibration").is_some());
    }

    #[test]
    fn paused_guiding_can_be_resumed_in_both_modes() {
        let state = GuiderStateDto {
            connected: true,
            calibrated: true,
            state: GuiderStateKind::Paused,
            ..GuiderStateDto::default()
        };
        for advanced in [false, true] {
            let context = Context {
                language: Language::English,
                theme: Theme::Day,
                connected: true,
                pending: false,
                advanced,
                job: None,
            };
            let telemetry = Telemetry::default();
            let mut initialize = true;
            let mut harness = Harness::new_ui_state(
                |ui, (request, confirm)| {
                    if std::mem::take(&mut initialize) {
                        Theme::Day.apply(ui.ctx());
                        ui.ctx().request_repaint();
                        return;
                    }
                    if let Some(clicked) =
                        live(ui, Some(&state), &context, &telemetry, confirm, |_| {})
                    {
                        *request = Some(clicked);
                    }
                },
                (None, None),
            );
            harness.run();
            harness.get_by_label("Resume").click();
            harness.run();
            assert!(matches!(harness.state().0, Some(Request::Resume)));
        }
    }

    #[test]
    fn recalibrate_requests_fresh_calibration() {
        let state = GuiderStateDto {
            connected: true,
            calibrated: true,
            state: GuiderStateKind::Stopped,
            ..GuiderStateDto::default()
        };
        let context = Context {
            language: Language::English,
            theme: Theme::Day,
            connected: true,
            pending: false,
            advanced: false,
            job: None,
        };
        let telemetry = Telemetry::default();
        let mut initialize = true;
        let mut harness = Harness::new_ui_state(
            |ui, (request, confirm)| {
                if std::mem::take(&mut initialize) {
                    Theme::Day.apply(ui.ctx());
                    ui.ctx().request_repaint();
                    return;
                }
                if let Some(clicked) = live(ui, Some(&state), &context, &telemetry, confirm, |_| {})
                {
                    *request = Some(clicked);
                }
            },
            (None, None),
        );
        harness.run();
        harness.get_by_label("Recalibrate").click();
        harness.run();
        assert!(harness.state().0.is_none());
        harness.get_by_label("Recalibrate and guide").click();
        harness.run();
        assert!(matches!(
            harness.state().0,
            Some(Request::Start {
                force_calibration: true
            })
        ));
    }
}
