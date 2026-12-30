// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The top bar: product name and version, a newer version when there is one, the profile and where this window is connected, chips for what runs
//! now, single stops while their action runs, the red light switch and STOP.

use super::chips::{self, Chips};
use super::{Action, Safety, Stop, margin, stop};
use crate::app::SettingsTab;
use crate::i18n::tr;
use crate::theme::components::{Button, Chip, Glyph, Status};
use crate::theme::{self, Theme};
use crate::ui_preferences::Language;
use eframe::egui::{self, RichText, TextStyle};
use ferrosky_proto::instances::LocalInstanceDto;

/// The version of this program.
const VERSION: &str = env!("CARGO_PKG_VERSION");

const PANEL: &str = "ferrosky.top-bar";

/// Stops with a button of their own while they run. Guiding and the sequence have theirs on their
/// pages.
const SINGLE: [Stop; 2] = [Stop::Mount, Stop::Exposure];

/// What the top bar shows.
pub(crate) struct TopBar<'a> {
    /// Where this window is connected ("this computer", a host name).
    pub(crate) place: &'a str,
    /// The running instances on that computer, when there are several.
    pub(crate) instances: Vec<&'a LocalInstanceDto>,
    /// Connection state in words, shown unless `status` is [`Status::Done`].
    pub(crate) state: &'a str,
    /// State of the connection.
    pub(crate) status: Status,
    /// Offer Retry.
    pub(crate) retry: bool,
    /// The last connection error, for the tooltip.
    pub(crate) error: Option<&'a str>,
    /// Current theme.
    pub(crate) theme: Theme,
    /// Loaded profile, omitted while reconnecting.
    pub(crate) profile: Option<&'a str>,
    /// Current language.
    pub(crate) language: Language,
    /// What runs now.
    pub(crate) chips: &'a Chips,
    /// What can be stopped now.
    pub(crate) safety: &'a Safety,
    /// A stop confirmation is open.
    pub(crate) confirming: bool,
    /// Version of the connected Ferrosky, when it is another than that of this program.
    pub(crate) other_version: Option<&'a str>,
    /// A newer version that can be installed.
    pub(crate) update: Option<String>,
    /// Load of the computer, when the user wants to see it.
    pub(crate) load: Option<crate::host_load::Line>,
}

/// Draw the top bar panel (call first in the frame).
pub(crate) fn show(root: &mut egui::Ui, bar: &TopBar<'_>) -> Option<Action> {
    let ctx = &root.ctx().clone();
    let t = theme::tokens(ctx);
    let frame = egui::Frame::new()
        .fill(t.color.surface)
        .stroke(egui::Stroke::new(t.shape.line, t.color.line_subtle))
        .inner_margin(margin(
            t.space.stack,
            // A short window needs the height for the rail.
            if super::rail::short_window(ctx, &t) {
                t.space.inline / 2.0
            } else {
                t.space.inline
            },
        ));
    egui::Panel::top(PANEL)
        .resizable(false)
        .show_separator_line(false)
        .frame(frame)
        .show(root, |ui| {
            ui.horizontal(|ui| {
                let action = left(ui, bar);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    right(ui, bar)
                })
                .inner
                .or(action)
            })
            .inner
        })
        .inner
}

/// Height of the bar: dialogs stay below it, so STOP never covers them.
pub(crate) fn inset(ctx: &egui::Context) -> f32 {
    egui::containers::panel::PanelState::load(ctx, egui::Id::unique(PANEL)).map_or_else(
        || theme::tokens(ctx).size.rail_row,
        |panel| panel.outer_rect.height(),
    )
}

fn left(ui: &mut egui::Ui, bar: &TopBar<'_>) -> Option<Action> {
    let language = bar.language;
    let mut action = None;
    ui.label(
        RichText::new("Ferrosky")
            .text_style(TextStyle::Name(theme::fonts::style::SECTION.into()))
            .strong(),
    );
    let muted = theme::tokens(ui.ctx()).color.ink_muted;
    let version = ui.label(RichText::new(VERSION).color(muted));
    if let Some(other) = bar.other_version {
        version.on_hover_text(tr!(
            language,
            "shell-versions",
            own = VERSION,
            other = other
        ));
    }
    if let Some(new) = &bar.update {
        let name = tr!(language, "platform-update-news", version = new.as_str());
        let button = Button::secondary(new.as_str())
            .glyph(Glyph::Download)
            .accessible_name(name.as_str());
        let hint = format!("{name}\n{}", language.t("shell-click-updates"));
        if ui.add(button).on_hover_text(hint).clicked() {
            action = Some(Action::Settings(SettingsTab::Updates));
        }
    }
    let room = ui.ctx().content_rect().width() / 4.0;
    let place = match bar
        .profile
        .filter(|profile| !named_like_instance(profile, bar))
    {
        Some(profile) => format!("{profile}, {}", bar.place),
        None => bar.place.to_owned(),
    };
    let hint = language.t("shell-click-switch-connection");
    let connection = if bar.status == Status::Done {
        ui.add(Button::quiet(place.as_str()).max_width(room))
    } else {
        let text = if bar.place.is_empty() {
            bar.state.to_owned()
        } else {
            format!("{}, {}", bar.place, bar.state)
        };
        ui.add(
            Chip::new(bar.status, &text)
                .compact_label(bar.state)
                .clickable(true)
                .max_width(room),
        )
    };
    let tooltip = match bar.error {
        Some(error) => format!("{error}\n{hint}"),
        None => format!("{place}\n{hint}"),
    };
    if connection.on_hover_text(tooltip).clicked() {
        action = Some(Action::Connection);
    }
    action = switch(ui, bar).or(action);
    if bar.retry
        && ui
            .add(Button::secondary(language.t("shell-retry")))
            .clicked()
    {
        action = Some(Action::Retry);
    }
    action
}

/// Width of the window from which the switch says that it shows an instance.
const LABELLED: f32 = 1100.0;

/// The first profile of an instance bears its name, which the bar shows already.
fn named_like_instance(profile: &str, bar: &TopBar<'_>) -> bool {
    bar.instances
        .iter()
        .any(|instance| instance.current && instance.name.eq_ignore_ascii_case(profile))
        // Without a switch the place itself begins with the name of the instance.
        || bar
            .place
            .split_once(", ")
            .is_some_and(|(name, _)| name.eq_ignore_ascii_case(profile))
}

/// The instance this window shows, as a menu of the others.
fn switch(ui: &mut egui::Ui, bar: &TopBar<'_>) -> Option<Action> {
    let language = bar.language;
    let current = bar.instances.iter().find(|instance| instance.current)?;
    let width = ui.ctx().content_rect().width();
    let room = width / 6.0;
    let named = tr!(language, "shell-instance", name = current.name.as_str());
    // A narrow bar has room for the name alone.
    let text = if width < LABELLED {
        current.name.as_str()
    } else {
        named.as_str()
    };
    let button = ui
        .add(
            Button::secondary(text)
                .glyph(Glyph::Chevron)
                .accessible_name(named.as_str())
                .max_width(room),
        )
        .on_hover_text(language.t("shell-click-switch-instance"));
    let mut action = None;
    egui::Popup::menu(&button).show(|ui| {
        for instance in &bar.instances {
            let name = instance.name.as_str();
            if ui.selectable_label(instance.current, name).clicked() && !instance.current {
                action = Some(Action::Instance(instance.port));
            }
        }
    });
    action
}

/// Right to left: STOP, the red light, single stops, chips, the load of the computer.
fn right(ui: &mut egui::Ui, bar: &TopBar<'_>) -> Option<Action> {
    let language = bar.language;
    let mut action = stop::button(ui, language, bar.confirming);
    let night = bar.theme == Theme::Night;
    let modifier = super::modifier(ui.ctx(), language);
    let (label, name) = if night {
        ("shell-leave-night", "shell-night-mode-on")
    } else {
        ("shell-night", "shell-night-mode-off")
    };
    if ui
        .add(Button::secondary(language.t(label)).accessible_name(language.t(name)))
        .on_hover_text(tr!(language, "shell-keys-night", modifier = modifier))
        .clicked()
    {
        action = Some(Action::ToggleNight);
    }
    let t = theme::tokens(ui.ctx());
    for stop in SINGLE {
        let Some(detail) = bar.safety.active[stop.index()].as_deref() else {
            continue;
        };
        // The area of the action has the same button, and STOP always fits.
        if ui.available_width() < 2.0 * t.size.stop_width {
            break;
        }
        let label = stop.label(language);
        if ui
            .add(Button::secondary(label).accessible_name(format!("{label}, {detail}")))
            .on_hover_text(tr!(language, "shell-esc-asks-first", detail = detail))
            .clicked()
        {
            action = Some(Action::Stop(stop));
        }
    }
    let action = chips::show(ui, bar.chips, language).or(action);
    if let Some(load) = &bar.load {
        load.show(ui);
    }
    action
}
