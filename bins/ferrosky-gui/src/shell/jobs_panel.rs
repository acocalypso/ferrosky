// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The jobs side panel, toggled from the top bar: every daemon job with its state,
//! progress and a Cancel action.

use super::{Action, Area};
use crate::i18n::tr;
use crate::theme::components::{Button, Severity, TitleLevel, status_text, title};
use crate::theme::{self};
use crate::ui_preferences::Language;
use eframe::egui::{self, RichText};
use ferrosky_proto::{DeviceKindDto, Job, JobState};

/// Words for a daemon job kind in the top bar and the job list.
pub(crate) fn job_label(kind: &str, language: Language) -> String {
    match kind {
        "surveys.download" => language.t("hips-job").to_owned(),
        "surveys.delete" => language.t("hips-delete").to_owned(),
        "plugin.frameStream" => language.t("shell-job-plugin-frames").to_owned(),
        "plugin.install" => language.t("shell-job-plugin-install").to_owned(),
        "plugin.update" => language.t("shell-job-plugin-update").to_owned(),
        "plugin.rollback" => language.t("shell-job-plugin-rollback").to_owned(),
        "update.install" => language.t("shell-job-update-install").to_owned(),
        "plugin.remove" => language.t("shell-job-plugin-remove").to_owned(),
        "camera.capture" => language.t("shell-job-camera-capture").to_owned(),
        "camera.configure" => language.t("shell-job-camera-configure").to_owned(),
        "camera.cooling" => language.t("shell-job-camera-cooling").to_owned(),
        "camera.warming" => language.t("shell-job-camera-warming").to_owned(),
        "mount.slew" | "mount.slewAltAz" => language.t("shell-job-mount-slew").to_owned(),
        "mount.park" => language.t("shell-job-mount-park").to_owned(),
        "mount.unpark" => language.t("shell-job-mount-unpark").to_owned(),
        "mount.home" => language.t("shell-job-mount-home").to_owned(),
        "mount.jog" => language.t("shell-job-mount-jog").to_owned(),
        "mount.flip" | "mount.meridianFlip" => language.t("shell-job-mount-flip").to_owned(),
        "guider.connect" => language.t("shell-job-guider-connect").to_owned(),
        "guider.guide" | "guider.start" => language.t("shell-job-guider-guide").to_owned(),
        "guider.dither" => language.t("shell-job-guider-dither").to_owned(),
        "guider.settle" => language.t("shell-job-guider-settle").to_owned(),
        "guider.stop" => language.t("shell-job-guider-stop").to_owned(),
        "focuser.move" => language.t("shell-job-focuser-move").to_owned(),
        "rotator.move" | "rotator.move-mechanical" => {
            language.t("shell-job-rotator-move").to_owned()
        }
        "autofocus.run" => language.t("shell-job-autofocus-run").to_owned(),
        "platesolve.solve" | "platesolve.capture" | "platesolve.file" | "framing.file" => {
            language.t("shell-job-platesolve-solve").to_owned()
        }
        "device.connect" => language.t("shell-job-device-connect").to_owned(),
        "equipment.switchProfile" => language.t("shell-job-equipment-switch-profile").to_owned(),
        "equipment.connectAll" => language.t("shell-job-equipment-connect-all").to_owned(),
        "equipment.disconnectAll" => language.t("shell-job-equipment-disconnect-all").to_owned(),
        "sequence.run" => language.t("shell-job-sequence").to_owned(),
        "observatory.mount-tilt" => language.t("shell-job-observatory-mount-tilt").to_owned(),
        "observatory.open" => language.t("shell-job-observatory-open").to_owned(),
        "observatory.secure" => language.t("shell-job-observatory-secure").to_owned(),
        "observatory.stop" => language.t("shell-job-observatory-stop").to_owned(),
        "observatory.center" => language.t("shell-job-observatory-center").to_owned(),
        "camera.live-view" => language.t("shell-job-camera-live-view").to_owned(),
        "flats.run" => language.t("shell-job-flats-run").to_owned(),
        "flat-device.acquire" => language.t("shell-job-flat-device-acquire").to_owned(),
        "dome.follow" => language.t("shell-job-dome-follow").to_owned(),
        "dome.shutter.open" => language.t("shell-job-dome-shutter-open").to_owned(),
        "dome.shutter.close" => language.t("shell-job-dome-shutter-close").to_owned(),
        "dome.home" => language.t("shell-job-dome-home").to_owned(),
        "dome.synchronize" => language.t("shell-job-dome-synchronize").to_owned(),
        "device.disconnect" => language.t("shell-job-device-disconnect").to_owned(),
        "device.setup-dialog" => language.t("shell-job-device-setup").to_owned(),
        "camera.reconnect" => language.t("shell-job-camera-reconnect").to_owned(),
        "mount.tracking" => language.t("shell-job-mount-tracking").to_owned(),
        "filterWheel.select" => language.t("shell-job-filter-select").to_owned(),
        "guider.dark-library" => language.t("shell-job-guider-darks").to_owned(),
        "polar.alignment" => language.t("shell-job-polar-alignment").to_owned(),
        "polarAdjuster.calibrate" => language.t("shell-job-polar-adjuster-calibrate").to_owned(),
        "polarAdjuster.connect" => language.t("shell-job-polar-adjuster-connect").to_owned(),
        "polarAdjuster.home" => language.t("shell-job-polar-adjuster-home").to_owned(),
        "polarAdjuster.move" => language.t("shell-job-polar-adjuster-move").to_owned(),
        "observatory.center-and-rotate" => {
            language.t("shell-job-observatory-center-rotate").to_owned()
        }
        "observatory.solve-and-rotate" => {
            language.t("shell-job-observatory-solve-rotate").to_owned()
        }
        "observatory.solve-and-sync" => language.t("shell-job-observatory-solve-sync").to_owned(),
        "platesolve.skyshot.install" => language.t("shell-job-index-install").to_owned(),
        "flat-device.light" | "flat-device.brightness" => {
            language.t("shell-job-flat-device-light").to_owned()
        }
        "switch.set-channel" => language.t("shell-job-switch-set").to_owned(),
        "dome.slew" => language.t("shell-job-dome-slew").to_owned(),
        "dome.park" => language.t("shell-job-dome-park").to_owned(),
        "indi.server" => language.t("shell-job-indi-server").to_owned(),
        "livestack.master" => language.t("shell-job-livestack-master").to_owned(),
        "livestack.save" => language.t("shell-job-livestack-save").to_owned(),
        "notifications.send-report" => language.t("shell-job-notifications-report").to_owned(),
        "notifications.test" => language.t("shell-job-notifications-test").to_owned(),
        "site.sync" => language.t("shell-job-site-sync").to_owned(),
        "landscapes.custom" => language.t("shell-job-landscapes-custom").to_owned(),
        other => tr!(language, "shell-job-other", kind = other),
    }
}

/// The area a job belongs to, for the status strip link.
pub(crate) fn job_area(kind: &str) -> Area {
    match kind.split('.').next().unwrap_or_default() {
        "surveys" | "landscapes" | "framing" => Area::Atlas,
        "camera" | "platesolve" | "livestack" => Area::Capture,
        "observatory" => Area::Targets,
        "mount" | "device" | "equipment" | "dome" | "rotator" | "indi" | "filterWheel"
        | "switch" => Area::Rig,
        "guider" => Area::Guiding,
        "focuser" | "autofocus" => Area::Focus,
        "polar" | "polarAdjuster" => Area::Polar,
        "sequence" => Area::Sequence,
        "flats" | "flat-device" => Area::Calibration,
        "plugin" | "update" | "notifications" | "site" => Area::Settings,
        _ => Area::Tonight,
    }
}

/// The device slot a job works on, from its resources or its kind.
pub(crate) fn job_device(job: &Job) -> Option<DeviceKindDto> {
    DeviceKindDto::ALL
        .into_iter()
        .find(|kind| {
            job.resources.iter().any(|resource| {
                resource.strip_suffix("Cooler").unwrap_or(resource) == kind.json_name()
            })
        })
        .or_else(|| match job.kind.split('.').next().unwrap_or_default() {
            "mount" => Some(DeviceKindDto::Mount),
            "dome" => Some(DeviceKindDto::Dome),
            "rotator" => Some(DeviceKindDto::Rotator),
            _ => None,
        })
}

/// Words for a job state.
pub(crate) fn job_state(state: JobState, language: Language) -> &'static str {
    match state {
        JobState::Queued => language.t("shell-queued"),
        JobState::Running => language.t("shell-running-2"),
        JobState::Succeeded => language.t("shell-succeeded"),
        JobState::Failed => language.t("shell-failed-2"),
        JobState::Cancelled => language.t("shell-cancelled"),
    }
}

/// The panel body; `can_cancel` enables the Cancel actions.
pub(crate) fn show(
    ui: &mut egui::Ui,
    jobs: Option<&[Job]>,
    can_cancel: bool,
    language: Language,
) -> Option<Action> {
    let t = theme::tokens(ui.ctx());
    let mut action = None;
    ui.horizontal(|ui| {
        title(ui, TitleLevel::Section, language.t("shell-jobs"));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
            if ui.add(Button::quiet(language.t("shell-close"))).clicked() {
                action = Some(Action::ToggleJobs);
            }
        });
    });
    let Some(jobs) = jobs else {
        ui.label(RichText::new(language.t("shell-not-connected")).color(t.color.ink_muted));
        return action;
    };
    if jobs.is_empty() {
        ui.label(RichText::new(language.t("shell-no-jobs")).color(t.color.ink_muted));
    }
    egui::ScrollArea::vertical()
        .id_salt("ferrosky.jobs")
        .show(ui, |ui| {
            for job in jobs {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(job_label(&job.kind, language)).strong())
                        .on_hover_text(&job.kind);
                    ui.label(
                        RichText::new(job_state(job.state, language)).color(t.color.ink_muted),
                    );
                    let active = !job.state.is_terminal();
                    if let Some(fraction) = job.progress.fraction.filter(|_| active) {
                        ui.label(format!("{:.0} %", fraction.clamp(0.0, 1.0) * 100.0));
                    }
                    if job_area(&job.kind) == Area::Rig
                        && ui
                            .add(Button::quiet(language.t("shell-show-in-rig")))
                            .clicked()
                    {
                        action = Some(
                            job_device(job).map_or(Action::Open(Area::Rig), Action::OpenDevice),
                        );
                    } else if job_area(&job.kind) != Area::Rig && active {
                        let area = job_area(&job.kind);
                        if ui
                            .add(Button::quiet(tr!(
                                language,
                                "shell-open-area",
                                area = area.label(language)
                            )))
                            .clicked()
                        {
                            action = Some(Action::Open(area));
                        }
                    }
                    if active
                        && ui
                            .add_enabled(can_cancel, Button::secondary(language.t("common-cancel")))
                            .clicked()
                    {
                        action = Some(Action::CancelJob(job.id));
                    }
                });
                if let Some(progress) = job.progress.fraction
                    && !job.state.is_terminal()
                {
                    #[allow(clippy::cast_possible_truncation)]
                    let progress = progress as f32;
                    crate::theme::components::progress_thin(ui, progress, None);
                }
                if job.state == JobState::Failed
                    && let Some(error) = &job.error
                {
                    status_text(
                        ui,
                        Severity::Danger,
                        crate::i18n::problem_text_in(error, language),
                    );
                }
                ui.add_space(t.space.stack);
            }
        });
    action
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::{Harness, kittest::Queryable};

    /// Every job kind the daemon starts. Add new kinds here and to [`job_label`].
    const KINDS: [&str; 79] = [
        "autofocus.run",
        "camera.capture",
        "camera.configure",
        "camera.cooling",
        "camera.live-view",
        "camera.reconnect",
        "camera.warming",
        "device.connect",
        "device.disconnect",
        "device.setup-dialog",
        "dome.follow",
        "dome.home",
        "dome.park",
        "dome.shutter.close",
        "dome.shutter.open",
        "dome.slew",
        "dome.synchronize",
        "equipment.connectAll",
        "equipment.disconnectAll",
        "equipment.switchProfile",
        "filterWheel.select",
        "flat-device.acquire",
        "flat-device.brightness",
        "flat-device.light",
        "flats.run",
        "focuser.move",
        "framing.file",
        "guider.connect",
        "guider.dark-library",
        "guider.dither",
        "guider.guide",
        "guider.settle",
        "guider.start",
        "guider.stop",
        "indi.server",
        "landscapes.custom",
        "livestack.master",
        "livestack.save",
        "mount.flip",
        "mount.home",
        "mount.jog",
        "mount.meridianFlip",
        "mount.park",
        "mount.slew",
        "mount.slewAltAz",
        "mount.tracking",
        "mount.unpark",
        "notifications.send-report",
        "notifications.test",
        "observatory.center",
        "observatory.center-and-rotate",
        "observatory.mount-tilt",
        "observatory.open",
        "observatory.secure",
        "observatory.solve-and-rotate",
        "observatory.solve-and-sync",
        "observatory.stop",
        "platesolve.capture",
        "platesolve.file",
        "platesolve.skyshot.install",
        "platesolve.solve",
        "plugin.frameStream",
        "plugin.install",
        "plugin.remove",
        "plugin.rollback",
        "plugin.update",
        "polar.alignment",
        "polarAdjuster.calibrate",
        "polarAdjuster.connect",
        "polarAdjuster.home",
        "polarAdjuster.move",
        "rotator.move",
        "rotator.move-mechanical",
        "sequence.run",
        "site.sync",
        "surveys.delete",
        "surveys.download",
        "switch.set-channel",
        "update.install",
    ];

    fn job(kind: &str, state: JobState, fraction: Option<f64>) -> Job {
        Job {
            id: ferrosky_proto::Uuid::now_v7(),
            kind: kind.into(),
            state,
            progress: ferrosky_proto::JobProgress {
                fraction,
                ..Default::default()
            },
            resources: Vec::new(),
            created_at: serde_json::from_value("2026-12-20T20:00:00Z".into()).unwrap(),
            started_at: None,
            finished_at: None,
            result: None,
            error: None,
        }
    }

    /// The kinds the daemon crates name where they start a job.
    fn started(directory: &std::path::Path, kinds: &mut Vec<String>) {
        for entry in std::fs::read_dir(directory).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                if path.file_name().is_some_and(|name| name != "tests") {
                    started(&path, kinds);
                }
                continue;
            }
            if path.extension().is_none_or(|extension| extension != "rs") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            let code = text.split("#[cfg(test)]").next().unwrap();
            for (at, call) in code.match_indices("run_job(") {
                let Some(rest) = code[at + call.len()..].trim_start().strip_prefix('"') else {
                    continue;
                };
                let kind = rest.split('"').next().unwrap();
                if !kind.starts_with('/') {
                    kinds.push(kind.to_owned());
                }
            }
        }
    }

    #[test]
    fn the_list_of_jobs_is_the_daemons() {
        let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates");
        let mut found = Vec::new();
        for name in ["app", "api"] {
            started(&crates.join(name).join("src"), &mut found);
        }
        assert!(found.len() > 20, "{found:?}");
        found.retain(|kind| !KINDS.contains(&kind.as_str()));
        assert!(found.is_empty(), "add to KINDS: {found:?}");
    }

    #[test]
    fn every_daemon_job_has_words_in_both_languages() {
        for kind in KINDS {
            for language in [Language::English, Language::German] {
                assert!(!job_label(kind, language).contains(kind), "{kind}");
            }
        }
    }

    #[test]
    fn jobs_show_progress_failure_reason_area_link_and_respect_the_cancel_scope() {
        let mut failed = job("focuser.move", JobState::Failed, None);
        failed.error = Some(
            serde_json::from_value(serde_json::json!({
                "type": "about:blank", "title": "Device error", "status": 502,
                "code": "driver-error", "detail": "Focuser stalled", "instance": null
            }))
            .unwrap(),
        );
        let running = job("sequence.run", JobState::Running, Some(0.42));
        let id = running.id;
        let jobs = [
            running,
            failed,
            job("mount.park", JobState::Succeeded, None),
        ];
        for can_cancel in [false, true] {
            let mut actions = Vec::new();
            let mut initialize = true;
            {
                let mut harness = Harness::builder().with_size([320., 550.]).build_ui(|ui| {
                    if std::mem::take(&mut initialize) {
                        theme::Theme::Dark.apply(ui.ctx());
                        ui.ctx().request_repaint();
                        return;
                    }
                    actions.extend(show(ui, Some(&jobs), can_cancel, Language::English));
                });
                harness.run_steps(3);
                harness.get_by_label("42 %");
                harness.get_by_label_contains("Focuser stalled");
                harness.get_by_label("Open Sequence").click();
                harness.run_steps(2);
                // Finished jobs offer no Cancel, so there is exactly one.
                harness.get_by_label("Cancel").click();
                harness.run_steps(2);
            }
            assert!(
                actions
                    .iter()
                    .any(|action| matches!(action, Action::Open(Area::Sequence)))
            );
            assert_eq!(
                actions
                    .iter()
                    .any(|action| matches!(action, Action::CancelJob(job) if *job == id)),
                can_cancel
            );
        }
    }
}
