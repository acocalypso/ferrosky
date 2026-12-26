// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Moving from N.I.N.A.: one dialog for profiles, horizon files and target lists. It shows
//! what a file would change before anything is written.

use std::path::Path;

use eframe::egui;
use ferrosky_client::Client;
use ferrosky_nina_import::files::{
    ImportKind, ImportLine, ImportOutcome, ImportPreview, ImportRequest, LineStatus, MAX_FILE_BYTES,
};

use crate::i18n::tr;
use crate::path_picker::{Kind, Picker};
use crate::theme::{
    self,
    components::{
        Banner, Button, Dialog, DialogSize, Field, FieldWidth, Severity, TitleLevel, title,
    },
};
use crate::ui_preferences::Language;

/// Message id prefixes of the stable ids in the preview.
pub(crate) const FIELD_PREFIX: &str = "import-field-";
pub(crate) const REASON_PREFIX: &str = "import-reason-";
pub(crate) const DEVICE_PREFIX: &str = "import-device-";

fn open_id() -> egui::Id {
    egui::Id::unique("ferrosky.nina-import.open")
}

/// Ask for the dialog from any screen; the app opens it in the same frame.
pub(crate) fn request_open(ctx: &egui::Context) {
    ctx.data_mut(|data| data.insert_temp(open_id(), true));
}

/// Work for the daemon.
pub(crate) enum Request {
    Preview(String),
    Apply(Box<ImportRequest>),
}

/// Its result.
pub(crate) enum Update {
    Previewed(Result<(Box<ImportRequest>, Box<ImportPreview>), String>),
    Applied(Result<ImportOutcome, String>),
}

/// Read a chosen file; old N.I.N.A. files may be UTF-16.
async fn read_file(path: &str, language: Language) -> Result<(String, String), String> {
    let path = Path::new(path.trim().trim_matches('"'));
    let unreadable =
        |error: std::io::Error| tr!(language, "import-read-failed", error = error.to_string());
    let length = tokio::fs::metadata(path).await.map_err(unreadable)?.len();
    if length > MAX_FILE_BYTES as u64 {
        return Err(language.t("error-nina-import-too-large").to_owned());
    }
    let bytes = tokio::fs::read(path).await.map_err(unreadable)?;
    let content = match bytes.as_slice() {
        [0xff, 0xfe, rest @ ..] => utf16(rest, u16::from_le_bytes),
        [0xfe, 0xff, rest @ ..] => utf16(rest, u16::from_be_bytes),
        _ => String::from_utf8(bytes).ok(),
    }
    .ok_or_else(|| language.t("error-nina-import-unreadable").to_owned())?;
    let name = path
        .file_name()
        .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
    Ok((name, content))
}

fn utf16(bytes: &[u8], unit: fn([u8; 2]) -> u16) -> Option<String> {
    char::decode_utf16(bytes.as_chunks::<2>().0.iter().map(|pair| unit(*pair)))
        .collect::<Result<_, _>>()
        .ok()
}

impl Request {
    pub(crate) async fn execute(self, client: &Client, language: Language) -> Update {
        let text = |error: &ferrosky_client::ClientError| crate::i18n::client_error_text(error);
        match self {
            Self::Preview(path) => Update::Previewed(
                async {
                    let (file_name, content) = read_file(&path, language).await?;
                    let request = ImportRequest {
                        file_name,
                        content,
                        ..ImportRequest::default()
                    };
                    let preview = client
                        .nina_import_preview(&request)
                        .await
                        .map_err(|e| text(&e))?;
                    Ok((Box::new(request), Box::new(preview)))
                }
                .await,
            ),
            Self::Apply(request) => Update::Applied(
                client
                    .nina_import_apply(&request)
                    .await
                    .map_err(|e| text(&e)),
            ),
        }
    }
}

/// State of the dialog.
#[derive(Default)]
pub(crate) struct Import {
    open: bool,
    path: String,
    picker: Picker,
    busy: bool,
    loaded: Option<(Box<ImportRequest>, Box<ImportPreview>)>,
    profile_name: String,
    overwrite: bool,
    outcome: Option<ImportOutcome>,
    error: Option<String>,
}

impl Import {
    fn forget_file(&mut self) {
        self.loaded = None;
        self.outcome = None;
        self.error = None;
        self.overwrite = false;
        self.profile_name.clear();
    }

    pub(crate) fn apply_update(&mut self, update: Update) {
        self.busy = false;
        match update {
            Update::Previewed(Ok((request, preview))) => {
                self.profile_name = preview.profile_name.clone().unwrap_or_default();
                self.loaded = Some((request, preview));
                self.error = None;
            }
            Update::Applied(Ok(outcome)) => {
                self.loaded = None;
                self.outcome = Some(outcome);
                self.error = None;
            }
            Update::Previewed(Err(error)) | Update::Applied(Err(error)) => self.error = Some(error),
        }
    }

    /// Whether applying would change anything.
    fn changes(&self) -> bool {
        self.loaded.as_ref().is_some_and(|(_, preview)| {
            preview.lines.iter().any(|line| match line.status {
                LineStatus::Take => true,
                LineStatus::Replace | LineStatus::Keep => self.overwrite,
                LineStatus::Skip => false,
            })
        })
    }

    pub(crate) fn show(
        &mut self,
        ctx: &egui::Context,
        language: Language,
        connected: bool,
    ) -> Option<Request> {
        if ctx
            .data_mut(|data| data.remove_temp::<bool>(open_id()))
            .is_some()
        {
            self.open = true;
            // An answer that a reconnect has dropped must not leave the dialog waiting.
            self.busy = false;
            self.forget_file();
        }
        if !self.open {
            return None;
        }
        let mut close = false;
        let response = Dialog::new("nina-import", DialogSize::Large, language.t("import-title"))
            .show(ctx, |ui, first| {
                let mut request = Dialog::scroll_body(ui, |ui| self.body(ui, language, connected));
                ui.horizontal_wrapped(|ui| {
                    if self.loaded.is_some() {
                        let apply = ui.add_enabled(
                            connected && !self.busy && self.changes(),
                            Button::primary(language.t("import-apply")),
                        );
                        if apply.clicked()
                            && let Some((file, _)) = &self.loaded
                        {
                            self.busy = true;
                            let mut file = file.clone();
                            file.overwrite = self.overwrite;
                            file.profile_name = Some(self.profile_name.clone());
                            request = Some(Request::Apply(file));
                        }
                    }
                    let button = ui.add(Button::secondary(language.t("import-close")));
                    if first {
                        button.request_focus();
                    }
                    close = button.clicked();
                });
                request
            });
        if close || response.close_requested {
            self.open = false;
            self.forget_file();
        }
        response.inner
    }

    fn body(&mut self, ui: &mut egui::Ui, language: Language, connected: bool) -> Option<Request> {
        let mut request = None;
        // Once a preview is shown it needs the room, above all in a small window.
        if self.loaded.is_none() {
            ui.label(language.t("import-intro"));
        }
        let before = self.path.clone();
        ui.add_enabled_ui(!self.busy, |ui| {
            self.picker.field(
                ui,
                language,
                language.t("import-file"),
                &mut self.path,
                Kind::Nina,
                language.t("import-file-hint"),
            );
        });
        if before != self.path {
            self.forget_file();
        }
        if self.loaded.is_none() || self.busy {
            ui.horizontal(|ui| {
                let ready =
                    connected && !self.busy && !self.picker.busy() && !self.path.trim().is_empty();
                if ui
                    .add_enabled(ready, Button::secondary(language.t("import-preview")))
                    .clicked()
                {
                    self.forget_file();
                    self.busy = true;
                    request = Some(Request::Preview(self.path.clone()));
                }
                if self.busy {
                    ui.spinner();
                    ui.label(language.t("import-working"));
                }
            });
        }
        if !connected {
            Banner::new(Severity::Warning, language.t("import-offline")).show(ui);
        }
        if let Some(error) = &self.error {
            Banner::new(Severity::Danger, error).show(ui);
        }
        if let Some(outcome) = &self.outcome {
            Banner::new(Severity::Success, &outcome_text(outcome, language)).show(ui);
        }
        self.preview(ui, language);
        request
    }

    fn preview(&mut self, ui: &mut egui::Ui, language: Language) {
        let Some((_, preview)) = &self.loaded else {
            return;
        };
        ui.add_space(theme::tokens(ui.ctx()).space.stack);
        let kind = match preview.kind {
            ImportKind::Profile => language.t("import-kind-profile"),
            ImportKind::Horizon => language.t("import-kind-horizon"),
            ImportKind::Targets => language.t("import-kind-targets"),
        };
        title(ui, TitleLevel::Section, kind);
        if preview.kind == ImportKind::Profile {
            Field::new(language.t("import-profile-name"))
                .width(FieldWidth::Wide)
                .text(ui, &mut self.profile_name);
        }
        if preview
            .lines
            .iter()
            .any(|line| matches!(line.status, LineStatus::Replace | LineStatus::Keep))
        {
            ui.checkbox(&mut self.overwrite, language.t("import-overwrite"));
        }
        let overwrite = self.overwrite;
        let group = move |line: &ImportLine| match line.status {
            LineStatus::Take => 0,
            LineStatus::Replace | LineStatus::Keep if overwrite => 1,
            LineStatus::Replace | LineStatus::Keep => 2,
            LineStatus::Skip => 3,
        };
        for (index, heading) in [
            language.t("import-group-taken"),
            language.t("import-group-replaced"),
            language.t("import-group-kept"),
            language.t("import-group-skipped"),
        ]
        .into_iter()
        .enumerate()
        {
            let mut lines = preview
                .lines
                .iter()
                .filter(|line| group(line) == index && line.field != "profileName")
                .peekable();
            if lines.peek().is_none() {
                continue;
            }
            ui.add_space(theme::tokens(ui.ctx()).space.stack);
            title(ui, TitleLevel::Section, heading);
            for line in lines {
                row(ui, language, line);
            }
        }
        if preview.sequence.is_some() {
            ui.add_space(theme::tokens(ui.ctx()).space.stack);
            Banner::new(Severity::Info, language.t("import-sequence-hint")).show(ui);
        }
    }
}

/// The message of a stable id, or the id itself for one this program does not know.
fn text(language: Language, prefix: &str, key: &str) -> String {
    language.t_dynamic(prefix, key).unwrap_or(key).to_owned()
}

/// The text of one preview line.
pub(crate) fn line_text(language: Language, line: &ImportLine) -> String {
    let field = text(language, FIELD_PREFIX, &line.field);
    let name = line.name.as_deref().map(|name| {
        if line.field == "device" {
            text(language, DEVICE_PREFIX, name)
        } else {
            name.to_owned()
        }
    });
    let value = match line.value.as_str() {
        "true" => language.t("import-value-yes"),
        "false" => language.t("import-value-no"),
        value => value,
    };
    let label = name.map_or(field.clone(), |name| format!("{field} {name}"));
    if value.is_empty() {
        label
    } else {
        format!("{label}: {value}")
    }
}

fn row(ui: &mut egui::Ui, language: Language, line: &ImportLine) {
    ui.label(line_text(language, line));
    if let Some(reason) = &line.reason {
        ui.indent("reason", |ui| {
            ui.weak(text(language, REASON_PREFIX, reason));
        });
    }
}

fn outcome_text(outcome: &ImportOutcome, language: Language) -> String {
    match (&outcome.profile_name, outcome.kind) {
        (Some(name), _) => tr!(
            language,
            "import-done-profile",
            name = name.as_str(),
            flats = i64::from(outcome.added)
        ),
        (None, kind) => {
            let what = match kind {
                ImportKind::Horizon => language.t("import-kind-horizon"),
                _ => language.t("import-kind-targets"),
            };
            tr!(
                language,
                "import-done",
                what = what,
                added = i64::from(outcome.added),
                replaced = i64::from(outcome.replaced),
                kept = i64::from(outcome.kept)
            )
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::test_window::BuildCtx;
    use crate::theme::Theme;
    use egui_kittest::{
        Harness,
        kittest::{NodeT, Queryable},
    };
    use ferrosky_nina_import::files;

    fn loaded(file: &str, content: &str) -> Import {
        let parsed = files::parse(file, content).unwrap();
        let mut lines = parsed.lines;
        if parsed.kind == ImportKind::Targets {
            lines[0].status = LineStatus::Keep;
            lines[0].reason = Some("exists".into());
        }
        let profile_name = (parsed.kind == ImportKind::Profile).then(|| "Backyard 533".to_owned());
        let mut import = Import {
            open: true,
            path: format!("C:\\astro\\{file}"),
            ..Import::default()
        };
        import.apply_update(Update::Previewed(Ok((
            Box::new(ImportRequest::default()),
            Box::new(ImportPreview {
                kind: parsed.kind,
                lines,
                profile_name,
                sequence: None,
            }),
        ))));
        import
    }

    /// The dialog with the preview of a profile file, for the walkthrough.
    pub(crate) fn sample() -> Import {
        loaded("backyard.profile", PROFILE)
    }

    fn harness(
        theme: Theme,
        size: egui::Vec2,
        language: Language,
        import: Import,
    ) -> Harness<'static, Import> {
        let mut initialize = true;
        let mut harness = Harness::builder().with_size(size).build_ctx_state(
            move |ctx, import: &mut Import| {
                if std::mem::take(&mut initialize) {
                    theme.apply(ctx);
                    ctx.request_repaint();
                } else {
                    import.show(ctx, language, true);
                }
            },
            import,
        );
        harness.run_steps(6);
        harness
    }

    const PROFILE: &str =
        include_str!("../../../crates/nina-import/tests/fixtures/backyard.profile");

    #[test]
    fn the_preview_names_what_is_taken_and_what_is_not() {
        for (theme, width, height) in [
            (Theme::Dark, 810.0, 550.0),
            (Theme::Night, 810.0, 550.0),
            (Theme::Dark, 1900.0, 1000.0),
            (Theme::Night, 1900.0, 1000.0),
        ] {
            let h = harness(
                theme,
                egui::vec2(width, height),
                Language::German,
                loaded("backyard.profile", PROFILE),
            );
            for text in [
                "Wird übernommen",
                "Brennweite (mm): 400",
                "Gerät Montierung: EQ6-R",
            ] {
                assert!(
                    h.query_all_by_label_contains(text).next().is_some(),
                    "{text}"
                );
            }
            // Import and Close stay in the window, whatever the length of the list.
            for button in ["Übernehmen", "Schließen"] {
                let rect = h.get_by_label(button).rect();
                assert!(
                    rect.bottom() <= height && rect.right() <= width,
                    "{button}: {rect:?}"
                );
            }
            if let Ok(folder) = std::env::var("FERROSKY_IMPORT_PICTURES") {
                let mut h = h;
                let picture = h.render().expect("a graphics adapter");
                picture
                    .save(format!("{folder}/import-{theme:?}-{width}.png"))
                    .unwrap();
            }
        }
    }

    #[test]
    fn what_exists_stays_until_replacing_is_chosen() {
        let list = "name,ra,dec\nM 31,10.7,41.3\n";
        let mut h = harness(
            Theme::Dark,
            egui::vec2(1000.0, 700.0),
            Language::English,
            loaded("list.csv", list),
        );
        assert!(h.get_by_label("Import").accesskit_node().is_disabled());
        assert!(h.query_by_label("Stays as it is").is_some());
        h.get_by_label("Replace what already exists").click();
        h.run_steps(3);
        assert!(!h.get_by_label("Import").accesskit_node().is_disabled());
        assert!(h.query_by_label("Will replace what exists").is_some());
    }
}
