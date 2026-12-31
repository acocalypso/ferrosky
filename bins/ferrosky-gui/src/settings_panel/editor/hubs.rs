// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Combined devices: several safety monitors, weather stations or switch boxes as one device.

use super::{Edit, Editor, Entry, Lines, Look, choose, labelled};
use crate::i18n::tr;
use crate::theme::{
    self,
    components::{Button, FieldWidth, Severity, status_text},
};
use crate::ui_preferences::Language;
use eframe::egui;
use ferrosky_proto::{DeviceDescriptorDto, DeviceKindDto as Kind};
use serde_json::{Value, json};

const POINTER: &str = "/hubs";

/// The kinds that can be combined, as the profile stores them.
pub(crate) const KINDS: [(Kind, &str, &str, &str); 3] = [
    (
        Kind::SafetyMonitor,
        "safetyMonitor",
        "safety",
        "profile-hub-safety",
    ),
    (Kind::Weather, "weather", "weather", "profile-hub-weather"),
    (Kind::Switch, "switch", "switch", "profile-hub-switch"),
];

/// The values of a weather station and the message ids of their names.
const SENSORS: [(&str, &str); 13] = [
    ("cloudCover", "profile-sensor-cloud-cover"),
    ("rainRate", "profile-sensor-rain-rate"),
    ("temperature", "profile-sensor-temperature"),
    ("humidity", "profile-sensor-humidity"),
    ("dewPoint", "profile-sensor-dew-point"),
    ("pressure", "profile-sensor-pressure"),
    ("windSpeed", "profile-sensor-wind-speed"),
    ("windGust", "profile-sensor-wind-gust"),
    ("windDirection", "profile-sensor-wind-direction"),
    ("skyTemperature", "profile-sensor-sky-temperature"),
    ("skyBrightness", "profile-sensor-sky-brightness"),
    ("skyQuality", "profile-sensor-sky-quality"),
    ("starFwhm", "profile-sensor-star-fwhm"),
];

/// The devices that can be combined.
#[derive(Default)]
pub(crate) enum Known {
    /// No page needed them yet.
    #[default]
    Unwanted,
    /// Search for them.
    Wanted,
    /// The search runs.
    Searching,
    /// What was found, with the kind of each device.
    Found(Vec<(Kind, DeviceDescriptorDto)>),
}

impl Known {
    fn of(&self, kind: Kind) -> impl Iterator<Item = &DeviceDescriptorDto> {
        let found = match self {
            Known::Found(devices) => devices.as_slice(),
            _ => &[],
        };
        found
            .iter()
            .filter(move |(of, device)| *of == kind && !device.id.starts_with("hub:"))
            .map(|(_, device)| device)
    }

    /// The name of a device, or its id while it is not found.
    fn name(&self, kind: Kind, id: &str) -> String {
        self.of(kind)
            .find(|device| device.id == id)
            .map_or_else(|| id.to_owned(), |device| device.display_name.clone())
    }
}

fn members(hub: &Value) -> Vec<String> {
    hub["members"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|id| id.as_str().map(str::to_owned))
        .collect()
}

/// Take a member out, with the rules that were made for it.
fn remove_member(hub: &mut Value, id: &str) {
    let left: Vec<String> = members(hub).into_iter().filter(|it| it != id).collect();
    if hub["minSafe"]
        .as_u64()
        .is_some_and(|min| min > left.len() as u64)
        && let Some(hub) = hub.as_object_mut()
    {
        hub.remove("minSafe");
    }
    if let Some(sources) = hub.get_mut("sensorSources").and_then(Value::as_object_mut) {
        sources.retain(|_, source| source != id);
    }
    hub["members"] = json!(left);
}

/// A new combined device around its first member.
fn new_hub(hubs: &[Value], kind: &str, prefix: &str, name: &str, member: &str) -> Value {
    // One number more than there are entries is always free.
    let id = (1..=hubs.len() + 1)
        .map(|number| format!("{prefix}-{number}"))
        .find(|id| !hubs.iter().any(|hub| hub["id"] == id.as_str()))
        .unwrap_or_default();
    json!({"id": id, "name": name, "kind": kind, "members": [member]})
}

impl Editor {
    /// The combined devices with their members and rules.
    pub(super) fn hubs(
        &mut self,
        ui: &mut egui::Ui,
        help: Option<&str>,
        language: Language,
    ) -> Option<Edit> {
        if matches!(self.known, Known::Unwanted) {
            self.known = Known::Wanted;
        }
        let mut hubs = self
            .document
            .pointer(POINTER)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let space = theme::space(ui);
        let mut changed = false;
        if let Some(help) = help {
            ui.label(help);
        }
        let mut removed = None;
        for (index, hub) in hubs.iter_mut().enumerate() {
            ui.add_space(space.inline);
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.push_id(egui::Id::unique(("hub", index)), |ui| {
                    changed |= self.hub(ui, index, hub, language);
                    let remove =
                        Button::quiet(language.t("profile-hub-remove")).accessible_name(tr!(
                            language,
                            "profile-hub-remove-named",
                            name = hub["name"].as_str().unwrap_or("")
                        ));
                    if ui.add(remove).clicked() {
                        removed = Some(index);
                    }
                });
            });
        }
        if let Some(index) = removed {
            hubs.remove(index);
            self.drafts.retain(|at, _| !at.starts_with("/hubs/"));
            self.errors.retain(|at, _| !at.starts_with("/hubs/"));
            changed = true;
        }
        ui.add_space(space.stack);
        if let Some(hub) = self.add_hub(ui, &hubs, language) {
            hubs.push(hub);
            changed = true;
        }
        changed.then(|| Edit {
            pointer: POINTER.to_owned(),
            value: hubs.into(),
        })
    }

    /// One combined device. Whether it changed.
    fn hub(
        &mut self,
        ui: &mut egui::Ui,
        index: usize,
        hub: &mut Value,
        language: Language,
    ) -> bool {
        let mut changed = false;
        let (kind, _, _, title) = KINDS
            .into_iter()
            .find(|(_, stored, _, _)| hub["kind"] == *stored)
            .unwrap_or(KINDS[0]);
        ui.strong(language.t(title));
        let text = json!({"type": "string", "minLength": 1});
        let entry = Entry {
            definition: &text,
            clears: false,
            lines: Lines::One,
        };
        let look = Look {
            width: FieldWidth::Default,
            ..Look::default()
        };
        let at = format!("{POINTER}/{index}/name");
        let name = labelled(ui, language.t("profile-hub-name"), None, |ui, label| {
            self.text(ui, &at, entry, look, label, language)
        });
        if let Some(name) = name {
            hub["name"] = name;
            changed = true;
        }
        if let Some(error) = self.errors.get(&at) {
            status_text(ui, Severity::Danger, error);
        }
        let own = members(hub);
        ui.label(language.t("profile-hub-members"));
        let mut drop = None;
        let mut raise = None;
        for (place, id) in own.iter().enumerate() {
            let name = self.known.name(kind, id);
            ui.horizontal_wrapped(|ui| {
                ui.label(format!("{}. {name}", place + 1));
                let button = |text: &'static str, label: String| {
                    Button::quiet(language.t(text)).accessible_name(label)
                };
                let up = tr!(language, "profile-hub-up-named", name = name.as_str());
                let remove = tr!(
                    language,
                    "profile-hub-member-remove-named",
                    name = name.as_str()
                );
                // Only for weather does the order decide: the first one with a value counts.
                if kind == Kind::Weather
                    && place > 0
                    && ui.add(button("profile-hub-up", up)).clicked()
                {
                    raise = Some(place);
                }
                if own.len() > 1
                    && ui
                        .add(button("profile-hub-member-remove", remove))
                        .clicked()
                {
                    drop = Some(id.clone());
                }
            });
        }
        if let Some(place) = raise {
            let mut own = own.clone();
            own.swap(place - 1, place);
            hub["members"] = json!(own);
            changed = true;
        }
        if let Some(id) = drop {
            remove_member(hub, &id);
            changed = true;
        }
        if let Some(id) = self.pick(ui, kind, &own, "profile-hub-member-add", language) {
            let mut own = members(hub);
            own.push(id);
            hub["members"] = json!(own);
            changed = true;
        }
        changed
            | match kind {
                Kind::SafetyMonitor => safe_rule(ui, hub, language),
                Kind::Weather => self.sources(ui, hub, language),
                _ => false,
            }
    }

    /// Where each value of a combined weather station comes from. Whether that changed.
    fn sources(&self, ui: &mut egui::Ui, hub: &mut Value, language: Language) -> bool {
        let own = members(hub);
        ui.small(language.t("profile-hub-weather-rule"));
        // One station leaves nothing to choose.
        if own.len() < 2 {
            return false;
        }
        let names: Vec<String> = own
            .iter()
            .map(|id| self.known.name(Kind::Weather, id))
            .collect();
        let mut options = vec![(Value::Null, language.t("profile-hub-source-first"))];
        options.extend(
            own.iter()
                .zip(&names)
                .map(|(id, name)| (Value::from(id.as_str()), name.as_str())),
        );
        let mut changed = false;
        egui::CollapsingHeader::new(language.t("profile-hub-sources"))
            .id_salt("sources")
            .show_unindented(ui, |ui| {
                for (sensor, name) in SENSORS {
                    let current = hub["sensorSources"][sensor].clone();
                    let chosen = labelled(ui, language.t(name), None, |ui, label| {
                        choose(ui, sensor, &options, &current, label)
                    });
                    let Some(chosen) = chosen else { continue };
                    let sources = &mut hub["sensorSources"];
                    if !sources.is_object() {
                        *sources = json!({});
                    }
                    if let Some(sources) = sources.as_object_mut() {
                        if chosen.is_null() {
                            sources.remove(sensor);
                        } else {
                            sources.insert(sensor.to_owned(), chosen);
                        }
                    }
                    changed = true;
                }
            });
        // Reading a value that is not there leaves a null behind.
        if let Some(hub) = hub.as_object_mut()
            && hub.get("sensorSources").is_some_and(|sources| {
                sources.is_null() || sources.as_object().is_some_and(serde_json::Map::is_empty)
            })
        {
            hub.remove("sensorSources");
        }
        changed
    }

    /// The found devices of `kind` that `own` lacks, as one list. The id of the chosen one.
    fn pick(
        &self,
        ui: &mut egui::Ui,
        kind: Kind,
        own: &[String],
        label: &'static str,
        language: Language,
    ) -> Option<String> {
        let options: Vec<(Value, &str)> = self
            .known
            .of(kind)
            .filter(|device| !own.contains(&device.id))
            .map(|device| {
                (
                    Value::from(device.id.as_str()),
                    device.display_name.as_str(),
                )
            })
            .collect();
        if options.is_empty() {
            let searching = !matches!(self.known, Known::Found(_));
            ui.horizontal(|ui| {
                if searching {
                    ui.spinner();
                }
                ui.weak(language.t(if searching {
                    "profile-hub-searching"
                } else {
                    "profile-hub-none-found"
                }));
            });
            return None;
        }
        labelled(ui, language.t(label), None, |ui, id| {
            choose(ui, label, &options, &Value::Null, id)
        })
        .and_then(|id| id.as_str().map(str::to_owned))
    }

    /// The rows that make a new combined device: its first member decides the kind.
    fn add_hub(&mut self, ui: &mut egui::Ui, hubs: &[Value], language: Language) -> Option<Value> {
        ui.strong(language.t("profile-hub-new-title"));
        let mut added = None;
        for (kind, stored, prefix, title) in KINDS {
            // Kinds without any device to combine stay away.
            if self.known.of(kind).next().is_none() {
                continue;
            }
            ui.push_id(egui::Id::unique(stored), |ui| {
                if let Some(member) = self.pick(ui, kind, &[], title, language) {
                    let name = tr!(language, "profile-hub-new", number = hubs.len() + 1);
                    added = Some(new_hub(hubs, stored, prefix, &name, &member));
                }
            });
        }
        let found = matches!(self.known, Known::Found(_));
        if found
            && KINDS
                .iter()
                .all(|kind| self.known.of(kind.0).next().is_none())
        {
            ui.weak(language.t("profile-hub-nothing-found"));
        }
        ui.horizontal(|ui| {
            let again = Button::quiet(language.t("profile-hub-search"));
            if ui.add_enabled(found, again).clicked() {
                self.known = Known::Wanted;
            }
            if !found {
                ui.spinner();
                ui.weak(language.t("profile-hub-searching"));
            }
        });
        added
    }
}

/// How many members of a safety monitor must be safe. Whether that changed.
fn safe_rule(ui: &mut egui::Ui, hub: &mut Value, language: Language) -> bool {
    let count = members(hub).len() as u64;
    let current = hub.get("minSafe").cloned().unwrap_or_default();
    if count < 2 && current.is_null() {
        return false;
    }
    let names: Vec<(Value, String)> = (1..=count)
        .filter(|number| *number < count || current == *number)
        .map(|number| {
            let text = tr!(
                language,
                "profile-hub-safe-some",
                number = number,
                count = count
            );
            (number.into(), text)
        })
        .collect();
    let mut options = vec![(Value::Null, language.t("profile-hub-safe-all"))];
    options.extend(
        names
            .iter()
            .map(|(value, name)| (value.clone(), name.as_str())),
    );
    let chosen = labelled(
        ui,
        language.t("profile-hub-safe-when"),
        Some(language.t("profile-hub-safe-help")),
        |ui, label| choose(ui, "minSafe", &options, &current, label),
    );
    let (Some(chosen), Some(hub)) = (chosen, hub.as_object_mut()) else {
        return false;
    };
    if chosen.is_null() {
        hub.remove("minSafe");
    } else {
        hub.insert("minSafe".to_owned(), chosen);
    }
    true
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    pub(crate) fn device(id: &str, name: &str) -> DeviceDescriptorDto {
        serde_json::from_value(
            json!({"id": id, "kind": "weather", "backend": "sim", "name": name,
            "displayName": name, "hasSetupDialog": false, "supportedActions": []}),
        )
        .unwrap()
    }

    #[test]
    fn a_member_leaves_with_its_rules() {
        let mut hub = json!({"id": "w", "kind": "weather", "members": ["a", "b"], "minSafe": 2,
            "sensorSources": {"humidity": "a", "temperature": "b"}});
        remove_member(&mut hub, "a");
        assert_eq!(
            hub,
            json!({"id": "w", "kind": "weather", "members": ["b"],
                "sensorSources": {"temperature": "b"}})
        );
    }

    #[test]
    fn a_new_hub_gets_a_free_id() {
        let first = new_hub(&[], "weather", "weather", "Sky", "a");
        assert_eq!(first["id"], "weather-1");
        let second = new_hub(&[first], "weather", "weather", "Sky", "a");
        assert_eq!(second["id"], "weather-2");
        assert_eq!(second["members"], json!(["a"]));
    }

    #[test]
    fn every_sensor_of_the_profile_has_a_name() {
        let mut names: Vec<_> = SENSORS.iter().map(|(name, _)| *name).collect();
        names.sort_unstable();
        assert_eq!(names, ferrosky_profile::settings::WEATHER_SENSORS);
    }
}
