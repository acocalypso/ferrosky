// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Native path selection without stopping the workstation event loop.

use crate::i18n::tr;
use crate::theme::components::{Button, Field, FieldWidth};
use crate::ui_preferences::Language;
use eframe::egui;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Folder,
    Program,
    Sequence,
    Nina,
    Plugin,
}

#[derive(Default)]
pub(crate) struct Picker {
    receiver: Option<Receiver<Option<PathBuf>>>,
    failed: bool,
}

impl Picker {
    pub(crate) fn busy(&self) -> bool {
        self.receiver.is_some()
    }

    fn poll(&mut self, value: &mut String) {
        let Some(channel) = &self.receiver else {
            return;
        };
        match channel.try_recv() {
            Ok(Some(path)) => match path.into_os_string().into_string() {
                Ok(selected) => *value = selected,
                Err(_) => self.failed = true,
            },
            Ok(None) => {}
            Err(TryRecvError::Disconnected) => self.failed = true,
            Err(TryRecvError::Empty) => return,
        }
        self.receiver = None;
    }

    pub(crate) fn field(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
        label: &str,
        value: &mut String,
        kind: Kind,
        hint: &str,
    ) {
        self.poll(value);
        ui.push_id(label, |ui| {
            ui.add_enabled_ui(!self.busy(), |ui| {
                // The button stands beside the input, not beside the label above it.
                let row = egui::Layout::left_to_right(egui::Align::Max).with_main_wrap(true);
                ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), 0.0), row, |ui| {
                    let width = if ui.available_width() >= 500.0 {
                        FieldWidth::Wide
                    } else {
                        FieldWidth::Default
                    };
                    Field::new(label).width(width).hint(hint).text(ui, value);
                    let browse = language.t("prompts-browse");
                    let response = ui.add(Button::secondary(browse)).on_hover_text(label);
                    response.widget_info(|| {
                        egui::WidgetInfo::labeled(
                            egui::Role::Button,
                            response.enabled(),
                            tr!(language, "prompts-browse-accessible", field = label),
                        )
                    });
                    if response.clicked() {
                        self.open(ui.ctx().clone(), label.to_owned(), kind, value.clone());
                    }
                });
            });
            if self.busy() {
                ui.spinner();
            }
            if self.failed {
                crate::theme::components::status_text(
                    ui,
                    crate::theme::components::Severity::Danger,
                    language.t("prompts-path-pick-failed"),
                );
            }
        });
    }

    fn open(&mut self, ctx: egui::Context, title: String, kind: Kind, value: String) {
        let (sender, receiver) = mpsc::channel();
        self.receiver = Some(receiver);
        self.failed = false;
        if std::thread::Builder::new()
            .name("path-picker".into())
            .spawn(move || {
                let path = Path::new(value.trim());
                let mut dialog = rfd::FileDialog::new().set_title(title);
                if path.is_absolute()
                    && let Some(parent) = path.ancestors().find(|p| p.is_dir())
                {
                    dialog = dialog.set_directory(parent);
                }
                let picked = match kind {
                    Kind::Folder => dialog.pick_folder(),
                    Kind::Sequence => dialog
                        .add_filter("N.I.N.A.", &["json", "xml", "ninaTargetSet"])
                        .pick_file(),
                    Kind::Nina => dialog
                        .add_filter(
                            "N.I.N.A.",
                            &[
                                "profile",
                                "hrz",
                                "hpts",
                                "txt",
                                "ninaTargetSet",
                                "xml",
                                "csv",
                            ],
                        )
                        .pick_file(),
                    Kind::Plugin => dialog.add_filter("Plugin", &["zip", "gz"]).pick_file(),
                    Kind::Program => {
                        #[cfg(windows)]
                        let dialog = dialog.add_filter("Windows (.exe)", &["exe"]);
                        dialog.pick_file()
                    }
                };
                let _ = sender.send(picked);
                ctx.request_repaint();
            })
            .is_err()
        {
            self.receiver = None;
            self.failed = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cancellation_keeps_typed_path_and_selection_replaces_it() {
        let mut picker = Picker::default();
        let mut value = "original".to_owned();
        for selected in [None, Some(PathBuf::from("München 42.json"))] {
            let (send, receive) = mpsc::channel();
            picker.receiver = Some(receive);
            picker.poll(&mut value);
            assert!(picker.busy());
            assert_eq!(value, "original");
            send.send(selected).unwrap();
            picker.poll(&mut value);
            assert!(!picker.busy());
        }
        assert_eq!(value, "München 42.json");
    }
}
