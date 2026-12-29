// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Workstation setup and persistent launcher preferences.

use crate::i18n::tr;
use crate::theme::components::{Button, Dialog, DialogSize, dialog_actions};
use crate::ui_preferences::Language;
use crate::ui_preferences::Mode as InterfaceMode;
use eframe::egui;
use ferrosky_app::config::PathsConfig;
use ferrosky_app::paths::{Roots, atomic_write};
use ferrosky_client::Client;
use ferrosky_proto::{ProfileSummary, Uuid};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::io;
use std::path::{Path, PathBuf};

/// Whether startup starts the bundled daemon or attaches to a remote one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum Mode {
    #[default]
    Desktop,
    Remote,
}

/// Saved choices. Authentication credentials live in the connection store.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct Preferences {
    /// The last connection choice.
    pub(super) mode: Mode,
    pub(super) data_dir: Option<PathBuf>,
    pub(super) remote_address: String,
    pub(super) simulator: bool,
    pub(super) initial_mode: InterfaceMode,
    /// Start with the last choice instead of the connection screen. Files written before the
    /// connection screen existed always started with their saved mode.
    #[serde(default = "legacy_auto_connect")]
    pub(super) auto_connect: bool,
    /// Recently used remote addresses, newest first.
    pub(super) recent: Vec<String>,
}

fn legacy_auto_connect() -> bool {
    true
}

fn file() -> PathBuf {
    Roots::resolve(None, &PathsConfig::default(), false)
        .config
        .join("workstation.json")
}

impl Preferences {
    pub(super) fn load() -> io::Result<Option<Self>> {
        match std::fs::read(file()) {
            Ok(data) => serde_json::from_slice(&data)
                .map(Some)
                .map_err(io::Error::other),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub(super) fn save(&self) -> io::Result<()> {
        atomic_write(
            &file(),
            &serde_json::to_vec_pretty(self).map_err(io::Error::other)?,
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Site {
    latitude: f64,
    longitude: f64,
    elevation: f64,
}

impl Site {
    /// The site of the active profile; `None` when it cannot be read.
    pub(super) async fn load(client: &Client) -> Option<Self> {
        let site = client.site().await.ok()?;
        let number = |key: &str| site.get(key).and_then(serde_json::Value::as_f64);
        Some(Self {
            latitude: number("latitudeDeg")?,
            longitude: number("longitudeDeg")?,
            elevation: number("elevationM").unwrap_or(0.0),
        })
    }
}

/// An explicit setup submission.
pub(super) struct Request {
    preferences: Preferences,
    profile: Option<Uuid>,
    site: Option<Site>,
    language: Language,
}

impl Request {
    pub(super) async fn execute(self, client: Option<Client>) -> Result<Preferences, String> {
        let Self {
            preferences,
            profile,
            site,
            language,
        } = self;
        if let Some(client) = client
            && (profile.is_some() || site.is_some())
        {
            let profile_id = match profile {
                Some(id) => id,
                None => {
                    client
                        .active_profile()
                        .await
                        .map_err(|error| crate::i18n::client_error_text(&error))?
                        .id
                }
            };
            if let Some(site) = site {
                let patch = json!({"site": {
                    "latitudeDeg": site.latitude,
                    "longitudeDeg": site.longitude,
                    "elevationM": site.elevation,
                }});
                client
                    .patch_profile_settings(profile_id, &patch)
                    .await
                    .map_err(|error| crate::i18n::client_error_text(&error))?;
            }
            if profile.is_some() {
                client
                    .activate_profile(profile_id)
                    .await
                    .map_err(|error| crate::i18n::client_error_text(&error))?;
            }
        }
        tokio::task::spawn_blocking(move || {
            // The connection choice may have changed while the dialog was open; keep it.
            let mut current = Preferences::load()
                .map_err(|error| tr!(language, "setup-read-failed", error = error.to_string()))?
                .unwrap_or_else(|| preferences.clone());
            current.data_dir = preferences.data_dir;
            current.simulator = preferences.simulator;
            current.initial_mode = preferences.initial_mode;
            current
                .save()
                .map_err(|error| tr!(language, "setup-save-failed", error = error.to_string()))?;
            Ok(current)
        })
        .await
        .map_err(|error| error.to_string())?
    }
}

/// First-run and workstation settings dialog.
#[derive(Default)]
pub(super) struct Panel {
    open: bool,
    pending: bool,
    preferences: Preferences,
    directory: String,
    picker: crate::path_picker::Picker,
    profile: Option<Uuid>,
    site: Option<Site>,
    /// The site of the active profile, where the coordinates start.
    current: Option<Site>,
    /// The site was asked for since the dialog opened.
    asked: bool,
    error: Option<String>,
}

impl Panel {
    pub(super) fn open(&mut self, preferences: &Preferences) {
        self.picker = crate::path_picker::Picker::default();
        self.preferences = preferences.clone();
        self.directory = preferences
            .data_dir
            .as_deref()
            .map_or_else(String::new, |path| path.to_string_lossy().into_owned());
        self.profile = None;
        self.site = None;
        self.current = None;
        self.asked = false;
        self.error = None;
        self.open = true;
    }

    /// Whether the open dialog needs the site of the profile now.
    pub(super) fn wants_site(&mut self, ready: bool) -> bool {
        let wants = self.open && ready && !self.asked;
        self.asked |= wants;
        wants
    }

    pub(super) fn set_current_site(&mut self, site: Option<Site>) {
        self.current = site;
    }

    pub(super) fn apply(&mut self, result: Result<Preferences, String>) -> Option<Preferences> {
        self.pending = false;
        match result {
            Ok(preferences) => {
                self.open = false;
                Some(preferences)
            }
            Err(error) => {
                self.error = Some(error);
                None
            }
        }
    }

    fn request(&mut self, language: Language) -> Result<Request, String> {
        let directory = self.directory.trim();
        self.preferences.data_dir = if directory.is_empty() {
            None
        } else {
            if !Path::new(directory).is_absolute() {
                return Err(language.t("setup-enter-absolute-data-directory").into());
            }
            Some(PathBuf::from(directory))
        };
        self.pending = true;
        Ok(Request {
            preferences: self.preferences.clone(),
            profile: self.profile,
            site: self.site,
            language,
        })
    }

    /// `local` is whether this window uses the daemon on this computer.
    pub(super) fn show(
        &mut self,
        ctx: &egui::Context,
        language: Language,
        profiles: &[ProfileSummary],
        ready: bool,
        local: bool,
    ) -> Option<Request> {
        if !self.open {
            return None;
        }
        let dialog = Dialog::new(
            "setup-form",
            DialogSize::Medium,
            language.t("setup-set-up-ferrosky"),
        )
        .show(ctx, |ui, first| {
            Dialog::scroll_body(ui, |ui| {
                ui.add_enabled_ui(!self.pending, |ui| {
                    self.form(ui, language, profiles, ready, local);
                });
            });
            ui.add_enabled_ui(!self.pending && !self.picker.busy(), |ui| {
                dialog_actions(
                    ui,
                    Button::primary(language.t("setup-save-setup")),
                    Button::secondary(language.t("shell-close")),
                    first,
                )
            })
            .inner
        });
        if dialog.inner.commit.clicked() {
            match self.request(language) {
                Ok(request) => return Some(request),
                Err(error) => self.error = Some(error),
            }
        } else if !self.pending && (dialog.close_requested || dialog.inner.safe.clicked()) {
            self.open = false;
        }
        None
    }

    fn form(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
        profiles: &[ProfileSummary],
        ready: bool,
        local: bool,
    ) {
        ui.horizontal_wrapped(|ui| {
            ui.label(language.t("setup-initial-mode"));
            ui.selectable_value(
                &mut self.preferences.initial_mode,
                InterfaceMode::Simple,
                language.t("setup-mode-simple"),
            );
            ui.selectable_value(
                &mut self.preferences.initial_mode,
                InterfaceMode::Advanced,
                language.t("setup-mode-advanced"),
            );
        });
        ui.separator();
        ui.strong(language.t("setup-local-heading"));
        self.picker.field(
            ui,
            language,
            language.t("setup-data-directory"),
            &mut self.directory,
            crate::path_picker::Kind::Folder,
            language.t("setup-data-directory-default"),
        );
        ui.checkbox(
            &mut self.preferences.simulator,
            language.t("setup-simulators"),
        );
        ui.weak(language.t("setup-local-next-start"));
        ui.separator();
        if !local {
            ui.weak(language.t("setup-remote-applies"));
        }
        ui.add_enabled_ui(ready, |ui| self.site_and_profile(ui, profiles, language));
        if let Some(error) = &self.error {
            crate::theme::components::status_text(
                ui,
                crate::theme::components::Severity::Danger,
                error.as_str(),
            );
        }
    }

    fn site_and_profile(
        &mut self,
        ui: &mut egui::Ui,
        profiles: &[ProfileSummary],
        language: Language,
    ) {
        let name = profiles
            .iter()
            .find(|profile| Some(profile.id) == self.profile)
            .map_or(language.t("setup-keep-profile"), |profile| {
                profile.name.as_str()
            });
        let list = egui::ComboBox::from_id_salt("setup-profile")
            .selected_text(name)
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut self.profile, None, language.t("setup-keep-profile"));
                for profile in profiles {
                    ui.selectable_value(&mut self.profile, Some(profile.id), &profile.name);
                }
            });
        crate::theme::components::named(list.response, language.t("equipment-profile"));
        let mut locations = self.site.is_some();
        // Without the stored coordinates the fields would start at 0 and overwrite them.
        if ui
            .add_enabled(
                self.current.is_some(),
                egui::Checkbox::new(&mut locations, language.t("setup-set-site")),
            )
            .changed()
        {
            self.site = self.current.filter(|_| locations);
        }
        if let Some(site) = &mut self.site {
            ui.add(
                crate::theme::components::number_drag(&mut site.latitude)
                    .range(-90.0..=90.0)
                    .speed(0.1)
                    .prefix(format!("{} ", language.t("setup-latitude")))
                    .suffix("°"),
            );
            ui.add(
                crate::theme::components::number_drag(&mut site.longitude)
                    .range(-180.0..=180.0)
                    .speed(0.1)
                    .prefix(format!("{} ", language.t("setup-longitude")))
                    .suffix("°"),
            );
            ui.add(
                crate::theme::components::number_drag(&mut site.elevation)
                    .range(-500.0..=10_000.0)
                    .prefix(format!("{} ", language.t("setup-elevation")))
                    .suffix(" m"),
            );
        }
        ui.weak(language.t("setup-devices-in-rig"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::{Harness, kittest::Queryable as _};

    #[test]
    fn the_coordinates_start_with_those_of_the_profile() {
        let language = Language::English;
        let stored = Site {
            latitude: 48.1,
            longitude: 11.6,
            elevation: 520.0,
        };
        let mut panel = Panel::default();
        panel.open(&Preferences::default());
        assert!(panel.wants_site(true) && !panel.wants_site(true));
        let mut h = Harness::builder()
            .with_size(egui::vec2(480.0, 400.0))
            .build_ui_state(
                move |ui, panel: &mut Panel| {
                    crate::theme::Theme::default().apply(ui.ctx());
                    panel.site_and_profile(ui, &[], language);
                },
                panel,
            );
        h.run_steps(4);
        // Not known yet: a click must not write 0, 0.
        h.get_by_label(language.t("setup-set-site")).click();
        h.run_steps(4);
        assert_eq!(h.state().site, None);
        h.state_mut().set_current_site(Some(stored));
        h.run_steps(2);
        h.get_by_label(language.t("setup-set-site")).click();
        h.run_steps(4);
        assert_eq!(h.state().site, Some(stored));
    }
}
