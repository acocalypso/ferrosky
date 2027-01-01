// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Connect the shared workstation frame to the app and daemon.

use super::{App, InterfaceChange, Link, Theme, Update, capture_text};
use crate::shell::{self, Action, Area, Nav, Stop};
use crate::theme::{self, components::Status};
use crate::ui_preferences::Language;
use crate::{guiding_controls, prompts};
use eframe::egui;
use ferrosky_proto::Uuid;

impl App {
    pub(super) fn workstation_frame(&mut self, ctx: &egui::Context, root: &mut egui::Ui) {
        let safety = self.safety();
        self.shell.observe(&safety);
        let shortcuts = shell::shortcuts::Context {
            overlay: egui::Popup::is_any_open(ctx)
                || ctx.memory(|memory| memory.top_modal_layer().is_some())
                || self.prompts.current(self.inline_prompt()).is_some()
                || self.launch.open,
            night: self.theme == Theme::Night,
        };
        for action in shell::shortcuts::read(ctx, &self.shell, &safety, shortcuts) {
            self.shell_action(ctx, action);
        }
        let language = self.interface.language;
        let place = self.link_label();
        let chips = self.chips(&safety);
        if let Some(action) =
            shell::top_bar::show(root, &self.top_bar(&place, &chips, &safety, language))
        {
            self.shell_action(ctx, action);
        }
        let phases = self.phases(&safety);
        if !self.launch.open {
            self.workstation_panels(ctx, root, phases);
        }
        for request in self.prompts.due_requests(self.daemon_ready()) {
            self.run_prompt(ctx, request);
        }
    }

    fn workstation_panels(
        &mut self,
        ctx: &egui::Context,
        root: &mut egui::Ui,
        phases: shell::Phases,
    ) {
        let t = theme::tokens(ctx);
        let language = self.interface.language;
        let narrow =
            self.interface.compact_rail || ctx.content_rect().width() < t.size.rail_collapse_below;
        let width = if narrow {
            t.size.rail_width_collapsed
        } else {
            t.size.rail_width
        };
        let rail = egui::Panel::left("night-rail")
            .exact_size(width)
            .resizable(false)
            .show(root, |ui| {
                let plugins = self.plugin_panels.pages();
                shell::rail::show(ui, self.shell.nav, phases, &plugins, language, narrow)
            });
        if let Some(action) = rail.inner {
            self.shell_action(ctx, action);
        }
        if self.shell.jobs_open {
            let panel = egui::Panel::right("workstation-jobs")
                .default_size(t.size.side_panel_width)
                .max_size(ctx.content_rect().width() / 2.0)
                .show(root, |ui| {
                    shell::jobs_panel::show(
                        ui,
                        self.snapshot.as_ref().map(|s| s.jobs.as_slice()),
                        self.usable(),
                        language,
                    )
                });
            if let Some(action) = panel.inner {
                self.shell_action(ctx, action);
            }
        }
    }

    /// The N.I.N.A. import dialog, opened from the profiles, site and targets screens.
    fn nina_import_overlay(&mut self, ctx: &egui::Context) {
        let language = self.interface.language;
        let connected = self.daemon_ready();
        let Some(request) = self.nina_import.show(ctx, language, connected) else {
            return;
        };
        if let Some(client) = self.client.clone() {
            self.dispatch(ctx, async move {
                Update::NinaImport(request.execute(&client, language).await)
            });
        }
    }

    pub(super) fn workstation_overlays(&mut self, ctx: &egui::Context) {
        self.show_dialogs(ctx);
        let language = self.interface.language;
        let safety = self.safety();
        if let Some(confirmation) = self.shell.confirm {
            if let Some(answer) = shell::stop::confirm(ctx, confirmation, &safety, language) {
                self.shell.confirm = None;
                if answer == shell::stop::Answer::Stop {
                    self.shell_action(
                        ctx,
                        match confirmation {
                            shell::Confirm::One(stop) => Action::Stop(stop),
                            shell::Confirm::All => Action::StopAll,
                        },
                    );
                }
            }
        } else if self.shell.help_open {
            self.shell.help_open = !shell::shortcuts::help(ctx, language);
        } else if self.prompts.current(self.inline_prompt()).is_some() {
            let skip = self.inline_prompt();
            let connected = self.daemon_ready();
            if let Some(request) = self.prompts.show(ctx, language, skip, connected) {
                self.run_prompt(ctx, request);
            }
        } else {
            self.rig_overlays(ctx);
            self.nina_import_overlay(ctx);
        }
        if let Some(message) = self.notice.take() {
            self.shell.toasts.error(message);
        }
        self.shell.toasts.show(ctx, language, 0.0);
    }

    fn top_bar<'a>(
        &'a self,
        place: &'a str,
        chips: &'a shell::chips::Chips,
        safety: &'a shell::Safety,
        language: Language,
    ) -> shell::top_bar::TopBar<'a> {
        let (state, status) = if self.local_job.is_some() {
            (language.t("app-starting"), Status::Running)
        } else if self.connection_error.is_some() {
            (language.t("app-offline"), Status::Offline)
        } else if self.snapshot.is_some() {
            (language.t("app-connected"), Status::Done)
        } else if self.client.is_some() {
            (language.t("app-connecting"), Status::Running)
        } else {
            (language.t("app-choose-connection"), Status::Idle)
        };
        shell::top_bar::TopBar {
            profile: if self.usable() {
                self.equipment.active_profile_name()
            } else {
                None
            },
            place: if self.link == Link::None && self.client.is_none() {
                ""
            } else {
                place
            },
            instances: if self.usable() {
                self.instances.running()
            } else {
                Vec::new()
            },
            state,
            status,
            retry: self.local_job.is_none()
                && self.connection_error.is_some()
                && self.link != Link::None,
            error: self
                .connection_error
                .as_deref()
                .filter(|_| !self.launch.open),
            theme: self.theme,
            language,
            chips,
            safety,
            confirming: self.shell.confirm.is_some(),
            other_version: self.updates.other_version(),
            update: self.updates.newer(),
            load: self
                .interface
                .show_load
                .then(|| self.host_load.line(language))
                .flatten(),
        }
    }

    fn inline_prompt(&self) -> Option<Uuid> {
        if self.shell.nav.area == Area::Calibration && !self.launch.open {
            self.flats.visible_prompt()
        } else {
            None
        }
    }

    pub(super) fn daemon_ready(&self) -> bool {
        self.client.is_some() && self.snapshot.is_some() && self.connection_error.is_none()
    }

    pub(super) fn run_prompt(&self, ctx: &egui::Context, request: prompts::Request) {
        if let Some(client) = self.client.clone() {
            self.dispatch(ctx, async move {
                Update::Prompts(request.execute(&client).await)
            });
        }
    }

    fn safety(&self) -> shell::Safety {
        let mut active = [None, None, None, None];
        let language = self.interface.language;
        if let Some(s) = self.snapshot.as_ref().filter(|_| self.daemon_ready()) {
            let running = |prefix: &str| {
                s.jobs
                    .iter()
                    .any(|j| !j.state.is_terminal() && j.kind.starts_with(prefix))
            };
            let mount_moving = s.devices.mount.state.as_deref() == Some("slewing")
                || s.jobs.iter().any(|job| {
                    !job.state.is_terminal()
                        && matches!(
                            job.kind.as_str(),
                            "mount.slew"
                                | "mount.park"
                                | "mount.unpark"
                                | "mount.home"
                                | "mount.jog"
                                | "mount.flip"
                                | "mount.meridianFlip"
                        )
                });
            let centering = self.active_centering_job().is_some();
            for (stop, running, detail) in [
                (Stop::Exposure, s.imaging.busy, language.t("app-exposing")),
                (
                    Stop::Mount,
                    mount_moving || centering,
                    if centering {
                        language.t("app-centering")
                    } else {
                        language.t("app-moving")
                    },
                ),
                (
                    Stop::Guiding,
                    guiding_controls::is_active(s.guider.state),
                    language.t("app-active"),
                ),
                (
                    Stop::Sequence,
                    running("sequence.run"),
                    language.t("shell-running"),
                ),
            ] {
                if running {
                    active[stop.index()] = Some(detail.to_owned());
                }
            }
        }
        shell::Safety {
            active,
            frames_left: self.frames_remaining(),
        }
    }

    fn phases(&self, safety: &shell::Safety) -> shell::Phases {
        let mut phases = [Status::Idle; Area::PHASES.len()];
        let mut set = |area: Area, status| {
            if let Some(index) = area.phase() {
                phases[index] = status;
            }
        };
        if let Some(snapshot) = &self.snapshot {
            for job in snapshot.jobs.iter().filter(|job| !job.state.is_terminal()) {
                set(shell::jobs_panel::job_area(&job.kind), Status::Running);
            }
            for (stop, area) in [
                (Stop::Exposure, Area::Capture),
                (Stop::Guiding, Area::Guiding),
                (Stop::Sequence, Area::Sequence),
            ] {
                if safety.is_active(stop) {
                    set(area, Status::Running);
                }
            }
        }
        phases
    }

    fn chips(&self, safety: &shell::Safety) -> shell::chips::Chips {
        let language = self.interface.language;
        let prompts = self.prompts.waiting(self.inline_prompt());
        let Some(snapshot) = self.snapshot.as_deref() else {
            return shell::chips::Chips {
                prompts,
                ..Default::default()
            };
        };
        let job = snapshot.jobs.iter().find(|job| {
            // The frames of a sequence belong to its own chip.
            !job.state.is_terminal()
                && job.kind != "sequence.run"
                && !(safety.is_active(Stop::Sequence) && job.kind == "camera.capture")
        });
        shell::chips::Chips {
            prompts,
            fault: super::rig::faulted(&snapshot.devices)
                .map(|kind| (kind, crate::equipment::label(kind, language).to_owned())),
            alert: snapshot.guider.last_alert.as_ref().map(|alert| {
                (
                    alert.severity,
                    guiding_controls::alert_title(alert, language).to_owned(),
                )
            }),
            room: self.host_load.short_of_room(),
            sequence: safety.is_active(Stop::Sequence),
            rms: snapshot
                .guider
                .rms
                .as_ref()
                .filter(|_| safety.is_active(Stop::Guiding))
                .map(|rms| rms.total_arcsec),
            group: snapshot
                .coordination
                .as_ref()
                .and_then(|data| crate::group::chip(data, language)),
            job: job.map(|job| {
                self.capture_job()
                    .filter(|(capture, _)| capture.id == job.id)
                    .map_or_else(
                        || shell::jobs_panel::job_label(&job.kind, language),
                        |(capture, plan)| capture_text(capture, plan, language),
                    )
            }),
        }
    }

    /// Stop everything that runs. The mount gets its stop even when it seems to stand still,
    /// because the last reading can be a moment old.
    fn stop_all(&mut self, ctx: &egui::Context) {
        let language = self.interface.language;
        if !self.daemon_ready() {
            self.shell
                .toasts
                .error(language.t("shell-stop-not-connected"));
            return;
        }
        let safety = self.safety();
        let mount = self
            .snapshot
            .as_ref()
            .is_some_and(|snapshot| snapshot.devices.mount.connected);
        for stop in Stop::ALL {
            if safety.is_active(stop) || (stop == Stop::Mount && mount) {
                self.stop(ctx, stop);
            }
        }
        self.shell.toasts.push(
            theme::components::Severity::Info,
            language.t(if safety.any() {
                "shell-stop-sent"
            } else {
                "shell-stop-nothing-ran"
            }),
        );
    }

    pub(super) fn shell_action(&mut self, ctx: &egui::Context, action: Action) {
        match action {
            Action::Open(area) => {
                self.night.recheck();
                self.shell.nav.area = area;
            }
            Action::Settings(tab) => {
                self.settings_tab = tab;
                self.shell.nav.area = Area::Settings;
            }
            Action::HideFirstSteps => {
                self.apply_interface(ctx, InterfaceChange::HideFirstSteps);
            }
            Action::OpenDevice(kind) => {
                self.rig_state.open_device(kind);
                self.shell.nav.area = Area::Rig;
            }
            Action::OpenGroup => {
                self.rig_state.open_group();
                self.shell.nav.area = Area::Rig;
            }
            Action::Guiding(tab) => {
                self.shell.nav = Nav {
                    area: Area::Guiding,
                    guiding: tab,
                };
            }
            Action::CycleTab(forward) => self.shell.nav.cycle_tab(forward),
            Action::Stop(stop) => self.stop(ctx, stop),
            Action::StopAll => self.stop_all(ctx),
            Action::Confirm(confirm) => self.shell.confirm = Some(confirm),
            Action::ToggleJobs => self.shell.jobs_open = !self.shell.jobs_open,
            Action::ToggleNight => self.apply_interface(ctx, InterfaceChange::ToggleNight),
            Action::Dim(delta) => self.apply_interface(
                ctx,
                InterfaceChange::NightBrightness(
                    (self.interface.night_brightness + delta)
                        .clamp(theme::NIGHT_BRIGHTNESS_MIN, 1.0),
                ),
            ),
            Action::Help => self.shell.help_open = true,
            Action::ShowPrompts => self.prompts.reopen(),
            Action::EndSession => self.session_end.open(),
            Action::OpenObservatory => self.observatory_open.open(),
            Action::Connection if self.launch.open && self.link != Link::None => {
                self.launch.open = false;
            }
            Action::Connection => self.launch.open(self.setup_preferences.auto_connect),
            Action::Instance(port) => self.switch_instance(ctx, port),
            Action::Retry if self.link == Link::Local => self.connect_local(ctx),
            Action::Retry => self.reconnect(ctx),
            Action::Setup => self.setup.open(&self.setup_preferences),
            Action::Diagnostics => self.diagnostics.open_dialog(),
            Action::About => self.diagnostics.open_about(),
            Action::HideUpdate => {
                if let Some(version) = self.updates.news().map(str::to_owned) {
                    self.apply_interface(ctx, InterfaceChange::UpdateSeen(version));
                }
            }
            Action::CancelJob(id) => self.job_cancel(ctx, id),
        }
    }

    fn stop(&mut self, ctx: &egui::Context, stop: Stop) {
        if stop == Stop::Mount
            && let Some(id) = self.active_centering_job()
        {
            self.job_cancel(ctx, id);
            return;
        }
        match stop {
            Stop::Exposure => self.abort_all_frames(ctx),
            Stop::Guiding => self.run_guiding(ctx, guiding_controls::Request::Stop),
            Stop::Mount | Stop::Sequence => {
                if let Some(client) = self.client.clone() {
                    self.run(
                        ctx,
                        async move {
                            if stop == Stop::Mount {
                                client.mount_stop().await.map(|_| ())
                            } else {
                                client.sequencer_stop().await
                            }
                        },
                        Update::Action,
                    );
                }
            }
        }
    }

    /// Whether the daemon runs a sequence.
    pub(super) fn sequence_job_runs(&self) -> bool {
        self.snapshot.as_ref().is_some_and(|snapshot| {
            snapshot
                .jobs
                .iter()
                .any(|job| !job.state.is_terminal() && job.kind == "sequence.run")
        })
    }

    fn active_centering_job(&self) -> Option<ferrosky_proto::Uuid> {
        self.snapshot.as_ref()?.jobs.iter().find_map(|job| {
            (!job.state.is_terminal()
                && matches!(
                    job.kind.as_str(),
                    "observatory.center" | "observatory.center-and-rotate"
                ))
            .then_some(job.id)
        })
    }
}
