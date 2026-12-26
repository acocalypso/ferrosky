// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Local appearance choices and the display mode for each equipment profile.

use crate::theme::{Density, Theme};
use ferrosky_app::config::PathsConfig;
use ferrosky_app::paths::{Roots, atomic_write};
use ferrosky_proto::{DeviceKindDto, Uuid};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io;
use std::path::Path;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum Mode {
    #[default]
    Simple,
    Advanced,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum Language {
    #[default]
    English,
    German,
}

#[allow(
    clippy::struct_excessive_bools,
    reason = "independent choices of the user"
)]
#[derive(Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct Preferences {
    pub(super) theme: Theme,
    pub(super) language: Language,
    /// Red night brightness factor (`theme::NIGHT_BRIGHTNESS_MIN..=1.0`).
    pub(super) night_brightness: f32,
    /// Control size; `Auto` means large controls in Night.
    pub(super) density: Density,
    /// Keep the navigation narrow even when the window has room for labels.
    pub(super) compact_rail: bool,
    /// Leave the full width for the image until the tools are requested.
    pub(super) hide_inspector: bool,
    /// Turn every animation off.
    pub(super) reduce_motion: bool,
    /// Show the load of the computer that runs Ferrosky in the top bar.
    pub(super) show_load: bool,
    /// Theme to return to when Night is toggled off.
    pub(super) day_theme: Theme,
    /// The device the Rig page shows, so it reopens where the user left it.
    pub(super) rig_device: Option<DeviceKindDto>,
    /// The first-steps list on Tonight was closed by the user.
    pub(super) hide_first_steps: bool,
    /// The new version whose note on Tonight was closed.
    pub(super) update_seen: Option<String>,
    /// The survey behind the atlas; none means the default.
    pub(super) atlas_survey: Option<String>,
    /// Index of the mount jog rate preset (`devices::dpad::RATES`).
    pub(super) jog_rate: usize,
    profiles: BTreeMap<Uuid, Mode>,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            theme: Theme::default(),
            language: Language::default(),
            night_brightness: 1.0,
            density: Density::Auto,
            compact_rail: false,
            hide_inspector: false,
            reduce_motion: false,
            show_load: false,
            day_theme: Theme::default(),
            rig_device: None,
            hide_first_steps: false,
            update_seen: None,
            atlas_survey: None,
            jog_rate: crate::devices::DEFAULT_JOG_RATE,
            profiles: BTreeMap::new(),
        }
    }
}

#[derive(Clone)]
pub(super) enum Change {
    Theme(Theme),
    Language(Language),
    NightBrightness(f32),
    Density(Density),
    CompactRail(bool),
    HideInspector(bool),
    HideFirstSteps,
    UpdateSeen(String),
    /// The survey behind the atlas.
    AtlasSurvey(String),
    ReduceMotion(bool),
    ShowLoad(bool),
    /// Switch to Night, or back to the theme used before it.
    ToggleNight,
    ProfileMode(Uuid, Mode),
    /// The device the Rig page shows.
    RigDevice(DeviceKindDto),
    /// The mount jog rate preset.
    JogRate(usize),
}

impl Preferences {
    pub(super) fn load() -> io::Result<Self> {
        let config = Roots::resolve(None, &PathsConfig::default(), false).config;
        Self::read(&config.join("interface.json"))
    }

    fn read(path: &Path) -> io::Result<Self> {
        match std::fs::read(path) {
            Ok(data) => serde_json::from_slice(&data).map_err(io::Error::other),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error),
        }
    }

    pub(super) fn mode(&self, active_profile: Option<Uuid>, default: Mode) -> Mode {
        active_profile
            .and_then(|id| self.profiles.get(&id).copied())
            .unwrap_or(default)
    }

    pub(super) fn apply(&mut self, change: Change) {
        match change {
            Change::Theme(theme) => {
                if theme != Theme::Night {
                    self.day_theme = theme;
                }
                self.theme = theme;
            }
            Change::ToggleNight => {
                self.theme = if self.theme == Theme::Night {
                    self.day_theme
                } else {
                    self.day_theme = self.theme;
                    Theme::Night
                };
            }
            Change::HideFirstSteps => self.hide_first_steps = true,
            Change::UpdateSeen(version) => self.update_seen = Some(version),
            Change::AtlasSurvey(id) => self.atlas_survey = Some(id),
            Change::HideInspector(value) => self.hide_inspector = value,
            Change::CompactRail(value) => self.compact_rail = value,
            Change::Density(density) => self.density = density,
            Change::ReduceMotion(reduce) => self.reduce_motion = reduce,
            Change::ShowLoad(value) => self.show_load = value,
            Change::Language(language) => self.language = language,
            Change::NightBrightness(value) => self.night_brightness = value,
            Change::ProfileMode(id, mode) => {
                self.profiles.insert(id, mode);
            }
            Change::RigDevice(kind) => self.rig_device = Some(kind),
            Change::JogRate(rate) => self.jog_rate = rate,
        }
    }

    /// Merge one choice under a file lock so a second GUI can save its own choices.
    pub(super) fn save(change: Change) -> io::Result<()> {
        let config = Roots::resolve(None, &PathsConfig::default(), false).config;
        std::fs::create_dir_all(&config)?;
        let file = config.join("interface.json");
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(config.join("interface.lock"))?;
        lock.lock()?;
        let mut current = Self::read(&file)?;
        current.apply(change);
        atomic_write(
            &file,
            &serde_json::to_vec_pretty(&current).map_err(io::Error::other)?,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn night_toggle_returns_to_the_previous_theme() {
        let mut preferences = Preferences::default();
        preferences.apply(Change::Theme(Theme::Day));
        preferences.apply(Change::ToggleNight);
        assert_eq!(preferences.theme, Theme::Night);
        preferences.apply(Change::ToggleNight);
        assert_eq!(preferences.theme, Theme::Day);
        preferences.apply(Change::Theme(Theme::Night));
        preferences.apply(Change::ToggleNight);
        assert_eq!(preferences.theme, Theme::Day);
    }

    #[test]
    fn old_files_load_with_new_defaults() {
        let preferences: Preferences =
            serde_json::from_str(r#"{"theme":"night","language":"german","nightBrightness":0.5}"#)
                .expect("parse");
        assert_eq!(preferences.theme, Theme::Night);
        assert_eq!(preferences.density, Density::Auto);
        assert!(!preferences.reduce_motion);
        assert!(!preferences.hide_inspector && !preferences.compact_rail);
        let mut preferences = preferences;
        preferences.apply(Change::Density(Density::Field));
        preferences.apply(Change::ReduceMotion(true));
        preferences.apply(Change::HideInspector(true));
        preferences.apply(Change::CompactRail(true));
        let json = serde_json::to_string(&preferences).expect("serialise");
        let restored: Preferences = serde_json::from_str(&json).expect("round trip");
        assert!(restored.hide_inspector && restored.compact_rail);
        assert!(json.contains(r#""density":"field""#) && json.contains(r#""reduceMotion":true"#));
    }
}
