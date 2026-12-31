// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The connector row at the top of every device page: the device chooser, Rescan, Driver setup
//! and one power action that changes in place (Connect, Cancel connecting, Disconnect). One
//! implementation serves all twelve device kinds.

use crate::i18n::tr;
use crate::theme::components::{Button, ChoiceGroup, ChoiceItem, Field, Glyph};
use crate::ui_preferences::Language;
use eframe::egui;
use ferrosky_proto::{DeviceDescriptorDto, Uuid};
use std::collections::BTreeMap;

/// What the connector needs to know about the device slot.
pub(crate) struct Input<'a> {
    /// Devices found by the last scan; `None` while the first scan runs.
    pub(crate) choices: Option<&'a [DeviceDescriptorDto]>,
    /// Fixed choices (id and name) of a kind without a scan, such as the guider.
    pub(crate) fixed: Option<&'a [(String, &'a str)]>,
    /// The device id the profile has saved for this slot.
    pub(crate) saved: Option<&'a str>,
    /// The slot is connected.
    pub(crate) connected: bool,
    /// The name of the connected device, shown when the scan does not list it.
    pub(crate) connected_name: Option<&'a str>,
    /// A `device.connect` job for the slot, or a Connect all that has reached it, is running.
    pub(crate) connecting: Option<Uuid>,
    /// A rescan is running.
    pub(crate) rescanning: bool,
    /// Another request of the equipment panel is running.
    pub(crate) busy: bool,
}

/// What the user asked for.
pub(crate) enum Action {
    /// Connect the chosen device.
    Connect(String),
    /// Cancel the connect job.
    Cancel(Uuid),
    /// Disconnect the slot.
    Disconnect,
    /// Scan again.
    Rescan,
    /// Open the native driver setup dialog of the chosen device.
    Setup(String),
}

/// What the connector did this frame.
#[derive(Default)]
pub(crate) struct Output {
    /// A button was pressed.
    pub(crate) action: Option<Action>,
    /// "No device" was chosen: clear the slot's saved device.
    pub(crate) cleared: bool,
}

/// The id of a device that is chosen but not in the scan.
fn missing<'a>(input: &'a Input<'_>, selected: Option<&'a str>) -> Option<&'a str> {
    let id = selected.or(input.saved)?;
    let listed = match (input.choices, input.fixed) {
        (Some(choices), _) => choices.iter().any(|choice| choice.id == id),
        (None, Some(fixed)) => fixed.iter().any(|(fixed, _)| fixed == id),
        (None, None) => true,
    };
    (!listed && !input.connected).then_some(id)
}

/// The labels of the devices that nothing has confirmed yet, by id.
fn uncertain_labels<'a>(input: &Input<'a>, language: Language) -> BTreeMap<&'a str, String> {
    input
        .choices
        .into_iter()
        .flatten()
        .filter(|choice| choice.unverified)
        .map(|choice| {
            let label = crate::equipment::device_label(choice, language);
            (choice.id.as_str(), label)
        })
        .collect()
}

/// The text below the chooser. `uncertain`: nothing has confirmed the chosen device.
fn help(input: &Input<'_>, uncertain: bool) -> Option<&'static str> {
    if input.connecting.is_some() {
        Some("equipment-connecting-help")
    } else if input.connected {
        Some("equipment-disconnect-to-change")
    } else if input.choices.is_some_and(<[DeviceDescriptorDto]>::is_empty) && input.fixed.is_none()
    {
        Some("equipment-no-devices-found")
    } else if uncertain {
        Some("equipment-maybe-help")
    } else if input.choices.is_none() && input.fixed.is_none() {
        Some("equipment-searching")
    } else {
        None
    }
}

/// Draw the chooser and the buttons.
pub(crate) fn show(
    ui: &mut egui::Ui,
    selected: &mut Option<String>,
    input: &Input<'_>,
    language: Language,
) -> Output {
    let mut output = Output::default();
    let locked = input.connected || input.connecting.is_some();
    // Owned labels first: the groups borrow them.
    let not_found = missing(input, selected.as_deref())
        .map(|id| tr!(language, "equipment-not-found", name = id));
    let claimed = claimed_labels(input, language);
    let maybe = uncertain_labels(input, language);
    let live = connected_but_unlisted(input, selected.as_deref());
    let mut groups = vec![ChoiceGroup {
        heading: None,
        items: {
            let mut items = vec![ChoiceItem {
                value: None,
                label: language.t("equipment-no-device"),
                unavailable: None,
            }];
            if let Some(id) = &live {
                items.push(ChoiceItem {
                    value: Some(id.clone()),
                    label: input.connected_name.unwrap_or(id),
                    unavailable: None,
                });
            }
            if let (Some(label), Some(id)) = (&not_found, selected.as_deref().or(input.saved)) {
                items.push(ChoiceItem {
                    value: Some(id.to_owned()),
                    label,
                    unavailable: None,
                });
            }
            items
        },
    }];
    if let Some(fixed) = input.fixed {
        groups.push(ChoiceGroup {
            heading: None,
            items: fixed
                .iter()
                .map(|(id, name)| ChoiceItem {
                    value: Some(id.clone()),
                    label: name,
                    unavailable: None,
                })
                .collect(),
        });
    }
    if let Some(choices) = input.choices {
        let mut by_backend = BTreeMap::<&str, Vec<&DeviceDescriptorDto>>::new();
        for choice in choices {
            by_backend
                .entry(choice.backend.as_str())
                .or_default()
                .push(choice);
        }
        for (backend, items) in by_backend {
            groups.push(ChoiceGroup {
                heading: Some(backend_label(backend, language)),
                items: items
                    .into_iter()
                    .map(|choice| ChoiceItem {
                        value: Some(choice.id.clone()),
                        label: maybe
                            .get(choice.id.as_str())
                            .unwrap_or(&choice.display_name),
                        unavailable: claimed.get(choice.id.as_str()).map(String::as_str),
                    })
                    .collect(),
            });
        }
    }
    let before = selected.clone();
    let mut field = Field::new(language.t("equipment-device"))
        .hint(language.t("equipment-no-device"))
        .read_only(locked || input.busy);
    let uncertain = selected.as_deref().is_some_and(|id| maybe.contains_key(id));
    if let Some(help) = help(input, uncertain) {
        field = field.help(language.t(help));
    }
    field.choice_grouped(ui, selected, &groups);
    if *selected != before && selected.is_none() {
        output.cleared = true;
    }
    let chosen = selected
        .as_deref()
        .and_then(|id| input.choices?.iter().find(|choice| choice.id == id));
    let claimed_now = chosen.is_some_and(|choice| choice.claimed_by.is_some());
    let row = Row {
        input,
        chosen,
        has_selection: selected.is_some(),
        locked,
        claimed: claimed_now,
    };
    output.action = buttons(ui, &row, selected.as_deref(), language);
    output
}

/// The id of the connected device when neither the scan nor the fixed choices list it.
fn connected_but_unlisted(input: &Input<'_>, selected: Option<&str>) -> Option<String> {
    input
        .connected
        .then(|| selected.or(input.saved).map(str::to_owned))
        .flatten()
        .filter(|id| {
            !input
                .choices
                .into_iter()
                .flatten()
                .any(|choice| choice.id == id.as_str())
                && !input
                    .fixed
                    .into_iter()
                    .flatten()
                    .any(|(fixed, _)| fixed == id)
        })
}

/// What the buttons row needs.
struct Row<'a> {
    input: &'a Input<'a>,
    chosen: Option<&'a DeviceDescriptorDto>,
    has_selection: bool,
    locked: bool,
    claimed: bool,
}

/// The labels of devices another instance uses.
fn claimed_labels<'a>(input: &'a Input<'a>, language: Language) -> BTreeMap<&'a str, String> {
    input
        .choices
        .into_iter()
        .flatten()
        .filter_map(|choice| {
            choice.claimed_by.as_ref().map(|owner| {
                (
                    choice.id.as_str(),
                    tr!(
                        language,
                        "equipment-in-use-by",
                        instance = owner.instance.as_str()
                    ),
                )
            })
        })
        .collect()
}

/// Rescan, Driver setup and the one power action. `selected` is the chosen device id.
fn buttons(
    ui: &mut egui::Ui,
    row: &Row<'_>,
    selected: Option<&str>,
    language: Language,
) -> Option<Action> {
    let Row {
        input,
        chosen,
        has_selection,
        locked,
        claimed,
    } = *row;
    let mut action = None;
    let action = &mut action;
    ui.horizontal_wrapped(|ui| {
        if input.fixed.is_none()
            && ui
                .add_enabled(
                    !locked && !input.busy,
                    Button::quiet(language.t("equipment-rescan"))
                        .loading(input.rescanning)
                        .accessible_name(language.t("equipment-rescan")),
                )
                .clicked()
        {
            *action = Some(Action::Rescan);
        }
        if let Some(choice) = chosen
            && choice.has_setup_dialog
            && ui
                .add_enabled(
                    !locked && !input.busy,
                    Button::secondary(language.t("equipment-driver-setup")),
                )
                .clicked()
        {
            *action = Some(Action::Setup(choice.id.clone()));
        }
        if input.connected {
            if ui
                .add_enabled(
                    !input.busy,
                    Button::secondary(language.t("equipment-disconnect")),
                )
                .clicked()
            {
                *action = Some(Action::Disconnect);
            }
        } else if let Some(job) = input.connecting {
            if ui
                .add(
                    Button::secondary(language.t("equipment-cancel-connecting"))
                        .glyph(Glyph::Running),
                )
                .clicked()
            {
                *action = Some(Action::Cancel(job));
            }
        } else if ui
            .add_enabled(
                has_selection && !claimed && !input.busy,
                Button::primary(language.t("equipment-connect")),
            )
            .clicked()
            && let Some(id) = selected.map(str::to_owned)
        {
            *action = Some(Action::Connect(id));
        }
    });
    action.take()
}

/// The heading of a backend group.
pub(crate) fn backend_label(backend: &str, language: Language) -> &str {
    match backend {
        "ascom" => "ASCOM",
        "alpaca" => "ASCOM Alpaca",
        "indi" => "INDI",
        "onstep" => "OnStep",
        "sim" => language.t("equipment-backend-simulator"),
        _ => backend,
    }
}
